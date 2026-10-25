//! The sighting console.
//!
//! One page: pick a pre-authored on-demand vehicle, click where it was
//! sighted, confirm, send. The sensor, classification and track composition
//! are authored in the seed and never operator-editable -- the only thing an
//! operator chooses live is *where* a known vehicle is sighted.
//!
//! A trusted in-cluster relay, the same architectural pattern `owl-console`
//! already uses for MCP calls: the browser only ever speaks plain HTTP to
//! this service, and this service holds the one real MQTT connection to
//! `owl-mosquitto`'s ClusterIP Service -- same as `owl-sensor-gen` does
//! today. The broker gets no Route and no new exposure; this console does,
//! because a presenter has to be able to open it. See `docs/MQTT.md`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use owl_core::ingest::{SensorMessage, topic_for};
use owl_core::{Pos, ScenarioTime, seed};
use rumqttc::{AsyncClient, MqttOptions, QoS};
use serde::{Deserialize, Serialize};

pub const INDEX_HTML: &str = include_str!("../static/index.html");

/// How long mosquitto keeps a session alive without traffic. See
/// `owl-sensor-gen`'s copy of this constant for why the retry ceiling is
/// derived from it rather than fixed.
const KEEP_ALIVE: Duration = Duration::from_secs(30);

/// How many sent sightings `/api/sightings` remembers. A log for one demo
/// session, not a database: it resets with the pod, same as everything else
/// this trusted relay holds in memory rather than Postgres.
const SIGHTING_LOG_LIMIT: usize = 200;

#[derive(Clone)]
struct AppState {
    mqtt: AsyncClient,
    http: reqwest::Client,
    player_url: String,
    sightings: Arc<Mutex<Vec<Sighting>>>,
}

/// One sighting this console has actually sent, for `/api/sightings` --
/// "what have I sent so far", not "what is in the picture now" (which would
/// mean reading the fused picture back through an authenticated MCP call,
/// the thing this console deliberately does not do).
#[derive(Debug, Clone, Serialize)]
struct Sighting {
    seq: u64,
    event_id: String,
    track_id: String,
    vehicle_id: String,
    label: String,
    pos: [f64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    heading_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed_kmh: Option<f64>,
    t: ScenarioTime,
}

#[derive(Debug, Clone, PartialEq)]
struct Config {
    player_url: String,
    broker_host: String,
    broker_port: u16,
    client_id: String,
}

impl Config {
    /// Resolved through an injected lookup rather than `std::env` directly,
    /// so tests never touch process environment.
    fn resolve(get: impl Fn(&str) -> Option<String>) -> Self {
        let non_empty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        Config {
            player_url: non_empty("OWL_PLAYER_URL")
                .unwrap_or_else(|| "http://owl-scenario-player:8090".to_string()),
            broker_host: non_empty("OWL_MQTT_HOST").unwrap_or_else(|| "owl-mosquitto".to_string()),
            broker_port: non_empty("OWL_MQTT_PORT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1883),
            client_id: non_empty("OWL_MQTT_CLIENT_ID")
                .unwrap_or_else(|| "owl-sighting-console".to_string()),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    owl_core::init_tracing("sighting-console");
    let config = Config::resolve(|k| std::env::var(k).ok());

    let mut options = MqttOptions::new(&config.client_id, &config.broker_host, config.broker_port);
    options.set_keep_alive(KEEP_ALIVE);
    // Clean session: a sighting is sent once, synchronously, from a human
    // clicking a button -- there is nothing worth a broker-side queue.
    options.set_clean_session(true);
    let (client, mut eventloop) = AsyncClient::new(options, 32);

    // rumqttc only does its work while the event loop is polled; see
    // owl-sensor-gen's copy of this loop for why the backoff ceiling sits
    // above keep-alive.
    tokio::spawn(async move {
        let mut backoff = Duration::from_secs(1);
        loop {
            match eventloop.poll().await {
                Ok(_) => backoff = Duration::from_secs(1),
                Err(e) => {
                    tracing::warn!(error = %e, retry_in = ?backoff, "mqtt event loop");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(KEEP_ALIVE + Duration::from_secs(5));
                }
            }
        }
    });

    let state = AppState {
        mqtt: client,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()?,
        player_url: config.player_url,
        sightings: Arc::new(Mutex::new(Vec::new())),
    };

    tokio::spawn(watch_for_reset(state.clone()));

    let app = Router::new()
        .route("/", get(index))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/vehicles", get(vehicles))
        .route("/api/map", get(map_info))
        .route("/api/send", post(send))
        .route("/api/sightings", get(sightings))
        .with_state(state);

    let addr = std::env::var("BIND_ADDRESS").unwrap_or_else(|_| "0.0.0.0:8071".to_string());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "sighting console listening");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

/// What the picker offers: never an id the operator can invent. The seed is
/// the only source of vehicles, exactly as `docs/MQTT.md` requires.
#[derive(Debug, Serialize)]
struct VehicleInfo {
    id: String,
    label: String,
    default_pos: [f64; 2],
}

async fn vehicles() -> Json<Vec<VehicleInfo>> {
    Json(
        seed()
            .on_demand_events
            .vehicles
            .iter()
            .map(|v| VehicleInfo {
                id: v.event.id.clone(),
                label: v.label.clone(),
                default_pos: v.event.pos.map(<[f64; 2]>::from).unwrap_or_default(),
            })
            .collect(),
    )
}

/// Enough of the map for the picker to draw the same landmarks the ops
/// console does, so a click here reads the same way it would there.
#[derive(Debug, Serialize)]
struct MapInfo {
    size_km: [f64; 2],
    area_a: Vec<[f64; 2]>,
    river: Vec<[f64; 2]>,
    nais: Vec<NaiInfo>,
}

/// A named area of interest, just enough to draw the same dashed circle
/// `owl-console` does -- so an operator can see, e.g., NAI-4's ford before
/// clicking inside it.
#[derive(Debug, Serialize)]
struct NaiInfo {
    id: String,
    pos: [f64; 2],
    radius_km: f64,
}

async fn map_info() -> Json<MapInfo> {
    let s = seed();
    Json(MapInfo {
        size_km: s.scenario.map.size_km,
        area_a: s.mission.area_a.polygon.iter().map(|&p| p.into()).collect(),
        river: s.terrain.river.line.iter().map(|&p| p.into()).collect(),
        nais: s
            .operation_graphics
            .named_areas_of_interest
            .iter()
            .map(|n| NaiInfo {
                id: n.id.clone(),
                pos: n.pos.into(),
                radius_km: n.radius_km,
            })
            .collect(),
    })
}

/// Everything this console has sent so far -- what makes the picker's map
/// show more than just the vehicle an operator has not yet clicked.
async fn sightings(State(state): State<AppState>) -> Json<Vec<Sighting>> {
    Json(state.sightings.lock().expect("sightings lock").clone())
}

#[derive(Debug, Deserialize)]
struct SendRequest {
    vehicle_id: String,
    pos: [f64; 2],
    /// Left unset, the vehicle is reported stationary -- exactly the
    /// previous behaviour. Given both, it dead-reckons forward from this
    /// position like any other track.
    #[serde(default)]
    heading_deg: Option<f64>,
    #[serde(default)]
    speed_kmh: Option<f64>,
}

/// What this console reads from the player: `/state`, same as
/// `owl-sensor-gen`. It never writes the clock.
#[derive(Debug, Deserialize)]
struct PlayerState {
    now: ScenarioTime,
    #[serde(default = "one")]
    run_id: u64,
}

fn one() -> u64 {
    1
}

async fn fetch_player_state(http: &reqwest::Client, player_url: &str) -> anyhow::Result<PlayerState> {
    Ok(http
        .get(format!("{}/state", player_url.trim_end_matches('/')))
        .send()
        .await?
        .error_for_status()?
        .json::<PlayerState>()
        .await?)
}

async fn player_now(http: &reqwest::Client, player_url: &str) -> anyhow::Result<ScenarioTime> {
    Ok(fetch_player_state(http, player_url).await?.now)
}

/// A sighting an operator sent is this session's improvisation, not part of
/// the authored script -- `clear_on_demand` purges it server-side on reset,
/// and this purges the console's own log the same way, noticing a reset
/// exactly how `owl-sensor-gen` notices one to rewind its publish cursor:
/// `run_id` is the only signal, since the clock itself reads 05:12Z paused
/// both before the scene starts and after it resets.
async fn watch_for_reset(state: AppState) {
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    let mut seen: Option<u64> = None;
    loop {
        ticker.tick().await;
        let Ok(ps) = fetch_player_state(&state.http, &state.player_url).await else {
            continue;
        };
        if seen.is_some_and(|run_id| run_id != ps.run_id) {
            tracing::info!(run_id = ps.run_id, "scene was reset; clearing the sightings log");
            state.sightings.lock().expect("sightings lock").clear();
        }
        seen = Some(ps.run_id);
    }
}

/// Publish the chosen vehicle's authored report at the operator's position,
/// stamped to the scenario clock's current time.
///
/// `vehicle_id` is looked up in the seed and refused if unknown: an operator
/// chooses *where*, never *what*. Every other field of the published event
/// comes from `vehicle.event`, untouched.
fn err_json(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "ok": false, "message": message.into() }))).into_response()
}

async fn send(State(state): State<AppState>, Json(req): Json<SendRequest>) -> Response {
    let seed = seed();
    let Some(vehicle) = seed.on_demand_vehicle(&req.vehicle_id) else {
        return err_json(
            StatusCode::BAD_REQUEST,
            format!("no on-demand vehicle {}", req.vehicle_id),
        );
    };

    let size = seed.scenario.map.size_km;
    let pos = Pos::new(req.pos[0].clamp(0.0, size[0]), req.pos[1].clamp(0.0, size[1]));
    let heading_deg = req.heading_deg.map(|h| h.rem_euclid(360.0));
    let speed_kmh = req.speed_kmh.map(|s| s.max(0.0));

    let now = match player_now(&state.http, &state.player_url).await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(error = %e, "could not read the scenario clock");
            return err_json(StatusCode::BAD_GATEWAY, "scenario player unreachable");
        }
    };

    let mut event = vehicle.event.clone();
    event.t = now;
    event.pos = Some(pos);
    if let Some(h) = heading_deg {
        event.heading_deg = Some(h);
    }
    if let Some(s) = speed_kmh {
        event.speed_kmh = Some(s);
    }
    let message = SensorMessage {
        topic: topic_for(&event),
        t: now,
        requires_switch: None,
        event,
    };

    let payload = match serde_json::to_vec(&message) {
        Ok(p) => p,
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    if let Err(e) = state
        .mqtt
        .publish(&message.topic, QoS::AtLeastOnce, false, payload)
        .await
    {
        tracing::warn!(error = %e, id = message.id(), "publish failed");
        return err_json(StatusCode::BAD_GATEWAY, "could not reach the broker");
    }

    tracing::info!(id = message.id(), %now, pos = ?req.pos, "sighting sent");
    let sighting = {
        let mut log = state.sightings.lock().expect("sightings lock");
        record_sighting(
            &mut log,
            Sighting {
                seq: 0, // overwritten by record_sighting
                event_id: message.id().to_string(),
                track_id: vehicle.track.id.clone(),
                vehicle_id: req.vehicle_id,
                label: vehicle.label.clone(),
                pos: req.pos,
                heading_deg,
                speed_kmh,
                t: now,
            },
        )
    };

    Json(serde_json::json!({ "ok": true, "sighting": sighting })).into_response()
}

/// Append a sighting to the log with the next sequence number, bounded to
/// [`SIGHTING_LOG_LIMIT`] -- oldest first, so a demo that runs all day does
/// not grow this without limit, and the newest entries are the ones worth
/// keeping.
fn record_sighting(log: &mut Vec<Sighting>, mut sighting: Sighting) -> Sighting {
    sighting.seq = log.last().map(|s| s.seq + 1).unwrap_or(1);
    log.push(sighting.clone());
    if log.len() > SIGHTING_LOG_LIMIT {
        let excess = log.len() - SIGHTING_LOG_LIMIT;
        log.drain(0..excess);
    }
    sighting
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `watch_for_reset` has to work against a player old enough to predate
    /// `run_id`, the same backward-compatibility `owl-sensor-gen` needs.
    #[test]
    fn the_player_state_parses_and_an_old_player_without_a_run_id_still_works() {
        let s: PlayerState = serde_json::from_str(r#"{"now":"05:33Z","run_id":4}"#).unwrap();
        assert_eq!(s.run_id, 4);
        let old: PlayerState = serde_json::from_str(r#"{"now":"05:12Z"}"#).unwrap();
        assert_eq!(old.run_id, 1);
    }

    fn from(pairs: &[(&str, &str)]) -> Config {
        let owned: Vec<(String, String)> =
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::resolve(move |k| owned.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()))
    }

    #[test]
    fn the_defaults_name_the_in_cluster_services() {
        let c = from(&[]);
        assert_eq!(c.player_url, "http://owl-scenario-player:8090");
        assert_eq!(c.broker_host, "owl-mosquitto");
        assert_eq!(c.broker_port, 1883);
        assert_eq!(c.client_id, "owl-sighting-console");
    }

    #[test]
    fn every_setting_is_overridable_and_a_blank_one_is_not_a_setting() {
        let c = from(&[
            ("OWL_PLAYER_URL", "http://localhost:8090"),
            ("OWL_MQTT_HOST", "broker.example"),
            ("OWL_MQTT_PORT", "8883"),
            ("OWL_MQTT_CLIENT_ID", "  "),
        ]);
        assert_eq!(c.player_url, "http://localhost:8090");
        assert_eq!(c.broker_host, "broker.example");
        assert_eq!(c.broker_port, 8883);
        assert_eq!(c.client_id, "owl-sighting-console");
    }

    #[test]
    fn an_unparseable_port_falls_back_rather_than_failing_to_start() {
        assert_eq!(from(&[("OWL_MQTT_PORT", "notaport")]).broker_port, 1883);
    }

    /// The seed, not the request, decides what a vehicle is: an id the seed
    /// does not carry must be refused rather than silently accepted.
    #[test]
    fn every_on_demand_vehicle_in_the_seed_round_trips_through_the_lookup() {
        for v in &seed().on_demand_events.vehicles {
            assert!(seed().on_demand_vehicle(&v.event.id).is_some());
        }
        assert!(seed().on_demand_vehicle("NOT-A-REAL-ID").is_none());
    }

    /// The page offers only the seed's vehicles, each with the position it
    /// is plotted at before an operator overrides it.
    #[test]
    fn the_page_lists_vehicles_and_sends_a_position() {
        assert!(INDEX_HTML.contains("/api/vehicles"));
        assert!(INDEX_HTML.contains("/api/send"));
        assert!(INDEX_HTML.contains("/api/map"));
    }

    /// A live demo button that fires on the first click is one misclick from
    /// publishing a sighting nobody meant to send.
    #[test]
    fn sending_requires_a_confirmation_step() {
        assert!(
            INDEX_HTML.to_lowercase().contains("confirm"),
            "the picker must confirm before it calls /api/send"
        );
    }

    /// Bearing and speed are optional, alongside position -- the page must
    /// offer both and send whatever the operator left unset as absent
    /// (`null`), not a default 0 that would quietly make every sighting move.
    #[test]
    fn the_page_offers_bearing_and_speed() {
        assert!(INDEX_HTML.contains("heading_deg"));
        assert!(INDEX_HTML.contains("speed_kmh"));
    }

    /// The page must actually ask for, and draw, everything already sent --
    /// not just the vehicle an operator has not yet clicked.
    #[test]
    fn the_page_shows_every_sighting_already_sent() {
        assert!(INDEX_HTML.contains("/api/sightings"));
    }

    fn sighting(label: &str) -> Sighting {
        Sighting {
            seq: 0,
            event_id: "OD-1".into(),
            track_id: "T-OD1".into(),
            vehicle_id: "OD-1".into(),
            label: label.into(),
            pos: [1.0, 2.0],
            heading_deg: None,
            speed_kmh: None,
            t: ScenarioTime::parse("05:12Z").unwrap(),
        }
    }

    #[test]
    fn recorded_sightings_number_in_order_sent() {
        let mut log = Vec::new();
        let first = record_sighting(&mut log, sighting("first"));
        let second = record_sighting(&mut log, sighting("second"));
        assert_eq!((first.seq, second.seq), (1, 2));
        assert_eq!(log.len(), 2);
    }

    /// A demo that runs all day must not grow this log without limit; the
    /// newest sightings are the ones worth keeping.
    #[test]
    fn the_log_is_bounded_and_keeps_the_newest() {
        let mut log = Vec::new();
        for _ in 0..SIGHTING_LOG_LIMIT + 10 {
            record_sighting(&mut log, sighting("x"));
        }
        assert_eq!(log.len(), SIGHTING_LOG_LIMIT);
        assert_eq!(log.last().unwrap().seq, (SIGHTING_LOG_LIMIT + 10) as u64);
    }
}
