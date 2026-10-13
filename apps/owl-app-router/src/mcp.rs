// SPDX-License-Identifier: Apache-2.0

//! MCP tool calls and fusion's feed, both made from inside the
//! operator's own sandbox.
//!
//! WHY NOT AN MCP CLIENT IN THIS PROCESS
//!
//! Because there is nothing to connect to. `mcp-fusion` and its five
//! siblings are `ClusterIP` Services with no Route; from a laptop they
//! have no address. The console speaks to them as an in-cluster pod,
//! which is the one thing a desktop app is not. `oc port-forward` would
//! work and is exactly what AGENTS.md forbids at demo time.
//!
//! So the sandbox makes the call. It sits in the namespace, it can
//! resolve `mcp-fusion.owl.svc.cluster.local`, and the app already
//! drives it. That costs an exec per tool call -- roughly a second --
//! which the page absorbs because it was already making four MCP calls
//! over the network at boot.
//!
//! WHICH TOKEN
//!
//! The operator's own, the one `scripts/headless-login.sh` left in
//! their XDG scope. It is a Keycloak access token for `openshell-cli`
//! carrying every `mcp-*-user` role and the `owl-claims` mapper's
//! `unit`, `nation` and `compartments`, and Envoy validates roles
//! without caring about `azp` -- verified live against
//! `mcp-fusion.get_tracks`, which answered 3 tracks. So the app needs
//! no browser login and no second client: the public `owl-app` client
//! in the realm stays unused.
//!
//! It travels into the sandbox as an exec **environment variable**, not
//! as an argument. Arguments are visible to anything else in that
//! sandbox through `ps`, and the gateway logs the command line.
//!
//! WHY A SHELL SCRIPT AND NOT A LIBRARY
//!
//! OWL's MCP servers are STATEFUL: a bare `tools/call` is answered
//! "Unexpected message, expect initialize request". Every call is
//! therefore `initialize`, read the `mcp-session-id` off the response
//! headers, `notifications/initialized`, then the tool -- four round
//! trips that have to happen on the far side of the exec, because the
//! session is pinned to the pod that issued it. `mcp_tool_call` in
//! `scripts/lib-owl.sh` is the same handshake and the source of this
//! one.

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures::Stream;
use serde_json::{json, Value};

use crate::sandbox::{self, Chunk};
use crate::App;

/// The six servers, by the name the page uses in `/api/call/{server}`.
///
/// A copy of `owl_core::ServerId::name()`, which this workspace
/// deliberately does not depend on -- see `apps/Cargo.toml`. The test
/// at the bottom reads `crates/owl-core/src/engine.rs` and fails if the
/// two ever disagree.
pub const SERVERS: [&str; 6] = [
    "mcp-fusion",
    "mcp-j2-intel",
    "mcp-j3-ops",
    "mcp-j4-logistics",
    "mcp-maneuver",
    "mcp-fires",
];

/// How long one tool call may take, end to end, including the exec's
/// own cold start. `evaluate_coa` against a cold database has been seen
/// to take ten seconds.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// How long one generation of the feed relay runs before it is torn
/// down and remade.
///
/// Unbounded would be fine for the stream itself -- Envoy checks the
/// bearer when the request is made and not again. It is bounded so that
/// a relay nobody is reading any more cannot outlive the page by more
/// than this, and so each generation picks up a freshly rotated token.
const FEED_GENERATION: Duration = Duration::from_secs(300);

fn base_url(app: &App, server: &str) -> String {
    format!(
        "http://{server}.{}.svc.cluster.local:8000",
        app.namespace
    )
}

/// `POST /api/call/{server}/{tool}`, arguments in the body.
pub async fn call(
    State(app): State<App>,
    Path((server, tool)): Path<(String, String)>,
    axum::Json(args): axum::Json<Value>,
) -> Response {
    if !SERVERS.contains(&server.as_str()) {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": format!("no server called {server}"), "servers": SERVERS })),
        )
            .into_response();
    }
    // The tool name is NOT checked here, unlike in the console. The
    // console holds `owl-core`'s tool table and can answer from it; this
    // workspace does not, and a hand-copied list of forty tool names is
    // a worse failure than the server's own "tool not found" -- it would
    // refuse a tool that exists after someone adds one.
    match call_tool(&app, &server, &tool, args).await {
        Ok((payload, is_error)) => {
            // A refusal is the interesting case, not an accident: the
            // page renders the code and the message. Keep the HTTP
            // status honest so it knows which it got.
            let status = if is_error {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::OK
            };
            (status, axum::Json(payload)).into_response()
        }
        Err(e) => {
            tracing::error!(%server, %tool, error = %e, "tool call failed");
            (
                StatusCode::BAD_GATEWAY,
                axum::Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

/// The handshake, run in the sandbox. Everything variable arrives as an
/// environment variable so nothing is spliced into the script text.
const TOOL_CALL_SH: &str = r#"
set -u
auth="Authorization: Bearer ${OWL_USER_TOKEN}"
ct='Content-Type: application/json'
ac='Accept: application/json, text/event-stream'
# Bare mktemp, no flags: the pretty-name ones are GNU-only and silently
# do something else elsewhere. See AGENTS.md and owl_tmpfile.
hdr="$(mktemp)"
trap 'rm -f "$hdr"' EXIT

curl -sS --max-time 30 -D "$hdr" -o /dev/null -X POST "$OWL_MCP_URL" \
  -H "$auth" -H "$ct" -H "$ac" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"owl-app","version":"0.1.0"}}}' \
  || { echo "cannot reach ${OWL_MCP_URL}" >&2; exit 20; }

status="$(awk 'NR==1 {print $2}' "$hdr" | tr -d '\r')"
sid="$(sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d:[[:space:]]*//p' "$hdr" | tr -d '\r' | head -1)"
if [ -z "$sid" ]; then
  echo "${OWL_MCP_SERVER} refused the handshake with HTTP ${status:-?}" >&2
  exit 21
fi

curl -sS --max-time 30 -o /dev/null -X POST "$OWL_MCP_URL" \
  -H "$auth" -H "$ct" -H "$ac" -H "Mcp-Session-Id: $sid" \
  -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'

body="$(jq -nc --arg t "$OWL_MCP_TOOL" --argjson a "$OWL_MCP_ARGS" \
  '{jsonrpc:"2.0",id:2,method:"tools/call",params:{name:$t,arguments:$a}}')"

# The reply is an SSE frame, so the JSON-RPC object is on a `data:` line.
curl -sS --max-time 90 -X POST "$OWL_MCP_URL" \
  -H "$auth" -H "$ct" -H "$ac" -H "Mcp-Session-Id: $sid" -d "$body" \
  | sed -n 's/^data: //p' | grep '^{' | tail -1

# Best effort. A stateful server holds a session per call and nothing
# else here will ever close them.
curl -sS --max-time 5 -o /dev/null -X DELETE "$OWL_MCP_URL" \
  -H "$auth" -H "Mcp-Session-Id: $sid" || true
"#;

async fn call_tool(
    app: &App,
    server: &str,
    tool: &str,
    args: Value,
) -> anyhow::Result<(Value, bool)> {
    // An object or nothing: `--argjson a null` would make the server
    // reject every call for a malformed `arguments`.
    let args = match args {
        Value::Object(_) => args,
        _ => json!({}),
    };
    let token = app.bearer().await?;

    let env = HashMap::from([
        ("OWL_USER_TOKEN".to_string(), token),
        (
            "OWL_MCP_URL".to_string(),
            format!("{}/mcp", base_url(app, server)),
        ),
        ("OWL_MCP_SERVER".to_string(), server.to_string()),
        ("OWL_MCP_TOOL".to_string(), tool.to_string()),
        ("OWL_MCP_ARGS".to_string(), args.to_string()),
    ]);

    let done = sandbox::collect(
        app,
        vec!["bash".into(), "-c".into(), TOOL_CALL_SH.into()],
        env,
        Some(CALL_TIMEOUT),
    )
    .await?;

    if done.outcome.crashed {
        anyhow::bail!(
            "the exec into {}/{} died: {}",
            app.persona.workspace,
            app.persona.sandbox,
            done.outcome
                .crash_reason
                .clone()
                .unwrap_or_else(|| "no reason given".into())
        );
    }
    let rpc = done
        .stdout
        .iter()
        .rev()
        .find(|l| l.starts_with('{'))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{server}.{tool} returned no JSON-RPC response ({}): {}",
                match done.outcome.exit_code {
                    Some(c) => format!("exit {c}"),
                    None => "no exit code".to_string(),
                },
                done.stderr_text()
            )
        })?;

    interpret(rpc, server, tool)
}

/// Turn one JSON-RPC reply into what the page expects: the tool's own
/// JSON, and whether it was a refusal.
///
/// A JSON-RPC `error` is a protocol fault and is raised; `isError` on a
/// result is the server refusing, which the page is built to render.
fn interpret(line: &str, server: &str, tool: &str) -> anyhow::Result<(Value, bool)> {
    let rpc: Value = serde_json::from_str(line)
        .map_err(|e| anyhow::anyhow!("{server}.{tool} sent something that is not JSON-RPC: {e}"))?;
    if let Some(err) = rpc.get("error").filter(|e| !e.is_null()) {
        anyhow::bail!("{server}.{tool}: {err}");
    }
    let result = rpc.get("result").cloned().unwrap_or(Value::Null);
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let payload = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "text": text }));
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok((payload, is_error))
}

/// `curl` against fusion's feed, with the status reported on stdout so
/// the relay can tell an expired login from a broken link.
///
/// `--fail` makes curl print nothing on a 4xx; `-w` still writes the
/// code when it gives up, which is the only way to learn the status of
/// a streaming response without parsing headers out of stderr.
const FEED_SH: &str = r#"
set -u
curl -sS -N --fail --max-time "${OWL_FEED_MAX_S}" \
  -w 'OWL-HTTP:%{http_code}\n' \
  -H "Authorization: Bearer ${OWL_USER_TOKEN}" "${OWL_FEED_URL}"
"#;

/// `GET /api/events`: fusion's SSE feed, relayed from the sandbox.
///
/// The page's map is driven entirely by this, so it must never simply
/// go quiet: a dead link and an expired session are both reported as
/// `error` frames with the difference spelled out, because "feed
/// interrupted" sends a commander looking for a network fault that is
/// not there.
pub async fn events(State(app): State<App>) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let url = format!("{}/events", base_url(&app, "mcp-fusion"));

    let stream = async_stream::stream! {
        loop {
            let token = match app.bearer().await {
                Ok(token) => token,
                Err(e) => {
                    yield Ok(Event::default().event("error").data(
                        json!({ "status": 401, "expired": true, "detail": e.to_string() }).to_string(),
                    ));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            let env = HashMap::from([
                ("OWL_USER_TOKEN".to_string(), token),
                ("OWL_FEED_URL".to_string(), url.clone()),
                ("OWL_FEED_MAX_S".to_string(), FEED_GENERATION.as_secs().to_string()),
            ]);

            // `running` is held across the whole read: dropping it
            // aborts the exec, which is what stops the curl when the
            // browser navigates away.
            match sandbox::start(
                &app,
                vec!["bash".into(), "-c".into(), FEED_SH.into()],
                env,
                // No exec timeout. The curl has its own, and an exec
                // timeout would be reported as a crash rather than as
                // the ordinary end of a generation.
                None,
            )
            .await
            {
                Ok(mut running) => {
                    while let Some(chunk) = running.rx.recv().await {
                        match chunk {
                            Chunk::Out(line) => {
                                if let Some(code) = line.strip_prefix("OWL-HTTP:") {
                                    let status: u16 = code.trim().parse().unwrap_or(0);
                                    // 000 is curl's own "it ended", which
                                    // for --max-time is this generation
                                    // expiring, not a fault.
                                    if status >= 400 {
                                        yield Ok(Event::default().event("error").data(
                                            json!({ "status": status, "expired": status == 401 })
                                                .to_string(),
                                        ));
                                    }
                                } else if let Some(data) = line.strip_prefix("data:") {
                                    yield Ok(Event::default().event("tick").data(data.trim()));
                                }
                            }
                            Chunk::Err(line) if !line.trim().is_empty() => {
                                // The DDIL switch cuts this link. Say so
                                // on the map rather than going blank.
                                yield Ok(Event::default().event("error").data(
                                    json!({ "unreachable": line }).to_string(),
                                ));
                            }
                            Chunk::Err(_) => {}
                            Chunk::End(_) => break,
                        }
                    }
                }
                Err(e) => {
                    yield Ok(Event::default()
                        .event("error")
                        .data(json!({ "unreachable": e.to_string() }).to_string()));
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };

    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names the page puts in a URL have to be the names the
    /// cluster gave the Services. `owl-core` owns that list and this
    /// workspace does not depend on it, so the list is pinned against
    /// its source rather than against a memory of it.
    #[test]
    fn every_server_name_is_one_owl_core_defines() {
        const ENGINE: &str = include_str!("../../../crates/owl-core/src/engine.rs");
        for server in SERVERS {
            assert!(
                ENGINE.contains(&format!("\"{server}\"")),
                "{server} is not a name owl-core's ServerId knows"
            );
        }
        // And the other way: six there, six here.
        assert!(ENGINE.contains("pub const ALL: [Self; 6]"));
    }

    /// The handshake is the part that is easy to get subtly wrong, and
    /// it is a string, so nothing else would notice an edit to it.
    #[test]
    fn the_handshake_is_all_three_steps_and_leaks_no_token_into_argv() {
        assert!(TOOL_CALL_SH.contains("\"method\":\"initialize\""));
        assert!(TOOL_CALL_SH.contains("notifications/initialized"));
        assert!(TOOL_CALL_SH.contains("tools/call"));
        assert!(TOOL_CALL_SH.contains("Mcp-Session-Id"));
        // Everything variable arrives through the environment.
        for key in ["OWL_USER_TOKEN", "OWL_MCP_URL", "OWL_MCP_TOOL", "OWL_MCP_ARGS"] {
            assert!(TOOL_CALL_SH.contains(key), "{key} is no longer read");
        }
        // `mktemp --suffix` is GNU-only and silently falls back.
        assert!(!TOOL_CALL_SH.contains("--suffix"));
    }

    #[test]
    fn a_tool_result_becomes_the_tools_own_json() {
        let line = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"count\":3}"}]}}"#;
        let (payload, is_error) = interpret(line, "mcp-fusion", "get_tracks").unwrap();
        assert_eq!(payload["count"], 3);
        assert!(!is_error);
    }

    /// A refusal is not a failure of the call: the page renders
    /// `payload.error.details`, so the body has to arrive intact with
    /// only the flag to say it was refused.
    #[test]
    fn a_refusal_arrives_as_a_payload_and_a_flag() {
        let line = r#"{"jsonrpc":"2.0","id":2,"result":{"isError":true,"content":[{"type":"text","text":"{\"error\":{\"code\":\"forbidden_role\",\"details\":\"needs order-signer\"}}"}]}}"#;
        let (payload, is_error) = interpret(line, "mcp-j3-ops", "sign_order").unwrap();
        assert!(is_error);
        assert_eq!(payload["error"]["details"], "needs order-signer");
    }

    /// Non-JSON content still has to reach the page as something: a
    /// tool that printed plain text used to come back as an empty
    /// object, which reads as "it worked and said nothing".
    #[test]
    fn text_that_is_not_json_is_carried_rather_than_dropped() {
        let line = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"not json"}]}}"#;
        let (payload, _) = interpret(line, "mcp-fusion", "get_tracks").unwrap();
        assert_eq!(payload["text"], "not json");
    }

    #[test]
    fn a_protocol_error_is_raised_not_rendered() {
        let line = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"no such tool"}}"#;
        let err = interpret(line, "mcp-fires", "nope").unwrap_err().to_string();
        assert!(err.contains("no such tool"), "{err}");
    }
}
