// SPDX-License-Identifier: Apache-2.0

//! Claude Code's `stream-json` transcript, turned into frames an
//! officer can read.
//!
//! The panel used to show the harness's raw stdout. That was wrong
//! twice over. It did not stream -- `claude -p` buffers its prose to
//! the end of the turn, so the panel sat blank for a minute and then
//! filled in one go -- and what finally arrived was a wall of markdown
//! source with a shell-prompt banner on top:
//!
//! ```text
//! $ claude (deepseek-flash-anthropic at https://maas.apps…)
//! ```
//!
//! which is a developer's diagnostic shown to a J2 officer.
//!
//! Under `--output-format stream-json` the same turn is a sequence of
//! JSON objects, and three of them are worth more than the prose:
//!
//! - `system`/`init` lists the MCP servers the harness **actually
//!   connected**. A day went into "the agent says its servers aren't
//!   connected", and this is that answer printed in the window, every
//!   turn, before the model says anything.
//! - `assistant` carries `tool_use` blocks: the agent reaching for
//!   `mcp__owl-gateway__mcp_j3_ops_sign_order` is visible as it happens.
//! - the matching `tool_result` carries `is_error`, so a **refusal**
//!   -- the thing this whole demo argues about -- is a frame of its
//!   own rather than a sentence the model may or may not mention.
//!
//! WHAT THIS DELIBERATELY DOES NOT DO
//!
//! It does not fail on an object it does not know. Claude Code adds
//! message types between releases and the sandbox's version is
//! upstream's choice (2.1.263 at the time of writing, from
//! `quay.io/aipcc/agentic-ci/claude-sandbox`); a parser that treated a
//! new `type` as an error would turn an upgrade into a blank panel.
//! Unknown objects yield no frame, and a stdout line that is not JSON
//! at all is handed to the caller as diagnostic text -- that is how an
//! authentication failure still reaches the operator.

use serde_json::Value;

/// One MCP server, as the harness found it at startup.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Server {
    pub name: String,
    pub status: String,
    pub ok: bool,
}

/// Something worth showing, out of one line of the transcript.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Frame {
    /// The harness started and said what it is holding.
    Ready {
        model: Option<String>,
        servers: Vec<Server>,
        tools: usize,
    },
    /// A piece of the answer, as it arrives.
    Delta { text: String },
    /// The agent reached for a tool.
    Tool {
        id: String,
        name: String,
        /// The arguments, as given. The panel summarises; the full
        /// object stays available behind a disclosure, because "what
        /// exactly did it ask for" is the question an audit asks.
        input: Value,
    },
    /// What came back. `ok: false` is the interesting case.
    ToolResult { id: String, ok: bool, text: String },
    /// The turn is over.
    Done {
        text: Option<String>,
        is_error: bool,
        duration_ms: Option<u64>,
        turns: Option<u64>,
    },
}

/// Every frame in one line of the harness's stdout.
///
/// A `Vec`, not an `Option`: one `assistant` message can carry several
/// `tool_use` blocks, and the agent calling three servers in one step
/// is ordinary.
pub fn parse(line: &str) -> Vec<Frame> {
    let line = line.trim();
    if !line.starts_with('{') {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    match str_at(&v, "type") {
        Some("system") if str_at(&v, "subtype") == Some("init") => vec![ready(&v)],
        Some("stream_event") => delta(&v).into_iter().collect(),
        Some("assistant") => tool_uses(&v),
        Some("user") => tool_results(&v),
        Some("result") => vec![done(&v)],
        _ => Vec::new(),
    }
}

/// Is this line part of the harness's own protocol at all?
///
/// The difference between "an object this module has no frame for"
/// and "something that is not the transcript" decides where a line is
/// shown, and getting it wrong is loud. One measured turn -- six
/// servers, one tool call, four seconds -- emitted 274 objects this
/// module models nothing for: `system`/`hook_started`,
/// `system`/`hook_response`, `system`/`status`, one per token. Treated
/// as diagnostics they buried the four lines that were real, among
/// them the sandbox's "Claude configuration file not found".
///
/// So: a JSON object is the harness talking to itself and is dropped;
/// anything else is the harness talking to us, and is kept. That is
/// also the safe way round for an upgrade -- a new message type costs
/// nothing, where a new *error* must never be swallowed.
pub fn is_protocol(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('{') && serde_json::from_str::<Value>(line).is_ok()
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn ready(v: &Value) -> Frame {
    let servers = v
        .get("mcp_servers")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|s| {
                    let status = str_at(s, "status").unwrap_or("unknown").to_string();
                    Server {
                        name: str_at(s, "name").unwrap_or("?").to_string(),
                        // "connected" is the only good answer; the
                        // others ("failed", "needs-auth", "pending")
                        // are all reasons the agent has no tools.
                        ok: status == "connected",
                        status,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Frame::Ready {
        model: str_at(v, "model").map(str::to_string),
        servers,
        tools: v
            .get("tools")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
    }
}

/// `--include-partial-messages` turns each token into one of these.
///
/// Only `text_delta`. A `thinking_delta` is the model's reasoning and
/// is not the officer's to read over its shoulder; `input_json_delta`
/// is a tool's arguments arriving character by character, which the
/// complete `tool_use` block carries anyway.
fn delta(v: &Value) -> Option<Frame> {
    let event = v.get("event")?;
    if str_at(event, "type")? != "content_block_delta" {
        return None;
    }
    let delta = event.get("delta")?;
    if str_at(delta, "type")? != "text_delta" {
        return None;
    }
    Some(Frame::Delta {
        text: str_at(delta, "text")?.to_string(),
    })
}

fn content(v: &Value) -> &[Value] {
    v.get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn tool_uses(v: &Value) -> Vec<Frame> {
    content(v)
        .iter()
        .filter(|b| str_at(b, "type") == Some("tool_use"))
        .map(|b| Frame::Tool {
            id: str_at(b, "id").unwrap_or_default().to_string(),
            name: str_at(b, "name").unwrap_or("?").to_string(),
            input: b.get("input").cloned().unwrap_or(Value::Null),
        })
        .collect()
}

fn tool_results(v: &Value) -> Vec<Frame> {
    content(v)
        .iter()
        .filter(|b| str_at(b, "type") == Some("tool_result"))
        .map(|b| Frame::ToolResult {
            id: str_at(b, "tool_use_id").unwrap_or_default().to_string(),
            ok: !b
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text: result_text(b.get("content")),
        })
        .collect()
}

/// A tool result's `content` is a string on some paths and a list of
/// blocks on others. Both have been seen from these servers.
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| str_at(b, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn done(v: &Value) -> Frame {
    Frame::Done {
        // `result` holds the final answer on success and the reason on
        // failure. Either way it is the last thing worth saying.
        text: str_at(v, "result")
            .map(str::to_string)
            .filter(|t| !t.trim().is_empty()),
        // Both, because the two disagree: `is_error` is absent on some
        // failure subtypes, and `subtype` is "success" only on the
        // happy path.
        is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
            || str_at(v, "subtype").is_some_and(|s| s != "success"),
        duration_ms: v.get("duration_ms").and_then(Value::as_u64),
        turns: v.get("num_turns").and_then(Value::as_u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The frame this whole module is worth having for.
    ///
    /// "The six MCP servers in my instructions aren't connected here"
    /// cost a day to diagnose, twice, because nothing in the UI said
    /// what the harness was holding. Now it does, every turn.
    #[test]
    fn init_says_which_servers_the_agent_actually_has() {
        let line = json!({
            "type": "system", "subtype": "init", "model": "deepseek-flash-anthropic",
            "tools": ["Read", "mcp__owl-gateway__mcp_fusion_get_tracks"],
            "mcp_servers": [
                { "name": "fusion", "status": "connected" },
                { "name": "fires", "status": "failed" },
            ],
        })
        .to_string();
        let Frame::Ready {
            model,
            servers,
            tools,
        } = parse(&line).remove(0)
        else {
            panic!("not a Ready frame");
        };
        assert_eq!(model.unwrap(), "deepseek-flash-anthropic");
        assert_eq!(tools, 2);
        assert!(servers[0].ok, "connected must read as connected");
        assert!(!servers[1].ok, "failed is the case the panel must show");
        assert_eq!(servers[1].status, "failed");
    }

    /// A server list that is missing entirely is the no-tools bug in
    /// its original form -- `--mcp-config` not passed at all. It must
    /// not parse as "fine, no servers needed".
    #[test]
    fn no_servers_at_all_is_an_empty_list_not_a_missing_frame() {
        let line = json!({ "type": "system", "subtype": "init" }).to_string();
        let Frame::Ready { servers, .. } = parse(&line).remove(0) else {
            panic!("not a Ready frame");
        };
        assert!(servers.is_empty());
    }

    #[test]
    fn text_arrives_as_deltas_and_thinking_does_not() {
        let text = json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": "Two " } },
        })
        .to_string();
        assert_eq!(
            parse(&text),
            vec![Frame::Delta {
                text: "Two ".to_string()
            }]
        );

        // The model's reasoning is not the officer's to read over its
        // shoulder, and the panel has nowhere sensible to put it.
        let thinking = json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta", "delta": { "type": "thinking_delta", "thinking": "hmm" } },
        })
        .to_string();
        assert!(parse(&thinking).is_empty());
    }

    /// Three servers in one step is ordinary, which is why `parse`
    /// returns a list.
    #[test]
    fn one_message_can_reach_for_several_tools() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [
                { "type": "text", "text": "Let me look." },
                { "type": "tool_use", "id": "t1", "name": "mcp__owl-gateway__mcp_fusion_get_tracks", "input": {} },
                { "type": "tool_use", "id": "t2", "name": "mcp__owl-gateway__mcp_j3_ops_get_mission", "input": { "unit": "TF-1" } },
            ] },
        })
        .to_string();
        let frames = parse(&line);
        assert_eq!(frames.len(), 2, "the text block is covered by the deltas");
        let Frame::Tool { id, name, input } = &frames[1] else {
            panic!("not a Tool frame");
        };
        assert_eq!(id, "t2");
        assert_eq!(name, "mcp__owl-gateway__mcp_j3_ops_get_mission");
        assert_eq!(input["unit"], "TF-1");
    }

    /// The refusal is the demonstration. It has to be a frame of its
    /// own and not a sentence the model may decline to mention.
    #[test]
    fn a_refused_tool_is_flagged_not_buried() {
        let line = json!({
            "type": "user",
            "message": { "content": [{
                "type": "tool_result", "tool_use_id": "t9", "is_error": true,
                "content": [{ "type": "text", "text": "forbidden_role: needs order-signer" }],
            }] },
        })
        .to_string();
        assert_eq!(
            parse(&line),
            vec![Frame::ToolResult {
                id: "t9".to_string(),
                ok: false,
                text: "forbidden_role: needs order-signer".to_string(),
            }]
        );
    }

    /// `content` is a bare string on some paths and a block list on
    /// others, and both have come back from these servers.
    #[test]
    fn a_tool_result_reads_either_shape() {
        let line = json!({
            "type": "user",
            "message": { "content": [{
                "type": "tool_result", "tool_use_id": "t1", "content": "3 tracks",
            }] },
        })
        .to_string();
        let Frame::ToolResult { ok, text, .. } = parse(&line).remove(0) else {
            panic!("not a ToolResult frame");
        };
        assert!(ok, "no is_error means it worked");
        assert_eq!(text, "3 tracks");
    }

    #[test]
    fn the_result_carries_the_answer_and_what_the_turn_cost() {
        let line = json!({
            "type": "result", "subtype": "success", "is_error": false,
            "duration_ms": 48123, "num_turns": 6, "result": "Two companies, east.",
        })
        .to_string();
        assert_eq!(
            parse(&line),
            vec![Frame::Done {
                text: Some("Two companies, east.".to_string()),
                is_error: false,
                duration_ms: Some(48123),
                turns: Some(6),
            }]
        );
    }

    /// `error_max_turns` carries no `is_error` and no answer. Reading
    /// only one of the two fields reports a failed turn as a success
    /// with an empty result, which the panel would render as "done"
    /// above nothing.
    #[test]
    fn a_failure_subtype_is_a_failure_even_without_is_error() {
        let line = json!({ "type": "result", "subtype": "error_max_turns" }).to_string();
        let Frame::Done { is_error, text, .. } = parse(&line).remove(0) else {
            panic!("not a Done frame");
        };
        assert!(is_error);
        assert_eq!(text, None);
    }

    /// Upstream adds message types between releases and the sandbox's
    /// version is their choice. An unknown object must cost nothing.
    #[test]
    fn anything_unrecognised_is_skipped_rather_than_fatal() {
        for line in [
            r#"{"type":"something_added_next_year","payload":{}}"#,
            r#"{"no_type_at_all":true}"#,
            "not json at all",
            "",
            "   ",
        ] {
            assert!(parse(line).is_empty(), "{line} should yield nothing");
        }
    }

    /// The frames this module skips are not diagnostics. One measured
    /// turn produced 274 of them against four lines that were real,
    /// and showing them all is how the real ones get lost.
    #[test]
    fn the_harness_talking_to_itself_is_not_a_diagnostic() {
        for quiet in [
            r#"{"type":"system","subtype":"hook_started","hook_name":"SessionStart:startup"}"#,
            r#"{"type":"system","subtype":"status","status":"requesting"}"#,
            r#"{"type":"invented_next_release"}"#,
        ] {
            assert!(parse(quiet).is_empty());
            assert!(is_protocol(quiet), "{quiet} must not reach the operator");
        }

        // And the ones that must. Both of these were seen in the same
        // turn, on a working cluster.
        for real in [
            "Claude configuration file not found at: /sandbox/.claude.json",
            r#"[claude-code:unrecognized_model] {"model":"deepseek-flash-anthropic"}"#,
            "Invalid API key",
        ] {
            assert!(!is_protocol(real), "{real} must reach the operator");
        }

        // A truncated object is NOT the harness talking to itself: a
        // line that lost its tail is a fault worth seeing.
        assert!(!is_protocol(r#"{"type":"assistant","message""#));
    }
}
