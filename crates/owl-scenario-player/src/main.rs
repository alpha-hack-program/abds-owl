//! The scenario player.
//!
//! Owns the scenario clock and releases the seed against it. Replaces the
//! news-generator sidecar upstream ran: a demo has to tell the same story
//! every time, so events are replayed from a file rather than generated.
//!
//! Its HTTP API is cluster-internal and admin-token gated. It is not an MCP
//! server: nothing an agent can reach should be able to move time.

use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use owl_core::ingest::{Ingest, advance, clear_on_demand};
use owl_core::seed::SWITCHES;
use owl_core::{Claims, ClockState, ScenarioTime, Store, init_tracing, seed, store_from_env};
use serde::Deserialize;

mod feed;

/// How often the release loop wakes. Fast enough that a 4x clock never skips
/// a scripted beat, cheap enough to leave running all day.
const TICK: Duration = Duration::from_millis(500);

#[derive(Clone)]
struct Player {
    store: Store,
    admin_token: Option<String>,
    ingest: Ingest,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("scenario-player");
    let store = store_from_env().await?;

    // Start paused at H-hour so an operator decides when the scene begins.
    if store.clock().await.is_err() || std::env::var("OWL_RESET_ON_START").is_ok() {
        store.reset().await?;
    }
    let start = env_time("OWL_CLOCK_START").unwrap_or(seed().scenario.scenario_clock.start);
    let speed = std::env::var("OWL_SPEED_FACTOR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(seed().scenario.scenario_clock.default_speed_factor);
    store
        .set_clock(ClockState {
            start,
            speed_factor: speed,
            paused: true,
            offset_s: 0.0,
        })
        .await?;
    // `seed` unless told otherwise: the scene has always released from the
    // baked seed, and a deployment that could not reach a broker must not
    // come up with an empty picture and no explanation.
    let ingest = Ingest::parse(&std::env::var("OWL_INGEST").unwrap_or_default())?;
    advance(seed(), &store, ingest).await?;
    tracing::info!(%start, speed, ?ingest, "clock set, paused; POST /clock {{\"action\":\"start\"}} to run");

    let admin_token = std::env::var("OWL_ADMIN_TOKEN").ok().filter(|t| !t.is_empty());
    if admin_token.is_none() {
        tracing::warn!(
            "OWL_ADMIN_TOKEN is unset: the player API is unauthenticated. \
             Acceptable on a laptop, never in a cluster."
        );
    }
    let player = Player {
        store: store.clone(),
        admin_token,
        ingest,
    };

    if ingest == Ingest::Mqtt {
        let config = feed::FeedConfig::resolve(|k| std::env::var(k).ok());
        tracing::info!(host = %config.host, port = config.port, "sensor reports arrive over MQTT");
        tokio::spawn(feed::subscribe(store.clone(), config));
    }
    tokio::spawn(release_loop(store, ingest));

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(|| async { "ok" }))
        .route("/state", get(state))
        .route("/clock", post(clock))
        .route("/switches", get(list_switches))
        .route("/switches/{name}", post(switch))
        .route("/reset", post(reset))
        .route("/audit", get(audit))
        .with_state(player);

    let addr = std::env::var("BIND_ADDRESS").unwrap_or_else(|_| "0.0.0.0:8090".to_string());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "scenario player listening");
    axum::serve(listener, app).await?;
    Ok(())
}

fn env_time(key: &str) -> Option<ScenarioTime> {
    std::env::var(key).ok().and_then(|v| ScenarioTime::parse(&v).ok())
}

/// Release whatever the clock has reached, forever.
async fn release_loop(store: Store, ingest: Ingest) {
    let mut ticker = tokio::time::interval(TICK);
    loop {
        ticker.tick().await;
        match advance(seed(), &store, ingest).await {
            Ok(report) => {
                if !report.events.is_empty() || !report.tracks.is_empty() {
                    tracing::info!(
                        now = %report.now,
                        events = ?report.events,
                        tracks = ?report.tracks,
                        "released"
                    );
                }
                if !report.withdrawn.is_empty() {
                    tracing::info!(now = %report.now, withdrawn = ?report.withdrawn, "clock moved back");
                }
            }
            // A transient database blip must not kill the clock.
            Err(e) => tracing::error!(error = %e, "release failed"),
        }
    }
}

/// Admin token check. Constant-time comparison is overkill for a demo token,
/// but the token is still never logged.
fn authorized(player: &Player, headers: &HeaderMap) -> bool {
    let Some(expected) = &player.admin_token else {
        return true;
    };
    headers
        .get("x-owl-admin-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|got| got == expected)
}

fn unauthorized() -> axum::response::Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({ "error": "x-owl-admin-token is missing or wrong" })),
    )
        .into_response()
}

/// The realm role that may read the audit trail.
///
/// Build spec section 6.6: the trail is exposed read-only to
/// `openshell-admin` for the after-action review. Deliberately a *role*
/// rather than the player's shared admin token: reading who was denied
/// what is a different authority from moving the scenario clock, and the
/// reviewer should not need the operator's token to do it.
const AUDIT_ROLE: &str = "openshell-admin";

/// Decode the caller's bearer token and require a realm role.
///
/// Signature verification is Envoy's job in a deployment, exactly as it
/// is for the six MCP servers; this decodes the same payload. The player
/// has no sidecar today, which is why it is not exposed through a Route
/// -- it is reachable from inside the cluster only.
fn require_role(
    headers: &HeaderMap,
    role: &str,
) -> Result<Claims, Box<axum::response::Response>> {
    // Boxed: an axum Response is large, and an Err that big makes every
    // caller's Result awkward.
    let refuse = |message: &str| {
        Box::new(
            (
                StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({ "error": message })),
            )
                .into_response(),
        )
    };
    let raw = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| refuse("an Authorization bearer token is required"))?;
    let claims = Claims::decode_unverified(raw)
        .map_err(|e| refuse(&format!("bearer token is not usable: {}", e.message)))?;
    if !claims.has_role(role) {
        return Err(refuse(&format!("this identity does not hold {role}")));
    }
    Ok(claims)
}

fn oops(e: anyhow::Error) -> axum::response::Response {
    tracing::error!(error = %e, "player request failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(serde_json::json!({ "error": e.to_string() })),
    )
        .into_response()
}

async fn state(State(p): State<Player>) -> axum::response::Response {
    let result = async {
        let clock = p.store.clock().await?;
        let now = p.store.now().await?;
        let switches = p.store.switches().await?;
        Ok::<_, anyhow::Error>(serde_json::json!({
            "scenario": seed().scenario.id,
            "title": seed().scenario.title,
            "now": now,
            "clock": clock,
            // For a sensor feed: this changes when the scene was reset, which
            // the clock alone cannot tell it. See docs/MQTT.md.
            "run_id": p.store.run_id().await?,
            "ingest": p.ingest,
            "switches": switches,
            "available_switches": SWITCHES,
        }))
    }
    .await;
    match result {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => oops(e),
    }
}

#[derive(Debug, Deserialize)]
struct ClockRequest {
    /// `start` | `pause` | `resume` | `set_time` | `speed`
    action: String,
    #[serde(default)]
    time: Option<String>,
    #[serde(default)]
    speed_factor: Option<f64>,
}

async fn clock(
    State(p): State<Player>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<ClockRequest>,
) -> axum::response::Response {
    if !authorized(&p, &headers) {
        return unauthorized();
    }
    let result = async {
        let mut clock = p.store.clock().await?;
        // Fold the time already run into `start`, so changing speed or
        // pausing never rewinds the scene.
        let now = p.store.now().await?;
        clock.start = now;
        clock.offset_s = 0.0;

        match req.action.as_str() {
            "start" | "resume" => clock.paused = false,
            "pause" => clock.paused = true,
            "set_time" => {
                let raw = req
                    .time
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("set_time needs `time`, e.g. \"05:33Z\""))?;
                clock.start = ScenarioTime::parse(raw).map_err(|e| anyhow::anyhow!(e))?;
            }
            "speed" => {
                let f = req
                    .speed_factor
                    .ok_or_else(|| anyhow::anyhow!("speed needs `speed_factor`"))?;
                if !(f > 0.0 && f <= 600.0) {
                    anyhow::bail!("speed_factor must be between 0 and 600");
                }
                clock.speed_factor = f;
            }
            other => anyhow::bail!(
                "unknown action {other}; expected start, pause, resume, set_time or speed"
            ),
        }
        p.store.set_clock(clock).await?;
        // Apply the move immediately rather than waiting for the next tick,
        // so a set_time followed by a tool call sees the right picture.
        let report = advance(seed(), &p.store, p.ingest).await?;
        Ok::<_, anyhow::Error>(serde_json::json!({
            "clock": clock,
            "now": p.store.now().await?,
            "released": report,
        }))
    }
    .await;
    match result {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct SwitchRequest {
    /// `on` | `off`
    state: String,
}

async fn list_switches(State(p): State<Player>) -> axum::response::Response {
    match p.store.switches().await {
        Ok(on) => axum::Json(serde_json::json!({
            "available": SWITCHES,
            "on": on,
        }))
        .into_response(),
        Err(e) => oops(e),
    }
}

async fn switch(
    State(p): State<Player>,
    headers: HeaderMap,
    Path(name): Path<String>,
    axum::Json(req): axum::Json<SwitchRequest>,
) -> axum::response::Response {
    if !authorized(&p, &headers) {
        return unauthorized();
    }
    if !SWITCHES.contains(&name.as_str()) {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({
                "error": format!("unknown switch {name}"),
                "available": SWITCHES,
            })),
        )
            .into_response();
    }
    let on = match req.state.as_str() {
        "on" => true,
        "off" => false,
        other => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({ "error": format!("state must be on or off, not {other}") })),
            )
                .into_response();
        }
    };

    let result = async {
        p.store.set_switch(&name, on).await?;
        // `injection` rewrites E4's text and `flank` adds E9 and T-104, so
        // the release has to run again right away.
        let report = advance(seed(), &p.store, p.ingest).await?;
        Ok::<_, anyhow::Error>(serde_json::json!({
            "switch": name,
            "on": on,
            "released": report,
        }))
    }
    .await;
    match result {
        Ok(v) => {
            tracing::info!(switch = %name, on, "switch toggled");
            axum::Json(v).into_response()
        }
        Err(e) => oops(e),
    }
}

/// The after-action review: who called what, and what was refused.
///
/// Read-only, and the only endpoint here gated by a Keycloak role rather
/// than the operator's shared token. Exists so the review can be done
/// from a sandbox like everything else, instead of by reaching into
/// Postgres from outside the cluster.
async fn audit(
    State(p): State<Player>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<AuditQuery>,
) -> axum::response::Response {
    let claims = match require_role(&headers, AUDIT_ROLE) {
        Ok(claims) => claims,
        Err(response) => return *response,
    };

    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    let result = async {
        let mut rows = p.store.list_audit(limit).await?;
        if let Some(outcome) = q.outcome.as_deref() {
            let wanted = outcome.to_ascii_uppercase();
            rows.retain(|r| r.outcome.as_str() == wanted);
        }
        if let Some(sub) = q.sub.as_deref() {
            rows.retain(|r| r.sub == sub);
        }
        if let Some(tool) = q.tool.as_deref() {
            rows.retain(|r| r.tool.contains(tool));
        }
        Ok::<_, anyhow::Error>(serde_json::json!({
            "count": rows.len(),
            "reviewer": claims.sub,
            "scenario_now": p.store.now().await?,
            "rows": rows,
        }))
    }
    .await;

    match result {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => oops(e),
    }
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    /// Newest first. Capped at 1000.
    #[serde(default)]
    limit: Option<i64>,
    /// `ALLOWED`, `DENIED` or `ERROR`. The interesting one is DENIED.
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    sub: Option<String>,
    /// Substring match on the qualified tool name.
    #[serde(default)]
    tool: Option<String>,
}

async fn reset(State(p): State<Player>, headers: HeaderMap) -> axum::response::Response {
    if !authorized(&p, &headers) {
        return unauthorized();
    }
    let result = async {
        p.store.reset().await?;
        // The inbox survives reset for the authored script; an on-demand
        // sighting is not part of that script and must not come back on the
        // next replay just because it does. See ingest::clear_on_demand.
        clear_on_demand(seed(), &p.store).await?;
        p.store
            .set_clock(ClockState {
                start: seed().scenario.scenario_clock.start,
                speed_factor: seed().scenario.scenario_clock.default_speed_factor,
                paused: true,
                offset_s: 0.0,
            })
            .await?;
        advance(seed(), &p.store, p.ingest).await?;
        p.store.now().await
    }
    .await;
    match result {
        Ok(now) => {
            tracing::info!(%now, "scene reset, clock paused at H-hour");
            axum::Json(serde_json::json!({ "reset": true, "now": now })).into_response()
        }
        Err(e) => oops(e),
    }
}
