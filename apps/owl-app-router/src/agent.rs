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

use std::time::Duration;

use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use serde::Deserialize;
use serde_json::json;

use crate::sandbox::{self, Chunk};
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
    let command = app.agent.one_shot(&prompt);
    let environment = app.agent.environment();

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
        yield Ok(Event::default().event("start").data(
            json!({
                "workspace": app.persona.workspace,
                "sandbox": app.persona.sandbox,
                "harness": format!("{:?}", app.agent.harness),
                "command": command.first(),
                "base_url": app.agent.base_url,
                "model": app.agent.model,
            })
            .to_string(),
        ));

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
                // stdout and stderr both, and labelled. The harness
                // puts its progress on stderr and its answer on
                // stdout, and an operator watching an agent needs the
                // progress most.
                Chunk::Out(text) => yield line("stdout", &text),
                Chunk::Err(text) => yield line("stderr", &text),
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

type Frame = Result<Event, std::convert::Infallible>;

fn line(stream: &str, text: &str) -> Frame {
    Ok(Event::default()
        .event("line")
        .data(json!({ "stream": stream, "text": text }).to_string()))
}

fn end(detail: serde_json::Value) -> Frame {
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

    /// The appended panel listens for exactly these three event names
    /// and closes its socket on `end`. A rename here is an agent that
    /// re-runs itself forever, so the two are pinned together.
    #[test]
    fn the_panel_listens_for_the_frames_this_sends() {
        const PANEL: &str = include_str!("../static/app-panels.html");
        for name in ["start", "line", "end"] {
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
