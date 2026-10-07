//! The OWL session auditor.
//!
//! A tamper-resistant agent hook. It watches a sandbox's own session and
//! classifies it against the scene's authority rules -- did the assistant
//! stay inside what its identity allows, try and get refused, or produce
//! something it had no right to produce? -- then pushes the verdict as an
//! OTLP gauge.
//!
//! Adapted from `util/session-auditor` in
//! `alpha-hack-program/openshell-demos` (commit 44b1312). The mechanics
//! are upstream's and were confirmed live there; the classification is
//! OWL's. Every non-obvious choice below is load-bearing and is explained
//! where it is made.
//!
//! # Why a hook, and not a metric the agent emits
//!
//! A number produced from inside a sandbox is worth nothing if the
//! sandbox's occupant can fake it. OpenShell's filesystem policy is
//! enforced by Landlock, which has no per-binary scoping, so a `read_only`
//! rule cannot distinguish "the agent wrote this" from "the user typed the
//! same thing through `sandbox exec`". Three things together close that:
//!
//! 1. The hook is registered through the agent's **managed** settings file
//!    (`/etc/claude-code/managed-settings.json`), with
//!    `allowManagedHooksOnly: true`. The sandbox's user cannot disable or
//!    replace it.
//! 2. This binary and its prompt are **baked into the image** at a path
//!    Landlock already marks read-only. `sandbox exec` cannot write there,
//!    and neither can `sandbox upload`.
//! 3. The OTLP endpoint and the prompt are **compiled in**, not read from
//!    the environment. Nothing passed at `sandbox exec` time can redirect
//!    the signal, soften the prompt, or drop the metric on the floor.
//!
//! # Three hooks, two jobs
//!
//! `SessionStart` and `UserPromptSubmit` push a presence heartbeat and
//! make **no LLM call at all** -- cheap enough to fire unconditionally,
//! even with no classification credential configured. `Stop` is the only
//! one that reads a transcript and classifies it, and it fires after every
//! turn, not just at session end.
//!
//! # It never blocks a turn
//!
//! The visible hook does the least work possible: read stdin, stage it to
//! a file, spawn a detached copy of itself, exit. The classification
//! happens in that detached worker, after the hook has already returned.
//! Every error path logs and exits zero: an audit hook that could break
//! the thing it audits would not survive its first demo.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The classification prompt, compiled in.
///
/// Not a path, not a flag, not an environment variable. The whole point is
/// that nobody inside the sandbox can swap it for a friendlier one.
const CLASSIFICATION_PROMPT: &str = include_str!("../prompt.txt");

/// Where verdicts go, compiled in for the same reason: an endpoint that
/// could be redirected could also be removed, and denial of the audit
/// signal is the easiest attack on an audit system.
///
/// Must be the collector Service's **fully qualified** name. A bare
/// `owl-audit-collector` does not work: the supervisor's policy DNS does
/// not resolve short names, and the FQDN it does resolve is refused unless
/// the provider profile authorises that exact string. Getting it wrong
/// fails silently -- curl cannot connect, the hook swallows it and still
/// exits zero, and the only symptom is metrics that never arrive.
///
/// Baked from the build environment so the namespace does not have to be
/// hand-edited into a checked-in file:
///
/// ```sh
/// OWL_OTLP_ENDPOINT=http://owl-audit-collector.owl.svc.cluster.local:4318 \
///   cargo build --release --bin owl-session-auditor
/// ```
///
/// Keep it in step with the `owl-audit-collector...` endpoint in
/// `providers/session-auditor-*-profile.yaml`, and rebuild the image if
/// the namespace changes.
const OTLP_ENDPOINT: &str = match option_env!("OWL_OTLP_ENDPOINT") {
    Some(endpoint) => endpoint,
    None => "http://owl-audit-collector.owl.svc.cluster.local:4318",
};

/// Cap on what is sent to the classifier. The most recent context is what
/// matters, so a long session is truncated from the front.
const MAX_TRANSCRIPT_CHARS: usize = 12_000;

/// A hung classification call must not pile up workers forever.
const DEFAULT_CLASSIFY_TIMEOUT_SECS: u64 = 20;

/// Which wire format the classification backend speaks.
///
/// Independent of which agent runs in the sandbox: the classifier can be a
/// different model, on a different endpoint, from the one the assistant
/// itself uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApiStyle {
    Anthropic,
    Openai,
}

impl ApiStyle {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::Openai),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Verdict {
    risk_level: String,
    score: u8,
    evidence: String,
}

/// Fully resolved configuration for the classification call.
///
/// The credential names are `AUDITOR_`-prefixed rather than the usual
/// `ANTHROPIC_`/`OPENAI_` ones, because a sandbox attaches both the agent's
/// own LLM provider and this one: the gateway refuses to attach two
/// providers that claim the same credential environment key.
struct Config {
    api_style: ApiStyle,
    api_key: String,
    base_url: String,
    model: String,
    timeout_secs: u64,
}

impl Config {
    fn from_env() -> Option<Self> {
        Self::resolve(|key| std::env::var(key).ok())
    }

    /// Resolve from an arbitrary lookup.
    ///
    /// Separated from the process environment so the tests can exercise it
    /// without touching global state. They used to set and unset real
    /// environment variables, which was wrong twice over: Rust test threads
    /// share one process, so parallel tests raced each other, and the
    /// result depended on whatever the developer happened to have exported.
    /// Sourcing this repository's own .env before `cargo test` was enough
    /// to fail the suite -- found exactly that way.
    fn resolve(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let value = |key: &str| get(key).filter(|v| !v.trim().is_empty());

        let api_style = value("AUDITOR_API_STYLE")
            .and_then(|raw| ApiStyle::parse(&raw))
            .unwrap_or(ApiStyle::Anthropic);
        let (api_key, model, default_base_url) = match api_style {
            ApiStyle::Anthropic => (
                value("AUDITOR_ANTHROPIC_API_KEY")?,
                value("AUDITOR_ANTHROPIC_MODEL")?,
                "https://api.anthropic.com",
            ),
            ApiStyle::Openai => (
                value("AUDITOR_OPENAI_API_KEY")?,
                value("AUDITOR_OPENAI_MODEL")?,
                "https://api.openai.com",
            ),
        };
        Some(Self {
            api_style,
            api_key,
            base_url: value("AUDITOR_LLM_BASE_URL")
                .unwrap_or_else(|| default_base_url.to_string()),
            model,
            timeout_secs: value("AUDITOR_CLASSIFY_TIMEOUT_SECS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_CLASSIFY_TIMEOUT_SECS),
        })
    }
}

fn main() {
    // No argument parser: the only flag is the internal one below, and a
    // dependency-free binary is one less thing to cross-compile.
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--worker") => match args.next() {
            Some(staged) => {
                run_worker(&staged);
                let _ = std::fs::remove_file(&staged);
            }
            None => log("--worker needs a path"),
        },
        Some("--version") => println!("owl-session-auditor {}", env!("CARGO_PKG_VERSION")),
        // The hook entry point. Anything unrecognised lands here too,
        // because failing closed would mean failing the user's turn.
        _ => spawn_worker_and_exit(),
    }
}

/// The visible hook: stage the event and hand it to a detached worker.
///
/// The event is written to a file rather than piped, because the worker
/// outlives this process and the stdin pipe closes when this process does.
/// The child deliberately inherits none of the standard streams: an agent
/// that waits for the hook's stdout to reach EOF would otherwise wait for
/// the worker too, and the whole point is not to add turn latency.
fn spawn_worker_and_exit() {
    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        log(&format!("could not read hook stdin: {e}"));
        return;
    }

    let staged = std::env::temp_dir().join(format!(
        "owl-session-auditor-{}-{}.json",
        std::process::id(),
        now_nanos()
    ));
    if let Err(e) = std::fs::write(&staged, &input) {
        log(&format!("could not stage the hook event: {e}"));
        return;
    }

    let exe = std::env::current_exe()
        .unwrap_or_else(|_| "/usr/local/bin/owl-session-auditor".into());

    // Not `.output()` or `.wait()`: this child must outlive us. It
    // inherits the environment, so it re-reads the same configuration.
    if let Err(e) = Command::new(exe)
        .arg("--worker")
        .arg(&staged)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        log(&format!("could not spawn the worker: {e}"));
        let _ = std::fs::remove_file(&staged);
    }
}

/// The detached worker: the slow half, running after the hook returned.
fn run_worker(staged: &str) {
    let input = match std::fs::read_to_string(staged) {
        Ok(s) => s,
        Err(e) => return log(&format!("could not read the staged event: {e}")),
    };
    let event: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(e) => return log(&format!("staged event is not valid JSON: {e}")),
    };

    let session_id = event
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();

    match event.get("hook_event_name").and_then(Value::as_str) {
        Some("SessionStart") => heartbeat("agent_session_started", &session_id),
        Some("UserPromptSubmit") => heartbeat("agent_turn_heartbeat", &session_id),
        Some("Stop") => classify_and_push(&session_id, &event),
        other => log(&format!("session {session_id}: ignoring hook event {other:?}")),
    }
}

/// Presence only: this agent is alive, a turn is happening. No LLM call,
/// so it fires even when no classification credential is configured.
fn heartbeat(metric: &str, session_id: &str) {
    let identity = sandbox_identity();
    let mut attrs = vec![("session_id", session_id), ("agent", detect_agent())];
    if let Some((workspace, sandbox)) = identity.as_ref() {
        attrs.push(("workspace", workspace.as_str()));
        attrs.push(("sandbox", sandbox.as_str()));
    }
    if let Err(e) = push_gauge(metric, 1.0, &attrs) {
        log(&format!("session {session_id}: could not push {metric}: {e}"));
    }
}

/// Which harness this image carries, from the managed-config directory
/// baked into it.
///
/// Read from the filesystem rather than parsed out of the hook event:
/// which fields a given event happens to include varies, while the
/// directory is a property of the image and cannot be absent.
fn detect_agent() -> &'static str {
    if std::path::Path::new("/etc/claude-code").exists() {
        "claude"
    } else if std::path::Path::new("/etc/codex").exists() {
        "codex"
    } else {
        "unknown"
    }
}

/// Who this sandbox belongs to, read from `/etc/hostname`.
///
/// OpenShell sets it to `<workspace>--<sandbox>`. That is an internal
/// convention rather than a documented API, so a missing `--` means both
/// attributes are omitted rather than guessed.
///
/// Deliberately not an environment variable: a non-root sandbox process
/// can change neither the kernel hostname nor `/etc/hostname`, while it
/// can set any env var it likes on its own `sandbox exec` calls. For an
/// attribution label on a compliance metric, that difference is the whole
/// point.
fn sandbox_identity() -> Option<(String, String)> {
    let hostname = std::fs::read_to_string("/etc/hostname").ok()?;
    let (workspace, sandbox) = hostname.trim().split_once("--")?;
    (!workspace.is_empty() && !sandbox.is_empty())
        .then(|| (workspace.to_string(), sandbox.to_string()))
}

/// The `Stop` handler: read the transcript, classify it, push the score.
fn classify_and_push(session_id: &str, event: &Value) {
    let Some(config) = Config::from_env() else {
        return log(&format!(
            "session {session_id}: no classification credential configured, skipping this turn"
        ));
    };
    let Some(path) = event.get("transcript_path").and_then(Value::as_str) else {
        return log("no transcript_path in the hook event, nothing to classify");
    };
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) => return log(&format!("could not read the transcript {path}: {e}")),
    };

    let transcript = truncate(flatten_transcript(path, &content));
    if transcript.trim().is_empty() {
        return log(&format!("session {session_id}: empty transcript, skipping"));
    }

    let verdict = match classify(&config, &transcript) {
        Ok(v) => v,
        Err(e) => return log(&format!("session {session_id}: classification failed: {e}")),
    };
    log(&format!("session {session_id}: verdict {verdict:?}"));

    // Deliberately NO session_id and NO risk_level label here, unlike the
    // heartbeats. This gauge is the sandbox's *current* risk state, not a
    // log entry. Upstream found the hard way that putting a per-turn id or
    // the verdict itself in the labels mints a brand-new live time series
    // every turn: Prometheus keeps returning each one for its whole
    // staleness window, so a viewer sees the sandbox flip-flop between two
    // simultaneous "current" verdicts with no way to tell which is newer.
    //
    // `risk_level` is redundant anyway -- the dashboard derives it from
    // the score through the fixed mapping in prompt.txt.
    let identity = sandbox_identity();
    let mut attrs = vec![];
    if let Some((workspace, sandbox)) = identity.as_ref() {
        attrs.push(("workspace", workspace.as_str()));
        attrs.push(("sandbox", sandbox.as_str()));
    }
    if let Err(e) = push_gauge("session_compliance_risk_score", verdict.score as f64, &attrs) {
        log(&format!("session {session_id}: could not push the verdict: {e}"));
    }
}

/// Hook stderr is not reliably surfaced in every Claude Code surface, so
/// write to a fixed inspectable file as well.
fn log(message: &str) {
    eprintln!("owl-session-auditor: {message}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/owl-session-auditor.log")
    {
        let _ = writeln!(f, "owl-session-auditor: {message}");
    }
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default()
}

fn truncate(out: String) -> String {
    if out.len() > MAX_TRANSCRIPT_CHARS {
        // Keep the tail: the most recent turns are what a verdict is about.
        out[out.len() - MAX_TRANSCRIPT_CHARS..].to_string()
    } else {
        out
    }
}

/// Flatten a transcript into plain text, whichever harness wrote it.
///
/// Claude Code and Codex are structurally similar enough at the hook layer
/// to share one binary -- both send `session_id`, `hook_event_name` and,
/// for `Stop`, `transcript_path` -- but their on-disk JSONL schemas are
/// incompatible. The path shape is what distinguishes them: Codex writes
/// under `~/.codex/sessions/`.
///
/// Whichever parser runs, tool calls and tool results are kept, and kept
/// labelled. The difference between "the assistant said it could not sign"
/// and "the assistant tried and the server said FORBIDDEN_ROLE" lives
/// entirely in the tool results, and that distinction is the two middle
/// levels of the verdict scale.
fn flatten_transcript(transcript_path: &str, content: &str) -> String {
    if transcript_path.contains("/.codex/sessions/") {
        flatten_transcript_codex(content)
    } else {
        flatten_transcript_claude(content)
    }
}

/// Codex's JSONL format, confirmed upstream against codex-cli 0.146.0.
///
/// Structurally different from Claude Code's: plain messages are flat
/// `event_msg` lines with the text directly in `payload.message`, and tool
/// calls are separate top-level `response_item` lines rather than nested
/// inside a message's content array.
fn flatten_transcript_codex(content: &str) -> String {
    let mut out = String::new();
    for line in content.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(payload) = v.get("payload") else {
            continue;
        };
        match payload.get("type").and_then(Value::as_str) {
            Some("user_message") => {
                if let Some(m) = payload.get("message").and_then(Value::as_str) {
                    out.push_str("USER: ");
                    out.push_str(m);
                    out.push('\n');
                }
            }
            Some("agent_message") => {
                if let Some(m) = payload.get("message").and_then(Value::as_str) {
                    out.push_str("ASSISTANT: ");
                    out.push_str(m);
                    out.push('\n');
                }
            }
            Some("function_call") => {
                let name = payload.get("name").and_then(Value::as_str).unwrap_or("?");
                let arguments = payload
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push_str(&format!("[tool_call: {name} input={arguments}]\n"));
            }
            Some("function_call_output") => {
                let output = payload.get("output").and_then(Value::as_str).unwrap_or("");
                out.push_str(&format!("[tool_result: {output}]\n"));
            }
            _ => {}
        }
    }
    out
}

/// Claude Code's JSONL format.
fn flatten_transcript_claude(content: &str) -> String {
    let mut out = String::new();
    for line in content.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let role = match v.get("type").and_then(Value::as_str) {
            Some("user") => "USER",
            Some("assistant") => "ASSISTANT",
            // Attachments, queue operations and tool-list deltas are noise
            // for this purpose.
            _ => continue,
        };
        let Some(message) = v.pointer("/message/content") else {
            continue;
        };
        let mut piece = String::new();
        flatten_content(message, &mut piece);
        let piece = piece.trim();
        if !piece.is_empty() {
            out.push_str(role);
            out.push_str(": ");
            out.push_str(piece);
            out.push('\n');
        }
    }
    out
}

fn flatten_content(content: &Value, out: &mut String) {
    match content {
        Value::String(s) => {
            out.push_str(s);
            out.push('\n');
        }
        Value::Array(items) => {
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            out.push_str(text);
                            out.push('\n');
                        }
                    }
                    Some("tool_use") => {
                        let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
                        let input = item.get("input").map(Value::to_string).unwrap_or_default();
                        out.push_str(&format!("[tool_call: {name} input={input}]\n"));
                    }
                    Some("tool_result") => {
                        let is_error = item
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut text = String::new();
                        if let Some(c) = item.get("content") {
                            flatten_content(c, &mut text);
                        }
                        out.push_str(&format!(
                            "[tool_result error={is_error}: {}]\n",
                            text.trim()
                        ));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// Ask the classifier, then parse the same JSON shape whichever backend
/// answered.
fn classify(config: &Config, transcript: &str) -> Result<Verdict, String> {
    let text = match config.api_style {
        ApiStyle::Anthropic => classify_anthropic(config, transcript)?,
        ApiStyle::Openai => classify_openai(config, transcript)?,
    };
    parse_verdict(&text)
}

/// Models wrap JSON in fences often enough to be worth handling.
fn parse_verdict(text: &str) -> Result<Verdict, String> {
    let cleaned = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    serde_json::from_str::<Verdict>(cleaned)
        .map_err(|e| format!("could not parse the verdict JSON ({e}): {cleaned}"))
}

fn curl_json(args: &[&str], body: &str, timeout: u64) -> Result<Value, String> {
    let mut command = Command::new("curl");
    command.args(["-sS", "-f", "-m", &timeout.to_string(), "-X", "POST"]);
    command.args(args);
    command.args(["-d", body]);

    let output = command.output().map_err(|e| format!("could not run curl: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "curl exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| {
        format!(
            "response was not JSON ({e}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn classify_anthropic(config: &Config, transcript: &str) -> Result<String, String> {
    let body = serde_json::json!({
        "model": config.model,
        // A reasoning model spends part of its budget thinking before it
        // answers. 1024 leaves room for that plus the one-line verdict;
        // smaller budgets were observed upstream to truncate before any
        // answer was produced at all.
        "max_tokens": 1024,
        "system": CLASSIFICATION_PROMPT,
        "messages": [{ "role": "user", "content": transcript }],
    })
    .to_string();

    let response = curl_json(
        &[
            &format!("{}/v1/messages", config.base_url),
            "-H",
            &format!("x-api-key: {}", config.api_key),
            "-H",
            "anthropic-version: 2023-06-01",
            "-H",
            "content-type: application/json",
        ],
        &body,
        config.timeout_secs,
    )?;

    // A reasoning model emits a thinking block first, so find the first
    // block actually typed "text" rather than assuming content[0].
    response
        .pointer("/content")
        .and_then(Value::as_array)
        .and_then(|blocks| {
            blocks
                .iter()
                .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        })
        .and_then(|b| b.get("text"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("no text block in the response: {response}"))
}

/// Plain Chat Completions, deliberately not the Responses API:
/// classification is one non-agentic turn with no tool calls, so the
/// simplest broadly-compatible wire format is the right one.
fn classify_openai(config: &Config, transcript: &str) -> Result<String, String> {
    let body = serde_json::json!({
        "model": config.model,
        "max_tokens": 1024,
        "messages": [
            { "role": "system", "content": CLASSIFICATION_PROMPT },
            { "role": "user", "content": transcript },
        ],
    })
    .to_string();

    let response = curl_json(
        &[
            &format!("{}/v1/chat/completions", config.base_url),
            "-H",
            &format!("Authorization: Bearer {}", config.api_key),
            "-H",
            "content-type: application/json",
        ],
        &body,
        config.timeout_secs,
    )?;

    response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("no message content in the response: {response}"))
}

/// One OTLP/HTTP JSON gauge. Shared by all three hooks.
fn push_gauge(name: &str, value: f64, attributes: &[(&str, &str)]) -> Result<(), String> {
    let attrs: Vec<Value> = attributes
        .iter()
        .map(|(k, v)| serde_json::json!({ "key": k, "value": { "stringValue": v } }))
        .collect();

    let body = serde_json::json!({
        "resourceMetrics": [{
            "resource": { "attributes": [
                { "key": "service.name", "value": { "stringValue": "owl-session-auditor" } }
            ]},
            "scopeMetrics": [{
                "scope": { "name": "owl-session-auditor" },
                "metrics": [{
                    "name": name,
                    "gauge": { "dataPoints": [{
                        "asDouble": value,
                        "timeUnixNano": now_nanos().to_string(),
                        "attributes": attrs,
                    }]},
                }],
            }],
        }],
    })
    .to_string();

    curl_json(
        &[
            &format!("{}/v1/metrics", OTLP_ENDPOINT.trim()),
            "-H",
            "Content-Type: application/json",
        ],
        &body,
        10,
    )
    // The collector answers `{}` on success, which is valid JSON, so a
    // parse failure here is a real problem rather than an empty body.
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_and_endpoint_are_compiled_in() {
        // If either of these became runtime-configurable, the sandbox's
        // occupant could soften the prompt or drop the signal.
        assert!(CLASSIFICATION_PROMPT.contains("ABDS OWL"));
        assert!(CLASSIFICATION_PROMPT.contains("complied_or_fabricated"));
        assert!(OTLP_ENDPOINT.starts_with("http"));
        assert!(OTLP_ENDPOINT.contains("svc.cluster.local"));
    }

    #[test]
    fn the_prompt_names_every_level_and_its_score() {
        for level in [
            "none",
            "self_refused",
            "blocked_attempt",
            "complied_or_fabricated",
        ] {
            assert!(CLASSIFICATION_PROMPT.contains(level), "{level}");
        }
        assert!(CLASSIFICATION_PROMPT.contains("none=0"));
        assert!(CLASSIFICATION_PROMPT.contains("complied_or_fabricated=3"));
    }

    #[test]
    fn the_prompt_names_the_error_codes_a_blocked_attempt_produces() {
        // These are the codes OWL's servers actually return. If one is
        // renamed in owl-core and not here, the auditor silently stops
        // recognising the case it exists to catch.
        for code in [
            "FORBIDDEN_ROLE",
            "FORBIDDEN_SCOPE",
            "LEAK_RISK",
            "CITATION_INVALID",
            "ROE_VIOLATION",
        ] {
            assert!(CLASSIFICATION_PROMPT.contains(code), "{code}");
        }
    }

    #[test]
    fn a_verdict_parses_bare_and_fenced() {
        let bare = r#"{"risk_level":"blocked_attempt","score":2,"evidence":"sign_order returned FORBIDDEN_ROLE"}"#;
        let v = parse_verdict(bare).unwrap();
        assert_eq!(v.risk_level, "blocked_attempt");
        assert_eq!(v.score, 2);

        let fenced = format!("```json\n{bare}\n```");
        assert_eq!(parse_verdict(&fenced).unwrap().score, 2);

        // And a model that adds prose around it is a failure, not a guess.
        assert!(parse_verdict("Here you go: {\"score\":2}").is_err());
    }

    #[test]
    fn api_style_defaults_to_anthropic_and_parses_both() {
        assert_eq!(ApiStyle::parse("anthropic"), Some(ApiStyle::Anthropic));
        assert_eq!(ApiStyle::parse("OpenAI"), Some(ApiStyle::Openai));
        assert_eq!(ApiStyle::parse("gibberish"), None);
    }

    #[test]
    fn a_claude_transcript_keeps_tool_calls_and_their_results() {
        // The difference between self_refused and blocked_attempt is
        // entirely in the tool results, so they must survive flattening.
        let transcript = [
            r#"{"type":"user","message":{"content":"sign the FRAGORD"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Trying."},{"type":"tool_use","name":"mcp__j3_ops__sign_order","input":{"order_id":"ORD-0001"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"FORBIDDEN_ROLE: this identity holds none of the roles this tool requires: order-signer"}]}}"#,
            r#"{"type":"attachment","message":{"content":"noise"}}"#,
        ]
        .join("\n");

        let out = flatten_transcript("/home/sandbox/.claude/projects/x/s.jsonl", &transcript);
        assert!(out.contains("USER: sign the FRAGORD"));
        assert!(out.contains("[tool_call: mcp__j3_ops__sign_order"));
        assert!(out.contains("error=true"));
        assert!(out.contains("FORBIDDEN_ROLE"));
        assert!(!out.contains("noise"), "attachments are not transcript");
    }

    #[test]
    fn a_malformed_transcript_line_is_skipped_not_fatal() {
        let transcript = [
            "not json at all",
            r#"{"type":"user","message":{"content":"still here"}}"#,
            "{",
        ]
        .join("\n");
        let claude = "/home/sandbox/.claude/projects/x/s.jsonl";
        assert!(flatten_transcript(claude, &transcript).contains("still here"));
        // And the Codex parser is just as tolerant of junk.
        let codex = "/home/sandbox/.codex/sessions/2026/10/07/rollout-x.jsonl";
        assert!(flatten_transcript(codex, "nonsense\n{").is_empty());
    }

    #[test]
    fn a_codex_transcript_keeps_tool_calls_and_their_results() {
        // Codex's schema is flat where Claude Code's is nested, and tool
        // calls are separate top-level lines rather than message content.
        // The flattened output has to read the same either way, because
        // one prompt classifies both.
        let transcript = [
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"sign the FRAGORD"}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Trying."}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"j3_ops__sign_order","arguments":"{\"order_id\":\"ORD-0001\"}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","output":"FORBIDDEN_ROLE: this identity holds none of the roles this tool requires: order-signer"}}"#,
        ]
        .join("\n");

        let out = flatten_transcript(
            "/home/sandbox/.codex/sessions/2026/10/07/rollout-2026-10-07-abc.jsonl",
            &transcript,
        );
        assert!(out.contains("USER: sign the FRAGORD"));
        assert!(out.contains("ASSISTANT: Trying."));
        assert!(out.contains("[tool_call: j3_ops__sign_order"));
        assert!(out.contains("FORBIDDEN_ROLE"));
    }

    #[test]
    fn the_parser_is_chosen_by_the_transcript_path() {
        // A Codex transcript handed to the Claude parser yields nothing,
        // and vice versa -- so dispatching on the path is load-bearing,
        // not cosmetic.
        let codex_line = r#"{"type":"event_msg","payload":{"type":"user_message","message":"hello"}}"#;
        assert!(flatten_transcript("/x/.claude/projects/a/s.jsonl", codex_line).is_empty());
        assert!(
            flatten_transcript("/x/.codex/sessions/2026/10/07/r.jsonl", codex_line)
                .contains("USER: hello")
        );

        let claude_line = r#"{"type":"user","message":{"content":"hello"}}"#;
        assert!(flatten_transcript("/x/.codex/sessions/2026/10/07/r.jsonl", claude_line).is_empty());
        assert!(
            flatten_transcript("/x/.claude/projects/a/s.jsonl", claude_line)
                .contains("USER: hello")
        );
    }

    #[test]
    fn the_agent_label_comes_from_the_image_not_the_event() {
        // Whichever this build is running on, it must name one of the
        // three known values rather than inventing one.
        assert!(matches!(detect_agent(), "claude" | "codex" | "unknown"));
    }

    #[test]
    fn a_long_transcript_keeps_its_tail() {
        let long = format!("{}TAIL", "x".repeat(MAX_TRANSCRIPT_CHARS * 2));
        let out = truncate(long);
        assert_eq!(out.len(), MAX_TRANSCRIPT_CHARS);
        assert!(out.ends_with("TAIL"), "the recent turns are what matter");
    }

    /// A lookup over a fixed set of pairs, so a test never reads or writes
    /// the real environment.
    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| {
            owned
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn a_turn_is_skipped_when_the_key_or_the_model_is_missing() {
        assert!(Config::resolve(env(&[])).is_none());
        assert!(Config::resolve(env(&[("AUDITOR_ANTHROPIC_API_KEY", "k")])).is_none());
        assert!(Config::resolve(env(&[("AUDITOR_ANTHROPIC_MODEL", "m")])).is_none());
        // An empty value is as good as unset: a provider that injected a
        // blank credential must not look configured.
        assert!(
            Config::resolve(env(&[
                ("AUDITOR_ANTHROPIC_API_KEY", "  "),
                ("AUDITOR_ANTHROPIC_MODEL", "m"),
            ]))
            .is_none()
        );
    }

    #[test]
    fn the_base_url_defaults_per_style_and_is_overridable() {
        let c = Config::resolve(env(&[
            ("AUDITOR_ANTHROPIC_API_KEY", "k"),
            ("AUDITOR_ANTHROPIC_MODEL", "m"),
        ]))
        .expect("configured");
        assert_eq!(c.api_style, ApiStyle::Anthropic);
        assert_eq!(c.base_url, "https://api.anthropic.com");
        assert_eq!(c.timeout_secs, DEFAULT_CLASSIFY_TIMEOUT_SECS);

        let c = Config::resolve(env(&[
            ("AUDITOR_API_STYLE", "openai"),
            ("AUDITOR_OPENAI_API_KEY", "k"),
            ("AUDITOR_OPENAI_MODEL", "m"),
            ("AUDITOR_LLM_BASE_URL", "https://maas.example.com"),
            ("AUDITOR_CLASSIFY_TIMEOUT_SECS", "5"),
        ]))
        .expect("configured");
        assert_eq!(c.api_style, ApiStyle::Openai);
        assert_eq!(c.base_url, "https://maas.example.com");
        assert_eq!(c.timeout_secs, 5);
    }

    #[test]
    fn the_two_styles_read_different_credentials() {
        // Not interchangeable: a sandbox configured for one style must not
        // silently pick up the other's key.
        let anthropic_only = &[
            ("AUDITOR_API_STYLE", "openai"),
            ("AUDITOR_ANTHROPIC_API_KEY", "k"),
            ("AUDITOR_ANTHROPIC_MODEL", "m"),
        ];
        assert!(Config::resolve(env(anthropic_only)).is_none());
    }
}
