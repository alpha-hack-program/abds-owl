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
//! drives it. That costs two execs per tool call -- 0.41 to 0.44s
//! measured end to end through `/api/call`, against the one exec and
//! ~0.27s the shell-script form took -- which the page absorbs because
//! it was already making four MCP calls over the network at boot.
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
//! WHY NOT A LIBRARY
//!
//! OWL's MCP servers are STATEFUL: a bare `tools/call` is answered
//! "Unexpected message, expect initialize request". Every call is
//! therefore `initialize`, read the `mcp-session-id` off the response
//! headers, `notifications/initialized`, then the tool -- four round
//! trips that have to happen on the far side of the exec, because the
//! session is pinned to the pod that issued it. `mcp_tool_call` in
//! `scripts/lib-owl.sh` is the same handshake and the source of this
//! one.
//!
//! NEVER `bash -c` IN HERE -- AND WHY, WHICH IS NOT THE OBVIOUS REASON
//!
//! The obvious way to run four round trips in one exec is a shell
//! script, and that is what this module did. It produced, for amaya and
//! bruno but never for admin, a stream of
//!
//! ```text
//! curl: (6) Could not resolve host: mcp-fusion.owl.svc.cluster.local
//! ```
//!
//! which reads like cluster DNS being down and is not.
//!
//! The tempting explanation is the policy. A staff sandbox's
//! `policies/templates/policy.yaml` grants the per-server network
//! groups to `/usr/bin/curl` and `/usr/local/bin/claude`, and adds
//! `/bin/bash` and `/usr/bin/jq` only under `$isAdmin`; OpenShell runs
//! with `require_binary_identity: true`. That reads as "a curl under
//! bash is attributed to bash and denied", and it is wrong. Measured in
//! bruno's sandbox, which no other client was using: `bash -c 'curl
//! ...'` reached the server three times out of three, and the
//! supervisor logged all three as
//!
//! ```text
//! NET:OPEN ALLOWED /usr/bin/curl(0) -> mcp-fusion...:8000 [policy:_provider_owl_bruno]
//! ```
//!
//! The supervisor attributes a connection to the process that opens it,
//! not to that process's parent. So bash was never what was being
//! denied, and adding `/bin/bash` to the policy would have bought
//! nothing except the loss of the surface `require_binary_identity`
//! closes -- which is the argument this whole demo makes.
//!
//! WHAT IS ACTUALLY FAILING: THE DNS RACE, AND HOW THIS SHAPE AVOIDS IT
//!
//! Every name a sandbox resolves is intercepted and republished as a
//! synthetic address -- `CONFIG:PUBLISHED Policy DNS mapped
//! mcp-fusion... synthetic=198.18.0.3` -- and each republication bumps
//! the sandbox's policy generation. Work that was admitted under the
//! previous one is then dropped: `NET:OPEN DENIED ... L7 tunnel closed
//! before inspection because policy changed: policy generation is
//! stale`. The lookups that lose that race come back as "could not
//! resolve host".
//!
//! So the failure rate is a function of HOW MANY LOOKUPS THE SANDBOX IS
//! DOING AT ONCE, and it is invisible until something else is using the
//! sandbox. Measured with one identical bare curl, repeated:
//!
//!   bruno, nobody else in the sandbox        8 of 8 reached the server
//!   amaya, with the app's own timers polling 4 of 8
//!
//! Two things here follow from that, and both are the reason not to go
//! back to a script:
//!
//! 1. ONE CURL PROCESS IS ONE LOOKUP. curl caches the resolution for
//!    the life of the process and reuses the connection across
//!    `--next`, so folding the notification, the tool and the close
//!    into a single invocation takes a tool call from four lookups (the
//!    old script ran four separate curls) to two. Only the session id
//!    has to cross back into Rust, and only `initialize` can produce
//!    it, so two is the floor.
//!
//! 2. ONLY THE FIRST TRANSFER OF EACH EXEC MAY BE RETRIED, and both of
//!    them are idempotent by construction. `--retry-all-errors` is
//!    what makes curl retry a resolution failure at all -- plain
//!    `--retry` does not cover exit 6 -- and in amaya it took a bare
//!    curl from 4 of 8 to 8 of 8. It is mitigation and not a cure: a
//!    sandbox busy enough still loses. But a blind retry around
//!    `tools/call` would re-submit `sign_order`, so the flags sit on
//!    `notifications/initialized` and nowhere else (see [`call_exec`]);
//!    by the time the tool goes out the name is resolved in curl's own
//!    cache and the connection is already open.
//!
//! The cure is fewer policy republications, which is not this crate's
//! to make: the supervisor also republishes on
//! `provider_env_changed`, i.e. every time this persona's token
//! rotates, and that drops every in-flight tunnel in the sandbox.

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

/// How long to wait before remaking a feed that delivered nothing, and
/// the ceiling that wait climbs to.
///
/// THIS IS THE RETRY STORM, AND IT WAS OURS.
///
/// The gap used to be a flat second, with a comment saying the loop
/// "remakes this every second, which covers the same ground honestly".
/// It does when the feed is working: a generation runs its full five
/// minutes and the second costs nothing. It is a different thing
/// entirely when the curl fails immediately -- a lost name resolves in
/// about 0.2s -- because then the loop is one exec per second, per
/// window, forever, and it never stops on its own.
///
/// Measured on a live cluster with two windows open: both supervisors
/// logging `ssh relay open` and `ssh relay closed` once a second,
/// continuously, with nothing else running. Every one of those is a
/// DNS lookup that republishes the sandbox's policy and bumps its
/// generation, and work admitted under the previous one is dropped
/// (see the module docs). So the feed's recovery loop was manufacturing
/// exactly the condition it was recovering from, and the operator's
/// own tool calls were losing the race to it: a click that should take
/// half a second returned `Could not resolve host` four times and then
/// a 502.
///
/// Backing off is the whole fix. Thirty seconds is still well inside
/// what the `ddil` switch needs -- the link comes back and the map
/// refills without anyone touching it -- and it is two execs a minute
/// instead of sixty.
///
/// ON 0.1.4 THIS STAYS, and the reason narrows. The lifetime exec cap
/// that made a retry storm fatal is gone -- measured, not assumed:
/// 4,100 execs in one sandbox with no refusal, where 0.1.2 stopped at
/// 4,096 (docs/OPENSHELL-LIMITS.md). So this is no longer protecting a
/// budget. It is still protecting the operator: sixty execs a minute
/// from a loop nobody is watching is contention, and the measurement
/// above -- a click returning `Could not resolve host` four times and
/// then a 502 while the feed hammered the same sandbox -- was about
/// losing that race, not about running out of anything. A retry storm
/// is a retry storm on any version.
const FEED_RETRY_MIN: Duration = Duration::from_secs(1);
const FEED_RETRY_MAX: Duration = Duration::from_secs(30);

fn base_url(app: &App, server: &str) -> String {
    format!(
        "http://{server}.{}.svc.cluster.local:8000",
        app.namespace
    )
}

/// Where a tool call actually goes: the shared MCP Gateway if
/// `app.mcp_gateway_url` names one, the direct Service otherwise. NOT
/// used by `events` -- fusion's `/events` feed is not an MCP tool and
/// the gateway has no route for it either way.
fn mcp_url(app: &App, server: &str) -> String {
    match &app.mcp_gateway_url {
        Some(gw) => gw.clone(),
        None => base_url(app, server),
    }
}

/// This server's tool name on the shared MCP Gateway, e.g.
/// `mcp_j3_ops_list_coas` -- the gateway disambiguates backends by
/// tool-name prefix rather than by connection, since every server is
/// reached through the one shared URL `mcp_url` returns in gateway mode.
///
/// A copy of `owl_core::ServerId::gateway_tool_name`, which this
/// workspace deliberately does not depend on (see `SERVERS` above); the
/// test at the bottom pins the two together the same way.
fn gateway_tool_name(server: &str, tool: &str) -> String {
    format!("mcp_{}_{}", server.trim_start_matches("mcp-").replace('-', "_"), tool)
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

/// The one binary a staff sandbox's policy lets talk to an MCP server.
///
/// Absolute, not `curl`: the policy names `/usr/bin/curl` by path, and
/// the supervisor matches the executable it actually ran. A `PATH`
/// lookup that found a different curl would be denied, which -- see the
/// module docs -- surfaces as a DNS failure and sends the reader after
/// the wrong fault.
const CURL: &str = "/usr/bin/curl";

/// Headers, as curl spells them.
///
/// The two `{{...}}` are curl's own variable expansion, not something
/// this code substitutes: `--variable %NAME` imports an environment
/// variable and `--expand-header` fills it in *inside curl*, after
/// `execve`. So the token never appears in `argv`, where `ps` in the
/// same sandbox -- or the gateway's command log -- would see it.
///
/// Expansion is single pass (checked against the curl 8.22 in the
/// sandbox image), so a tool argument that itself contains the literal
/// `{{OWL_USER_TOKEN}}` stays literal and cannot pull the token into a
/// request body.
const AUTH_HEADER: &str = "Authorization: Bearer {{OWL_USER_TOKEN}}";
const SESSION_HEADER: &str = "Mcp-Session-Id: {{OWL_MCP_SESSION}}";
const JSON_HEADER: &str = "Content-Type: application/json";
const SSE_HEADER: &str = "Accept: application/json, text/event-stream";

/// Per-request budgets, as `curl --max-time` wants them. The tool
/// itself gets the long one: `evaluate_coa` against a cold database has
/// been seen to take ten seconds.
const HANDSHAKE_MAX_S: &str = "30";
const TOOL_MAX_S: &str = "90";
const CLOSE_MAX_S: &str = "5";

/// What makes a lookup that lost the policy-generation race survivable.
///
/// `--retry` on its own does not cover curl's exit 6; `--retry-all-
/// errors` is the flag that does, and it is the whole point here.
/// `--retry-max-time` is measured from the start of the first attempt,
/// so this is a bounded window at the front of a transfer and not a
/// licence to keep hammering.
///
/// ONLY EVER ON AN IDEMPOTENT FIRST TRANSFER. See the module docs.
const RETRY: [&str; 7] = [
    "--retry",
    "3",
    "--retry-all-errors",
    "--retry-delay",
    "1",
    "--retry-max-time",
    "20",
];

/// `--retry 0`, spelled out on every transfer that must NOT be
/// retried, rather than relying on `--next` to reset it. Whether curl
/// treats a given option as per-transfer is a detail of curl's, and
/// `tools/call` inheriting a retry is a duplicate `sign_order`.
const NO_RETRY: [&str; 2] = ["--retry", "0"];

/// One flat `argv` out of the groups a request is easier to read as.
fn argv(groups: &[&[&str]]) -> Vec<String> {
    groups
        .iter()
        .flat_map(|g| g.iter().map(|w| (*w).to_string()))
        .collect()
}

/// Step one: `initialize`, with the response **headers** on stdout.
///
/// `-D -` is the whole reason this is its own exec. The session id
/// comes back as a header and nothing else in the handshake can
/// continue without it, so it has to cross back into Rust; `-o
/// /dev/null` drops the body so stdout is headers and only headers.
///
/// Retried, because `initialize` is idempotent -- a lost handshake
/// costs the server a session it was going to drop anyway.
fn initialize_exec(url: &str, token: &str) -> (Vec<String>, HashMap<String, String>) {
    let argv = argv(&[
        &[CURL, "-sS", "--max-time", HANDSHAKE_MAX_S],
        &RETRY,
        &[
            "--variable",
            "%OWL_USER_TOKEN",
            "--variable",
            "%OWL_MCP_BODY",
            "-D",
            "-",
            "-o",
            "/dev/null",
            "-X",
            "POST",
            url,
            "--expand-header",
            AUTH_HEADER,
            "-H",
            JSON_HEADER,
            "-H",
            SSE_HEADER,
            "--expand-data",
            "{{OWL_MCP_BODY}}",
        ],
    ]);
    let env = HashMap::from([
        ("OWL_USER_TOKEN".to_string(), token.to_string()),
        ("OWL_MCP_BODY".to_string(), initialize_body()),
    ]);
    (argv, env)
}

/// Steps two to four, in one curl: the notification, the tool, and the
/// close.
///
/// `--next` starts a fresh transfer with fresh per-request options;
/// curl runs them in the order given, on the connection it already has.
/// `-o /dev/null` on the first and the last leaves the tool's own SSE
/// reply alone on stdout.
///
/// The tool name and its arguments are inside `OWL_MCP_CALL`, not in
/// `argv`, for the same reason the token is: `sign_order`'s arguments
/// are the content of a military order and the command line is logged.
fn call_exec(
    url: &str,
    token: &str,
    session: &str,
    tool: &str,
    args: &Value,
) -> (Vec<String>, HashMap<String, String>) {
    let argv = argv(&[
        &[
            CURL,
            // Variables are global to the invocation; the --next
            // sections below all read these four.
            "--variable",
            "%OWL_USER_TOKEN",
            "--variable",
            "%OWL_MCP_SESSION",
            "--variable",
            "%OWL_MCP_NOTIFY",
            "--variable",
            "%OWL_MCP_CALL",
            // notifications/initialized. THE ONLY RETRYABLE TRANSFER
            // in this exec, and the reason it goes first: it is a
            // notification, so re-sending it changes nothing, and
            // whatever it costs to get the name resolved and the
            // connection open is paid here rather than around the
            // tool.
            "-sS",
            "--max-time",
            HANDSHAKE_MAX_S,
        ],
        &RETRY,
        &[
            "-o",
            "/dev/null",
            "-X",
            "POST",
            url,
            "--expand-header",
            AUTH_HEADER,
            "--expand-header",
            SESSION_HEADER,
            "-H",
            JSON_HEADER,
            "-H",
            SSE_HEADER,
            "--expand-data",
            "{{OWL_MCP_NOTIFY}}",
            // tools/call -- the only transfer whose body reaches
            // stdout, and the one that must never be sent twice.
            "--next",
            "-sS",
            "--max-time",
            TOOL_MAX_S,
        ],
        &NO_RETRY,
        &[
            "-X",
            "POST",
            url,
            "--expand-header",
            AUTH_HEADER,
            "--expand-header",
            SESSION_HEADER,
            "-H",
            JSON_HEADER,
            "-H",
            SSE_HEADER,
            "--expand-data",
            "{{OWL_MCP_CALL}}",
            // Best effort. A stateful server holds a session per call
            // and nothing else here will ever close them. Note that
            // the staff policy's L7 rules do not currently permit
            // DELETE /mcp, so this is denied and logged; it is kept
            // because the day the policy allows it the sessions should
            // start being closed.
            "--next",
            "-sS",
            "--max-time",
            CLOSE_MAX_S,
        ],
        &NO_RETRY,
        &[
            "-o",
            "/dev/null",
            "-X",
            "DELETE",
            url,
            "--expand-header",
            AUTH_HEADER,
            "--expand-header",
            SESSION_HEADER,
        ],
    ]);
    let env = HashMap::from([
        ("OWL_USER_TOKEN".to_string(), token.to_string()),
        ("OWL_MCP_SESSION".to_string(), session.to_string()),
        ("OWL_MCP_NOTIFY".to_string(), notify_body()),
        ("OWL_MCP_CALL".to_string(), call_body(tool, args)),
    ]);
    (argv, env)
}

fn initialize_body() -> String {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "owl-app", "version": "0.1.0" },
        },
    })
    .to_string()
}

fn notify_body() -> String {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string()
}

fn call_body(tool: &str, args: &Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": tool, "arguments": args },
    })
    .to_string()
}

/// `mcp-session-id`, off a block of raw response header lines.
///
/// Case-insensitively, because the header's case is the server's
/// choice and HTTP does not care; and tolerating the `\r` that `-D -`
/// faithfully reproduces from the wire. This used to be a `sed` and a
/// `tr -d '\r'`, and it is here rather than in a shell for the reason
/// in the module docs.
fn session_id(headers: &[String]) -> Option<String> {
    headers.iter().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("mcp-session-id")
            .then(|| value.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

/// The status code off the first status line, for an error message that
/// says *why* the handshake was refused rather than only that it was.
fn http_status(headers: &[String]) -> Option<String> {
    let status = headers.first()?.trim();
    status
        .starts_with("HTTP/")
        .then(|| status.split_whitespace().nth(1))
        .flatten()
        .map(str::to_string)
}

/// The JSON-RPC object out of the tool's reply.
///
/// The reply is an SSE stream, so the object is on a `data:` line among
/// `id:` and `retry:` lines and blank ones -- the last such line, since
/// a server may send progress frames first. A bare JSON body is
/// accepted too, for a server that answered `application/json`.
fn last_rpc_frame(stdout: &[String]) -> Option<&str> {
    stdout.iter().rev().find_map(|line| {
        let line = line.trim_end_matches('\r');
        let payload = line.strip_prefix("data:").unwrap_or(line).trim_start();
        payload.starts_with('{').then_some(payload)
    })
}

async fn call_tool(
    app: &App,
    server: &str,
    tool: &str,
    args: Value,
) -> anyhow::Result<(Value, bool)> {
    // An object or nothing: an `arguments` of `null` makes the server
    // reject every call as malformed.
    let args = match args {
        Value::Object(_) => args,
        _ => json!({}),
    };
    let token = app.bearer().await?;
    let url = format!("{}/mcp", mcp_url(app, server));
    // The gateway disambiguates backends by tool-name prefix, since every
    // server shares the one URL above in gateway mode; a direct Service
    // call needs the bare tool name instead. `tool` itself stays the
    // bare name throughout for error messages and the response payload.
    let wire_tool = if app.mcp_gateway_url.is_some() {
        gateway_tool_name(server, tool)
    } else {
        tool.to_string()
    };

    let (cmd, env) = initialize_exec(&url, &token);
    // Per exec rather than for the pair. Each curl carries its own
    // --max-time, so this is only the backstop for an exec that never
    // starts, and halving it would make the long tool budget a lie.
    let hello = sandbox::collect(app, cmd, env, Some(CALL_TIMEOUT)).await?;
    alive(app, &hello)?;

    let session = session_id(&hello.stdout).ok_or_else(|| match http_status(&hello.stdout) {
        Some(status) => anyhow::anyhow!("{server} refused the handshake with HTTP {status}"),
        // No status line at all means curl never got a reply -- the
        // DDIL switch, a server that is not up, or the policy denial
        // this module exists to avoid.
        None => anyhow::anyhow!("cannot reach {url}: {}", hello.stderr_text()),
    })?;

    let (cmd, env) = call_exec(&url, &token, &session, &wire_tool, &args);
    let done = sandbox::collect(app, cmd, env, Some(CALL_TIMEOUT)).await?;
    alive(app, &done)?;

    let rpc = last_rpc_frame(&done.stdout).ok_or_else(|| {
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

/// "The exec itself died" is a different fact from "the command failed",
/// and only the first is worth naming the sandbox for.
fn alive(app: &App, done: &sandbox::Collected) -> anyhow::Result<()> {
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
    Ok(())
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
///
/// One curl, directly -- never under a shell. See the module docs: a
/// staff sandbox's policy names `/usr/bin/curl`, and a wrapper is a
/// DNS failure rather than an honest denial.
///
/// The URL and the budget are plain arguments because neither is a
/// secret; only the token needs the `--variable` treatment.
///
/// No `--retry` here, unlike the handshake. A retry would have to be
/// `--retry-all-errors` to cover a lost DNS lookup, and that also
/// retries a stream that died mid-flight -- which is exactly what the
/// DDIL switch does, and the map is supposed to say so rather than
/// quietly reconnect. The loop in [`events`] already remakes this
/// every second, which covers the same ground honestly.
fn feed_exec(
    url: &str,
    token: &str,
    generation: Duration,
) -> (Vec<String>, HashMap<String, String>) {
    let argv = argv(&[&[
        CURL,
        "-sS",
        "-N",
        "--fail",
        "--max-time",
        &generation.as_secs().to_string(),
        "-w",
        // curl's own escape, so the code lands on a line of its own
        // and the relay below sees it as one.
        r"OWL-HTTP:%{http_code}\n",
        "--variable",
        "%OWL_USER_TOKEN",
        "--expand-header",
        AUTH_HEADER,
        url,
    ]]);
    let env = HashMap::from([("OWL_USER_TOKEN".to_string(), token.to_string())]);
    (argv, env)
}

/// How long to wait before the next generation.
///
/// A generation that delivered is a working link, whatever else
/// happened in it, so the next gap is the minimum. One that delivered
/// nothing doubles, to the ceiling.
fn next_retry(current: Duration, delivered: bool) -> Duration {
    if delivered {
        FEED_RETRY_MIN
    } else {
        (current * 2).min(FEED_RETRY_MAX)
    }
}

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
        let mut retry = FEED_RETRY_MIN;
        loop {
            // Reset per generation. "Did this one deliver anything" is
            // the only honest test of whether the link is up: an exec
            // that starts and a curl that connects both succeed when
            // the name does not resolve.
            let mut delivered = false;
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
            let (cmd, env) = feed_exec(&url, &token, FEED_GENERATION);

            // `running` is held across the whole read: dropping it
            // aborts the exec, which is what stops the curl when the
            // browser navigates away.
            match sandbox::start(
                &app,
                cmd,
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
                                    delivered = true;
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

            if delivered {
                retry = FEED_RETRY_MIN;
            } else {
                // Say how long the map will be out of date for. "Feed
                // interrupted" with no number sends a commander looking
                // for a fault; "retrying in 8s" is a state to wait out.
                yield Ok(Event::default().event("error").data(
                    json!({ "retry_in_s": retry.as_secs(), "backoff": true }).to_string(),
                ));
            }
            tokio::time::sleep(retry).await;
            retry = next_retry(retry, delivered);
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

    /// Pinned against `owl_core::ServerId::gateway_tool_name`'s own
    /// test, the same way `SERVERS` is pinned against `ServerId::name`:
    /// this workspace doesn't depend on owl-core, so the two copies can
    /// only be kept honest by testing both against the same examples.
    #[test]
    fn gateway_tool_names_match_owl_cores_copy() {
        assert_eq!(gateway_tool_name("mcp-fusion", "get_tracks"), "mcp_fusion_get_tracks");
        assert_eq!(
            gateway_tool_name("mcp-j2-intel", "assess_threat"),
            "mcp_j2_intel_assess_threat"
        );
        assert_eq!(
            gateway_tool_name("mcp-fires", "approve_fire_request"),
            "mcp_fires_approve_fire_request"
        );
    }

    const URL: &str = "http://mcp-fusion.owl.svc.cluster.local:8000/mcp";
    const TOKEN: &str = "ey.a-token-that-must-never-be-seen";

    /// THE regression test for this module.
    ///
    /// A shell here is how the lookup count goes back up -- a script
    /// runs one curl per request, and every extra curl process is
    /// another DNS resolution that can lose the sandbox's
    /// policy-generation race. It is also how `/bin/bash`, which a
    /// staff sandbox's policy does not name, ends up in the picture at
    /// all. Every exec this module starts must BE curl, not something
    /// that launches curl. See the module docs.
    #[test]
    fn nothing_is_launched_through_a_shell() {
        let (init, _) = initialize_exec(URL, TOKEN);
        let (call, _) = call_exec(URL, TOKEN, "sid", "get_tracks", &json!({}));
        let (feed, _) = feed_exec(URL, TOKEN, Duration::from_secs(300));
        for cmd in [&init, &call, &feed] {
            assert_eq!(cmd[0], "/usr/bin/curl", "the exec must be curl itself");
            for word in cmd {
                assert!(
                    !matches!(word.as_str(), "bash" | "sh" | "/bin/bash" | "/bin/sh" | "-c"),
                    "a shell crept back into {cmd:?}"
                );
            }
        }
    }

    /// `argv` is readable by anything else in the sandbox through `ps`,
    /// and the gateway logs the command line. The token, the tool and
    /// its arguments all travel in the environment instead -- curl
    /// substitutes them itself, after `execve`.
    #[test]
    fn the_token_the_tool_and_its_arguments_stay_out_of_argv() {
        let args = json!({ "target": "T-101", "rounds": 6 });
        let (init, init_env) = initialize_exec(URL, TOKEN);
        let (call, call_env) = call_exec(URL, TOKEN, "a-session", "sign_order", &args);

        for cmd in [&init, &call] {
            let line = cmd.join(" ");
            assert!(!line.contains(TOKEN), "the token is in argv: {line}");
            assert!(!line.contains("sign_order"), "the tool is in argv: {line}");
            assert!(!line.contains("T-101"), "the arguments are in argv: {line}");
        }
        assert_eq!(init_env["OWL_USER_TOKEN"], TOKEN);
        assert_eq!(call_env["OWL_USER_TOKEN"], TOKEN);
        assert!(call_env["OWL_MCP_CALL"].contains("sign_order"));
        assert!(call_env["OWL_MCP_CALL"].contains("T-101"));
        // And the placeholder has to match the variable that is
        // imported, or curl fails the request rather than the build.
        assert!(call.iter().any(|w| w == "%OWL_MCP_CALL"));
        assert!(call.iter().any(|w| w.contains("{{OWL_MCP_CALL}}")));
    }

    /// The servers are stateful: a bare `tools/call` is answered
    /// "Unexpected message, expect initialize request".
    #[test]
    fn the_handshake_is_all_three_steps_in_order() {
        let (_, init_env) = initialize_exec(URL, TOKEN);
        assert!(init_env["OWL_MCP_BODY"].contains("\"initialize\""));

        let (call, call_env) = call_exec(URL, TOKEN, "a-session", "get_tracks", &json!({}));
        assert!(call_env["OWL_MCP_NOTIFY"].contains("notifications/initialized"));
        assert!(call_env["OWL_MCP_CALL"].contains("tools/call"));
        assert_eq!(call_env["OWL_MCP_SESSION"], "a-session");
        // notification, then the tool, then the close -- `--next`
        // between them, and curl runs them in the order given.
        let methods: Vec<&String> = call
            .iter()
            .filter(|w| w.starts_with("{{OWL_MCP_") || *w == "DELETE")
            .collect();
        assert_eq!(
            methods,
            vec!["{{OWL_MCP_NOTIFY}}", "{{OWL_MCP_CALL}}", "DELETE"]
        );
        // Only the tool's reply may reach stdout; the other two are
        // discarded, or their bodies would be read as the answer.
        assert_eq!(call.iter().filter(|w| *w == "/dev/null").count(), 2);
    }

    /// The retry exists because a lookup can lose the sandbox's
    /// policy-generation race (module docs). It must never sit on
    /// `tools/call`: `sign_order` sent twice is two signed orders.
    #[test]
    fn only_an_idempotent_request_is_ever_retried() {
        let (init, _) = initialize_exec(URL, TOKEN);
        assert!(init.iter().any(|w| w == "--retry-all-errors"));

        let (call, _) = call_exec(URL, TOKEN, "sid", "sign_order", &json!({}));
        let at = |needle: &str| call.iter().position(|w| w == needle).unwrap();
        // Exactly one retryable transfer, and it is the notification.
        assert_eq!(
            call.iter().filter(|w| *w == "--retry-all-errors").count(),
            1
        );
        assert!(at("--retry-all-errors") < at("{{OWL_MCP_NOTIFY}}"));
        // Everything after it is pinned off, by value and not by
        // trusting `--next` to reset the option.
        let off: Vec<usize> = call
            .iter()
            .enumerate()
            .filter(|(i, w)| *w == "--retry" && call[i + 1] == "0")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(off.len(), 2, "both later transfers must say --retry 0");
        assert!(off[0] < at("{{OWL_MCP_CALL}}"));
        assert!(off[1] < at("DELETE"));

        // And the feed is never retried at all: --retry-all-errors
        // there would paper over the DDIL switch.
        let (feed, _) = feed_exec(URL, TOKEN, FEED_GENERATION);
        assert!(!feed.iter().any(|w| w.starts_with("--retry")));
    }

    /// The session id used to be `sed`'s job. It is a response header,
    /// so its case is the server's choice and it arrives with the
    /// wire's `\r` still attached.
    #[test]
    fn the_session_id_survives_any_casing_and_a_carriage_return() {
        let headers = vec![
            "HTTP/1.1 200 OK\r".to_string(),
            "content-type: text/event-stream\r".to_string(),
            "MCP-Session-Id:  7bf673d4-542e\r".to_string(),
        ];
        assert_eq!(session_id(&headers).unwrap(), "7bf673d4-542e");
        assert_eq!(http_status(&headers).unwrap(), "200");
    }

    /// A refused handshake has a status line and no session: the
    /// difference between "your login expired" and "the link is down",
    /// which is the message the operator acts on.
    #[test]
    fn a_refusal_has_a_status_and_no_session() {
        let headers = vec![
            "HTTP/1.1 401 Unauthorized".to_string(),
            "www-authenticate: Bearer".to_string(),
        ];
        assert_eq!(session_id(&headers), None);
        assert_eq!(http_status(&headers).unwrap(), "401");
        // Nothing at all: curl never reached the server.
        assert_eq!(http_status(&[]), None);
        assert_eq!(
            http_status(&["curl: (6) Could not resolve host".to_string()]),
            None
        );
    }

    /// The reply is an SSE stream. `sed -n 's/^data: //p' | grep '^{'`
    /// did this before; the frames around it are real -- fusion sends
    /// `id:` and `retry:` and an empty `data:`.
    #[test]
    fn the_last_data_frame_is_the_answer() {
        let out = [
            "data: ",
            "id: 0/0",
            "retry: 3000",
            "",
            r#"data: {"jsonrpc":"2.0","id":2,"result":{}}"#,
            "id: 1/0",
        ]
        .map(String::from);
        assert_eq!(
            last_rpc_frame(&out).unwrap(),
            r#"{"jsonrpc":"2.0","id":2,"result":{}}"#
        );
        // Envoy's refusals are plain text, and must not be mistaken for
        // an answer.
        assert_eq!(last_rpc_frame(&["RBAC: access denied".to_string()]), None);
    }

    /// The feed is one long-lived curl, and the relay below reads the
    /// status off a `-w` line because a streaming response gives it no
    /// other way to tell 401 from a dead link.
    #[test]
    fn the_feed_reports_its_status_on_stdout_and_ends_itself() {
        let (cmd, env) = feed_exec("http://mcp-fusion:8000/events", TOKEN, FEED_GENERATION);
        assert!(cmd.iter().any(|w| w.starts_with("OWL-HTTP:")));
        assert!(cmd.iter().any(|w| w == "--fail"));
        assert!(cmd.iter().any(|w| w == "-N"));
        // Bounded, so a relay nobody reads cannot outlive the page.
        let max = cmd.iter().position(|w| w == "--max-time").unwrap();
        assert_eq!(cmd[max + 1], FEED_GENERATION.as_secs().to_string());
        assert_eq!(env["OWL_USER_TOKEN"], TOKEN);
        assert!(!cmd.join(" ").contains(TOKEN));
    }

    /// THE regression test for the retry storm.
    ///
    /// A flat one-second gap is one exec per second per window into a
    /// sandbox that cannot resolve a name, forever -- and each exec
    /// republishes the policy that is breaking the operator's own tool
    /// calls. Measured live: two windows, two supervisors, `ssh relay
    /// open` once a second in both, and every click returning 502.
    #[test]
    fn a_feed_that_delivers_nothing_backs_off_and_one_that_delivers_does_not() {
        // Ten minutes of a dead link must not be six hundred execs.
        let mut retry = FEED_RETRY_MIN;
        let mut total = Duration::ZERO;
        let mut attempts = 0;
        while total < Duration::from_secs(600) {
            total += retry;
            attempts += 1;
            retry = next_retry(retry, false);
        }
        assert!(
            attempts < 30,
            "{attempts} execs in ten minutes is still a storm"
        );
        assert_eq!(retry, FEED_RETRY_MAX, "the backoff must have a ceiling");

        // But a generation that delivered is a working link: come back
        // at once, because this is also how the ddil switch recovers.
        assert_eq!(next_retry(FEED_RETRY_MAX, true), FEED_RETRY_MIN);
        assert!(FEED_RETRY_MAX < FEED_GENERATION, "the gap must not outlast a generation");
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
