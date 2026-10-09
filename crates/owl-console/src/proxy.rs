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
    let http = console.http.clone();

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
                    yield Ok(Event::default()
                        .event("error")
                        .data(format!("{{\"status\":{}}}", r.status().as_u16())));
                }
                Err(e) => {
                    // The DDIL switch cuts this link. Say so on the map
                    // rather than going quietly blank.
                    yield Ok(Event::default()
                        .event("error")
                        .data(serde_json::json!({ "unreachable": e.to_string() }).to_string()));
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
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
