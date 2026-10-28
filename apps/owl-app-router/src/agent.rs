// SPDX-License-Identifier: Apache-2.0

//! `GET /api/agent/stream?prompt=...`: one turn of this persona's own
//! agent, streamed as it thinks.
//!
//! This is the capability the console cannot have. The console is a pod
//! with a browser session; it holds no OpenShell credential and can
//! drive nobody's sandbox. The app is the operator's own session, so
//! Amaya's STAFF agent is one exec away -- and watching it work is the
//! reason to put a window on a laptop at all.
//!
//! WHY SSE AND NOT A POST THAT RETURNS THE ANSWER
//!
//! A turn takes a minute or two. `exec()` -- the SDK's curated form --
//! buffers to completion, so the operator would watch a blank panel and
//! then get everything at once; `exec_streamed` is the whole reason
//! `owl-app-core` exists. The page already consumes an `EventSource`
//! for the map, so SSE costs the appended panel nothing new.
//!
//! WHY GET, WITH THE PROMPT IN THE QUERY
//!
//! `EventSource` is GET-only and sends no body. The alternative -- POST
//! a run, then subscribe to it by id -- means server-side run state for
//! no gain at one window and one operator.
//!
//! THE TRAP, AND IT BIT: **an `EventSource` reconnects by itself when
//! the stream ends.** A panel that just listens would re-run the agent
//! every time a turn finished, forever. The client closes the socket on
//! the `end` frame; this sends one on every path out, including the
//! failures, so there is always something to close on.
//!
//! WHAT GOES DOWN THE WIRE
//!
//! Not the harness's stdout. That was the first version and it was
//! raw markdown source with a developer's banner on top, delivered in
//! one lump at the end of the turn because `claude -p` buffers. Now
//! the harness is asked for `stream-json` and [`crate::transcript`]
//! turns it into named frames -- `ready`, `delta`, `tool`,
//! `tool_result` -- which the panel renders as prose, tool chips and
//! refusals. The raw bytes are still available as `diag` frames for
//! anything that is not JSON, which is how an authentication failure
//! reaches the operator rather than vanishing.

use std::time::Duration;

use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use owl_app_core::Transcript;
use serde::Deserialize;
use serde_json::json;

use crate::sandbox::{self, Chunk};
use crate::transcript;
use crate::App;

/// One turn, with room for a long instruction and a hard stop well
/// short of a URL length any browser minds.
const MAX_PROMPT: usize = 4000;

/// A turn that has not said anything in this long is not thinking, it
/// is stuck -- most often on a harness with no `ANTHROPIC_BASE_URL`,
/// which hangs for 180s against an endpoint the network policy denies
/// and then gives up with no error at all.
const TURN_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Deserialize)]
pub struct Ask {
    pub prompt: String,
}

pub async fn stream(
    State(app): State<App>,
    Query(ask): Query<Ask>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let prompt = ask.prompt.trim().to_string();
    let shape = app.agent.transcript();
    let command = app.agent.turn(&prompt, shape);
    let mut environment = app.agent.environment();
    environment.extend(app.agent.otel_environment(
        &app.namespace,
        app.persona.workspace,
        app.persona.sandbox,
    ));

    let body = async_stream::stream! {
        if prompt.is_empty() || prompt.len() > MAX_PROMPT {
            yield end(json!({
                "crashed": true,
                "reason": format!("a prompt must be between 1 and {MAX_PROMPT} characters"),
            }));
            return;
        }

        // What is about to run, before it runs. A turn that produces
        // nothing for ninety seconds is indistinguishable from a broken
        // app unless the panel can show what it is waiting for -- and
        // the missing base URL, the failure this scene hits most, is
        // visible right here in the environment.
        //
        // The panel does NOT print this at the operator any more. It
        // used to, as `$ claude (model at url)`, and a J2 officer has
        // no use for a shell prompt; it is kept in the frame because
        // the first question about a hung turn is still "what endpoint
        // was it pointed at", and the panel shows it on failure.
        yield Ok(Event::default().event("start").data(
            json!({
                "workspace": app.persona.workspace,
                "sandbox": app.persona.sandbox,
                "harness": format!("{:?}", app.agent.harness),
                "command": command.first(),
                "base_url": app.agent.base_url,
                "model": app.agent.model,
                "streaming": shape == Transcript::Stream,
            })
            .to_string(),
        ));

        if app.agent.traces_unsupported() {
            yield diag("AUDIT_TRACES_ENABLED=true has no effect for OWL_AGENT=codex yet: codex-cli needs its OTel exporter configured in config.toml at sandbox creation, which this repo does not bake. See owl_app_core::AgentSettings::otel_environment.");
        }

        let started = sandbox::start(&app, command, environment, Some(TURN_TIMEOUT)).await;
        let mut running = match started {
            Ok(running) => running,
            Err(e) => {
                yield end(json!({ "crashed": true, "reason": e.to_string() }));
                return;
            }
        };

        while let Some(chunk) = running.rx.recv().await {
            match chunk {
                Chunk::Out(text) => {
                    match shape {
                        Transcript::Stream => {
                            let frames = transcript::parse(&text);
                            // Outside the harness's own protocol: this
                            // is where "Invalid API key" and "unknown
                            // option" arrive, and dropping it is how a
                            // turn fails with an empty panel. The
                            // objects this module models nothing for
                            // are NOT that -- see `is_protocol`, and
                            // the 274 of them one turn produced.
                            if frames.is_empty()
                                && !text.trim().is_empty()
                                && !transcript::is_protocol(&text)
                            {
                                yield diag(&text);
                            }
                            for frame in frames {
                                yield typed(&frame);
                            }
                        }
                        // codex, and anything else that only has prose.
                        // One `delta` per line so the panel has a
                        // single rendering path.
                        Transcript::Plain => yield typed(&transcript::Frame::Delta {
                            text: format!("{text}\n"),
                        }),
                    }
                }
                // The harness puts its progress and its complaints
                // here. Shown only behind a disclosure: under
                // stream-json it is almost entirely noise, and it was
                // the bulk of what the old panel displayed. Blank
                // lines are not even that.
                Chunk::Err(text) if text.trim().is_empty() => {}
                Chunk::Err(text) => yield diag(&text),
                Chunk::End(outcome) => {
                    // "Exited 1" and "the transport died" are different
                    // facts and owl-app-core keeps them apart. Say which.
                    yield end(json!({
                        "exit_code": outcome.exit_code,
                        "crashed": outcome.crashed,
                        "reason": outcome.crash_reason,
                    }));
                    return;
                }
            }
        }
        yield end(json!({ "crashed": true, "reason": "the exec ended without an outcome" }));
    };

    Sse::new(body).keep_alive(KeepAlive::default())
}

type Sent = Result<Event, std::convert::Infallible>;

/// One parsed frame, under its own event name.
///
/// The name is the frame's `kind`, so the panel adds a listener per
/// kind rather than switching on a field. `serde` writes both from the
/// same enum, which is what keeps them in step.
fn typed(frame: &transcript::Frame) -> Sent {
    let data = serde_json::to_string(frame).unwrap_or_else(|_| "{}".to_string());
    let name = match frame {
        transcript::Frame::Ready { .. } => "ready",
        transcript::Frame::Delta { .. } => "delta",
        transcript::Frame::Tool { .. } => "tool",
        transcript::Frame::ToolResult { .. } => "tool_result",
        transcript::Frame::Done { .. } => "done",
    };
    Ok(Event::default().event(name).data(data))
}

/// Harness noise. Kept, never shown unless the operator asks or the
/// turn fails.
fn diag(text: &str) -> Sent {
    Ok(Event::default()
        .event("diag")
        .data(json!({ "text": text }).to_string()))
}

fn end(detail: serde_json::Value) -> Sent {
    Ok(Event::default().event("end").data(detail.to_string()))
}

#[cfg(test)]
mod tests {
    use owl_app_core::{AgentSettings, Harness};

    /// Without a base URL the harness targets its vendor's public
    /// endpoint, which the sandbox network policy denies, and the only
    /// symptom is a 180-second hang. The panel shows what it is about
    /// to run, so this has to be in the environment it shows.
    #[test]
    fn a_turn_carries_the_base_url_that_keeps_it_from_hanging() {
        let settings = AgentSettings::resolve(|k| match k {
            "OWL_AGENT" => Some("claude-code".into()),
            "ANTHROPIC_BASE_URL" => Some("https://maas.example".into()),
            "ANTHROPIC_MODEL" => Some("a-model".into()),
            _ => None,
        });
        let env = settings.environment();
        assert_eq!(env.get("ANTHROPIC_BASE_URL").unwrap(), "https://maas.example");
        assert_eq!(settings.harness, Harness::ClaudeCode);

        // This asserted ["claude", "-p", prompt] and was pinning a bug:
        // with no --mcp-config the agent has no tools at all, because
        // Claude Code does not read the path scripts/05 uploads to. The
        // flags are owl-app-core's; the assertions that matter about
        // them live beside them, in agent.rs's mcp_flag_tests.
        let argv = settings.one_shot("who is out there");
        assert!(argv.contains(&"--mcp-config".to_string()), "{argv:?}");
        let n = argv.len();
        assert_eq!(&argv[n - 2..], ["-p", "who is out there"]);
    }

    /// The panel renders parsed frames and nothing else, so a turn
    /// asked for in prose leaves it empty. The shape is read from the
    /// harness rather than assumed, because codex has no such format
    /// and its prose still has to reach the same panel.
    #[test]
    fn a_claude_turn_is_asked_for_as_a_transcript_and_a_codex_one_is_not() {
        use owl_app_core::Transcript;

        let claude = AgentSettings::resolve(|_| None);
        assert_eq!(claude.transcript(), Transcript::Stream);
        let argv = claude.turn("status?", claude.transcript());
        assert!(argv.contains(&"stream-json".to_string()), "{argv:?}");
        assert!(argv.contains(&"--include-partial-messages".to_string()), "{argv:?}");
        // stream-json refuses to run without it, and the turn dies
        // before the model is reached.
        assert!(argv.contains(&"--verbose".to_string()), "{argv:?}");
        // Still last, still after -p.
        let n = argv.len();
        assert_eq!(&argv[n - 2..], ["-p", "status?"]);

        let codex = AgentSettings::resolve(|k| (k == "OWL_AGENT").then(|| "codex".to_string()));
        assert_eq!(codex.transcript(), Transcript::Plain);
        assert!(!codex
            .turn("status?", codex.transcript())
            .contains(&"stream-json".to_string()));
    }

    /// The panel's whole content comes from these names, and the
    /// router is the only thing that sends them. A rename on one side
    /// is a panel that shows nothing with no error anywhere -- and
    /// `end` in particular is an agent that re-runs itself forever,
    /// because an EventSource reconnects when the stream closes.
    #[test]
    fn the_panel_listens_for_the_frames_this_sends() {
        const PANEL: &str = include_str!("../static/app-panels.html");
        for name in [
            "start", "ready", "delta", "tool", "tool_result", "done", "diag", "end",
        ] {
            assert!(
                PANEL.contains(&format!("addEventListener('{name}'")),
                "the panel stopped listening for '{name}'"
            );
        }
        assert!(
            PANEL.contains("es.close()"),
            "an EventSource that is never closed re-runs the agent when the turn ends"
        );
    }
}
