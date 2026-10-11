// SPDX-License-Identifier: Apache-2.0

//! The window: who you are, what you can see, and one agent turn at a
//! time.
//!
//! `owl-app-core` is Tokio-based and gpui's executor does not drive it.
//! Every turn is spawned onto the runtime `main` owns, and its lines
//! come back over an mpsc channel that a `cx.spawn` task drains --
//! receiving on that channel needs no Tokio context, only sending into
//! it does. The shape is `parrot-gpui`'s, which proved it.

use std::sync::Arc;

use gpui::{
    div, prelude::*, rgb, Context, FocusHandle, FontWeight, KeyDownEvent, Render, ScrollHandle,
    Window,
};
use owl_app_core::{AgentSettings, ExecOutcome, OwlClient, SandboxPhase};
use tokio::runtime::Runtime;
use tokio_stream::StreamExt as _;

// A night-watch palette: this is read over someone's shoulder in a
// darkened room, and a white window in a command post is a flashlight.
const BACKGROUND: u32 = 0x0e1116;
const FOREGROUND: u32 = 0xd7dde5;
const MUTED: u32 = 0x6b7684;
const ACCENT: u32 = 0x58a6ff;
const WARN: u32 = 0xd29922;
const ERROR: u32 = 0xf85149;
const OK: u32 = 0x3fb950;

enum TurnEvent {
    Stdout(String),
    Stderr(String),
    Finished(ExecOutcome),
    Failed(String),
}

struct LogLine {
    text: String,
    color: u32,
}

pub struct OwlWindow {
    client: Arc<OwlClient>,
    runtime: Arc<Runtime>,
    settings: AgentSettings,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    /// Name and phase, as the gateway reports them.
    sandboxes: Vec<(String, SandboxPhase)>,
    log: Vec<LogLine>,
    composing: String,
    turn_running: bool,
    status: String,
}

impl OwlWindow {
    pub fn new(
        client: Arc<OwlClient>,
        runtime: Arc<Runtime>,
        settings: AgentSettings,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        let mut this = Self {
            client,
            runtime,
            settings,
            focus_handle,
            scroll_handle: ScrollHandle::new(),
            sandboxes: Vec::new(),
            log: Vec::new(),
            composing: String::new(),
            turn_running: false,
            status: "connected".to_string(),
        };
        this.load_sandboxes(cx);
        if let Some(prompt) = prompt {
            this.composing = prompt;
            this.submit(cx);
        }
        this
    }

    /// Ask the gateway what this identity can see.
    ///
    /// Shown even though the app only drives one of them: if a persona
    /// ever sees a sandbox belonging to someone else, the one-workspace-
    /// per-identity rule has broken, and the operator should find that
    /// out by looking rather than by being impersonated.
    fn load_sandboxes(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            runtime.spawn(async move {
                let _ = tx.send(client.own_sandboxes().await);
            });
            let Ok(result) = rx.await else { return };
            this.update(cx, |state, cx| {
                match result {
                    Ok(sandboxes) => {
                        state.sandboxes =
                            sandboxes.into_iter().map(|s| (s.name, s.phase)).collect();
                    }
                    Err(e) => state.push(format!("cannot list sandboxes: {e}"), ERROR),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn push(&mut self, text: String, color: u32) {
        self.log.push(LogLine { text, color });
    }

    /// Run one turn of this persona's agent and stream it back.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.turn_running {
            return;
        }
        let prompt = self.composing.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        self.composing.clear();
        self.turn_running = true;
        self.status = "thinking".to_string();
        self.push(format!("> {prompt}"), ACCENT);
        self.scroll_handle.scroll_to_bottom();
        cx.notify();

        let client = self.client.clone();
        let runtime = self.runtime.clone();
        let command = self.settings.one_shot(&prompt);
        let opts = self.settings.exec_options();
        let workspace = client.scope.persona.workspace;
        let sandbox = client.scope.persona.sandbox;

        cx.spawn(async move |this, cx| {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<TurnEvent>();
            runtime.spawn(async move {
                let mut exec = match client
                    .exec_streamed(workspace, sandbox, &command, opts)
                    .await
                {
                    Ok(exec) => exec,
                    Err(e) => {
                        let _ = tx.send(TurnEvent::Failed(e.to_string()));
                        return;
                    }
                };
                let mut stdout_done = false;
                let mut stderr_done = false;
                loop {
                    tokio::select! {
                        biased;
                        line = exec.stdout.next(), if !stdout_done => match line {
                            Some(line) => { let _ = tx.send(TurnEvent::Stdout(line)); }
                            None => stdout_done = true,
                        },
                        line = exec.stderr.next(), if !stderr_done => match line {
                            Some(line) => { let _ = tx.send(TurnEvent::Stderr(line)); }
                            None => stderr_done = true,
                        },
                        else => break,
                    }
                }
                if let Ok(outcome) = exec.outcome.await {
                    let _ = tx.send(TurnEvent::Finished(outcome));
                }
            });

            while let Some(event) = rx.recv().await {
                let delivered = this.update(cx, |state, cx| {
                    state.apply(event);
                    state.scroll_handle.scroll_to_bottom();
                    cx.notify();
                });
                // The window went away mid-turn; nothing to render into.
                if delivered.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply(&mut self, event: TurnEvent) {
        match event {
            TurnEvent::Stdout(line) => self.push(line, FOREGROUND),
            // Not an error: the harness logs progress here, and the
            // session auditor's hooks write here too.
            TurnEvent::Stderr(line) => self.push(line, MUTED),
            TurnEvent::Failed(reason) => {
                self.push(reason, ERROR);
                self.turn_running = false;
                self.status = "failed".to_string();
            }
            TurnEvent::Finished(outcome) => {
                self.turn_running = false;
                self.status = if outcome.crashed {
                    // Worth distinguishing: a crashed stream is the demo
                    // broken, a non-zero exit is usually the agent
                    // refusing -- which in this scene is the point.
                    format!(
                        "stream died: {}",
                        outcome.crash_reason.unwrap_or_else(|| "no reason".into())
                    )
                } else {
                    match outcome.exit_code.unwrap_or(-1) {
                        0 => "done".to_string(),
                        code => format!("exit {code}"),
                    }
                };
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        match keystroke.key.as_str() {
            "enter" => self.submit(cx),
            "backspace" => {
                self.composing.pop();
                cx.notify();
            }
            _ => {
                if modifiers.control || modifiers.platform || modifiers.function {
                    return;
                }
                if let Some(key_char) = keystroke.key_char.clone() {
                    self.composing.push_str(&key_char);
                    cx.notify();
                }
            }
        }
    }
}

impl Render for OwlWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let persona = self.client.scope.persona;
        let identity = &self.client.identity;
        let status_color = if self.turn_running { WARN } else { OK };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(MUTED))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(format!("OWL — {}", persona.name)),
            )
            // The identity, not the persona name: these are the same
            // thing only when the right person is logged in, and the
            // whole scene turns on acting as yourself.
            .child(div().text_color(rgb(ACCENT)).child(identity.label()))
            .child(div().text_color(rgb(MUTED)).child(persona.role))
            .child(div().flex_1())
            .child(
                div()
                    .text_color(rgb(status_color))
                    .child(self.status.clone()),
            );

        let sidebar = div()
            .flex()
            .flex_col()
            .gap_1()
            .w(gpui::px(230.0))
            .px_3()
            .py_2()
            .border_r_1()
            .border_color(rgb(MUTED))
            .child(div().text_color(rgb(MUTED)).child("WORKSPACE"))
            .child(persona.workspace.to_string())
            .child(div().h_2())
            .child(div().text_color(rgb(MUTED)).child("SANDBOXES"))
            .children(self.sandboxes.iter().map(|(name, phase)| {
                let color = if matches!(phase, SandboxPhase::Ready) {
                    FOREGROUND
                } else {
                    WARN
                };
                div()
                    .text_color(rgb(color))
                    .child(format!("{name}  {phase:?}"))
            }))
            .child(div().flex_1())
            .child(div().text_color(rgb(MUTED)).child(format!(
                "gateway {}\n{}",
                self.client.gateway.name, self.client.gateway.endpoint
            )));

        let log = div()
            .id("log")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .children(
                self.log
                    .iter()
                    .map(|line| div().text_color(rgb(line.color)).child(line.text.clone())),
            );

        let composer = div()
            .flex()
            .flex_row()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(MUTED))
            .child(div().text_color(rgb(ACCENT)).child("ask"))
            .child(div().flex_1().child(format!("{}│", self.composing)))
            .child(div().text_color(rgb(MUTED)).child(format!(
                "{} in {}",
                self.settings.harness.binary(),
                persona.sandbox
            )));

        div()
            .key_context("OwlWindow")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(FOREGROUND))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .overflow_hidden()
                    .child(sidebar)
                    .child(log),
            )
            .child(composer)
    }
}
