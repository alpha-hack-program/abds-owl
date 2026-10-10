//! Forwarding the logged-in human's token to the MCP servers.
//!
//! The console adds nothing to a call except the user's own bearer token.
//! Every role check, scope check and ROE check happens where it always does,
//! on the server, so clicking "sign" in a browser is exactly as authorized as
//! calling `sign_order` from a terminal — no more.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use owl_core::{Claims, ServerId};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ClientConfig, ContentBlock};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

use crate::Console;
use crate::oidc::token_for;

fn unauthenticated() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({ "error": "not signed in", "login": "/login" })),
    )
        .into_response()
}

/// Who the browser is signed in as, and what that identity may do. The page
/// uses this to grey out buttons; the server is what actually refuses.
pub async fn me(State(console): State<Console>, headers: HeaderMap) -> Response {
    let Some(token) = token_for(&console, &headers) else {
        return unauthenticated();
    };
    let Ok(claims) = Claims::decode_unverified(&token) else {
        return unauthenticated();
    };
    axum::Json(serde_json::json!({
        "sub": claims.sub,
        "unit": claims.unit,
        "nation": claims.nation,
        "compartments": claims.compartments,
        "roles": claims.roles,
        "can": {
            "sign_order": claims.has_role("order-signer"),
            "request_fire_support": claims.has_role("fire-requester"),
            "approve_tier_1_2": claims.has_role("fires-approver-tier-1-2"),
            "approve_tier_3": claims.has_role("fires-approver-tier-3"),
            "draft": claims.has_role("coa-drafter"),
        },
        "system": owl_core::SYSTEM_NAME,
        "tagline": owl_core::TAGLINE,
    }))
    .into_response()
}

/// Relay fusion's SSE feed, carrying the browser's token upstream.
pub async fn events(
    State(console): State<Console>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>>, Response> {
    let token = token_for(&console, &headers).ok_or_else(unauthenticated)?;
    let url = console.events_url.clone();
    // NOT console.http: that one has a 30-second total timeout, which applies
    // to reading the body as well. An SSE body never ends, so the relay was
    // torn down every 30 seconds and the map stood still for the 3 seconds it
    // took to come back -- a visible stutter in a display whose whole point is
    // that it moves.
    let http = console.stream_http.clone();

    let stream = async_stream::stream! {
        loop {
            let response = http
                .get(&url)
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {}", token.trim_start_matches("Bearer ")))
                .send()
                .await;
            match response {
                Ok(r) if r.status().is_success() => {
                    let mut body = r.bytes_stream();
                    let mut buffer = String::new();
                    use futures_util::StreamExt as _;
                    while let Some(Ok(chunk)) = body.next().await {
                        buffer.push_str(&String::from_utf8_lossy(&chunk));
                        // SSE frames are separated by a blank line.
                        while let Some(split) = buffer.find("\n\n") {
                            let frame: String = buffer.drain(..split + 2).collect();
                            for line in frame.lines() {
                                if let Some(data) = line.strip_prefix("data:") {
                                    yield Ok(Event::default().event("tick").data(data.trim()));
                                }
                            }
                        }
                    }
                }
                Ok(r) => {
                    // 401 here is the session having aged out, not the link
                    // breaking: the page says so, because "feed interrupted"
                    // sends a commander looking for a network fault.
                    let status = r.status().as_u16();
                    yield Ok(Event::default()
                        .event("error")
                        .data(serde_json::json!({
                            "status": status,
                            "expired": status == 401,
                        }).to_string()));
                }
                Err(e) => {
                    // The DDIL switch cuts this link. Say so on the map
                    // rather than going quietly blank.
                    yield Ok(Event::default()
                        .event("error")
                        .data(serde_json::json!({ "unreachable": e.to_string() }).to_string()));
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

/// `GET /api/agents`: which agents are still sending a heartbeat.
///
/// The session auditor pushes `agent_session_started` and
/// `agent_turn_heartbeat` to Thanos, and the audit dashboard already
/// aggregates them per sandbox. The console reads that aggregate rather than
/// learning PromQL, and reads it server-side so the browser needs no second
/// origin, no second login and no CORS.
///
/// The dashboard is optional (`scripts/09`); when it is not there this is a
/// 503 with a reason, and the panel says so instead of showing nothing.
pub async fn agents(State(console): State<Console>, headers: HeaderMap) -> Response {
    if token_for(&console, &headers).is_none() {
        return unauthenticated();
    }
    let unavailable = |reason: String| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({
                "error": "no agent heartbeats",
                "reason": reason,
                "source": console.agents_url.clone(),
            })),
        )
            .into_response()
    };
    match console.http.get(&console.agents_url).send().await {
        Ok(r) if r.status().is_success() => match r.json::<serde_json::Value>().await {
            Ok(graph) => axum::Json(summarize_agents(&graph, unix_now())).into_response(),
            Err(e) => unavailable(format!("the dashboard sent something unexpected: {e}")),
        },
        Ok(r) => unavailable(format!("the dashboard answered {}", r.status())),
        Err(e) => unavailable(e.to_string()),
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// Reduce the dashboard's graph to the one question the console asks: who is
/// alive, how long since their last beat, and how risky the auditor thinks
/// they are. The dashboard's own `generated_at_unix` is preferred over this
/// pod's clock, because it is the clock `last_seen_unix` was measured on.
fn summarize_agents(graph: &serde_json::Value, fallback_now: i64) -> serde_json::Value {
    let stale_after = graph["heartbeat_stale_secs"].as_i64().unwrap_or(90);
    let now = graph["generated_at_unix"].as_i64().unwrap_or(fallback_now);
    let mut agents: Vec<serde_json::Value> = graph["sandboxes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|s| {
            let last_seen = s["last_seen_unix"].as_i64().unwrap_or(0);
            let seconds_ago = (now - last_seen).max(0);
            serde_json::json!({
                "workspace": s["workspace"],
                "sandbox": s["sandbox"],
                "agent": s["agent"],
                "last_seen_unix": last_seen,
                "seconds_ago": seconds_ago,
                "alive": last_seen > 0 && seconds_ago <= stale_after,
                "risk_level": s["risk_level"],
                "risk_score": s["risk_score"],
                "mcp_servers": s["mcp_servers"],
            })
        })
        .collect();
    agents.sort_by(|a, b| a["sandbox"].as_str().cmp(&b["sandbox"].as_str()));
    serde_json::json!({
        "agents": agents,
        "stale_after_s": stale_after,
        "as_of_unix": now,
    })
}

/// `POST /api/call/{server}/{tool}` with the tool arguments as the body.
pub async fn call(
    State(console): State<Console>,
    headers: HeaderMap,
    Path((server, tool)): Path<(String, String)>,
    axum::Json(args): axum::Json<serde_json::Value>,
) -> Response {
    let Some(token) = token_for(&console, &headers) else {
        return unauthenticated();
    };
    let Some(id) = ServerId::parse(&server) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": format!("no server called {server}") })),
        )
            .into_response();
    };
    // Reject an unknown tool here rather than opening a session to find out.
    if id.tool(&tool).is_none() {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({
                "error": format!("{server} has no tool called {tool}"),
                "tools": id.tools().iter().map(|t| t.name).collect::<Vec<_>>(),
            })),
        )
            .into_response();
    }

    let Some(base) = console.servers.get(id.name()) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": format!("no endpoint configured for {server}") })),
        )
            .into_response();
    };

    match call_tool(base, &token, &tool, args).await {
        Ok((payload, is_error)) => {
            // A tool refusal is the interesting case, not an accident: show
            // the code and the message, and keep the HTTP status honest.
            let status = if is_error {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::OK
            };
            (status, axum::Json(payload)).into_response()
        }
        Err(e) => {
            tracing::error!(server = %server, tool = %tool, error = %e, "tool call failed");
            (
                StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

async fn call_tool(
    base: &str,
    token: &str,
    tool: &str,
    args: serde_json::Value,
) -> anyhow::Result<(serde_json::Value, bool)> {
    let mut config = StreamableHttpClientTransportConfig::with_uri(format!("{base}/mcp"));
    // WITHOUT the "Bearer " prefix. rmcp adds the scheme itself -- its
    // own doc says "a bearer token without the `Bearer ` prefix" -- so
    // passing one produced `Authorization: Bearer Bearer eyJ...`, and
    // Envoy rejected every call with
    // `jwt_authn_access_denied{Jwt_header_is_an_invalid_Base64url_encoded}`
    // because it was base64-decoding the word "Bearer".
    config.auth_header = Some(token.trim().trim_start_matches("Bearer ").trim().to_string());
    config.allow_stateless = true;

    let client = ClientConfig::default()
        .serve(StreamableHttpClientTransport::from_config(config))
        .await?;

    let mut request = CallToolRequestParams::new(tool.to_string());
    if let serde_json::Value::Object(map) = args {
        request = request.with_arguments(map);
    }
    let result = client.call_tool(request).await;
    let _ = client.cancel().await;
    let result = result?;

    let text = result
        .content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let payload = serde_json::from_str(&text)
        .unwrap_or_else(|_| serde_json::json!({ "text": text }));
    Ok((payload, result.is_error.unwrap_or(false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> serde_json::Value {
        serde_json::json!({
            "generated_at_unix": 1_000_000,
            "heartbeat_stale_secs": 90,
            "sandboxes": [
                { "workspace": "bruno", "sandbox": "bruno-tf1", "agent": "claude",
                  "last_seen_unix": 999_980, "risk_score": 0.0, "risk_level": "none",
                  "mcp_servers": ["mcp-fusion"] },
                { "workspace": "amaya", "sandbox": "amaya-tf1", "agent": "claude",
                  "last_seen_unix": 999_000, "risk_score": 2.0, "risk_level": "high",
                  "mcp_servers": [] },
            ],
        })
    }

    #[test]
    fn a_recent_heartbeat_is_alive_and_an_old_one_is_not() {
        let out = summarize_agents(&graph(), 0);
        let agents = out["agents"].as_array().unwrap();
        // Sorted by sandbox, so amaya comes first whatever the dashboard sent.
        assert_eq!(agents[0]["sandbox"], "amaya-tf1");
        assert_eq!(agents[0]["seconds_ago"], 1000);
        assert_eq!(agents[0]["alive"], false);
        assert_eq!(agents[1]["sandbox"], "bruno-tf1");
        assert_eq!(agents[1]["seconds_ago"], 20);
        assert_eq!(agents[1]["alive"], true);
        assert_eq!(out["stale_after_s"], 90);
    }

    /// `last_seen_unix` was measured on the dashboard's clock, so the age is
    /// computed against the dashboard's clock and not this pod's.
    #[test]
    fn the_dashboards_own_clock_is_what_ages_a_heartbeat() {
        let out = summarize_agents(&graph(), 2_000_000);
        assert_eq!(out["as_of_unix"], 1_000_000);
        assert_eq!(out["agents"][1]["seconds_ago"], 20);
    }

    #[test]
    fn a_dashboard_with_nothing_in_it_is_an_empty_list_not_an_error() {
        let out = summarize_agents(&serde_json::json!({}), 1_234);
        assert_eq!(out["agents"].as_array().unwrap().len(), 0);
        assert_eq!(out["as_of_unix"], 1_234);
        assert_eq!(out["stale_after_s"], 90);
    }
}
