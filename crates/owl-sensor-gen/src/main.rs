//! The sensor feed.
//!
//!   owl-sensor-gen emit [path]   write the script the seed implies
//!   owl-sensor-gen run           publish it, paced by the scenario clock
//!
//! It reads the clock; it never writes it. The clock has exactly one writer,
//! the operator through `clock.sh`, and that is what makes `pause` and
//! `set 05:50Z` mean anything. A generator with a second hand on the dial
//! would quietly undo both.
//!
//! The pacing is the part worth reading twice. There is no `sleep(gap)` here:
//! the loop asks the player what time it is and publishes whatever the scene
//! has reached. At 4x the reports come four times faster because the clock
//! does, `pause` stops the feed, `set 05:50Z` jumps it, and a `reset` is
//! noticed through `run_id`. A delay-sleeping generator would need code for
//! each of those, and would publish into a paused scene -- which matters,
//! because the scene *starts* paused at 05:12Z.
//!
//! See `docs/MQTT.md`.

use std::collections::BTreeSet;
use std::time::Duration;

use owl_core::ingest::{SensorMessage, script, to_ndjson};
use owl_core::{ScenarioTime, seed};
use rumqttc::{AsyncClient, MqttOptions, QoS};

/// How often the clock is asked. Fine enough that a 4x run never shows a
/// visible step, cheap enough to leave running all day.
const POLL: Duration = Duration::from_secs(1);

/// QoS 1: at-least-once. Duplicates are free -- the inbox upserts on event
/// id -- and a dropped report would leave a hole in the picture that nothing
/// downstream could distinguish from the enemy not being there.
const QOS: QoS = QoS::AtLeastOnce;

/// How long mosquitto keeps a session alive without traffic. The event
/// loop's retry ceiling is derived from this: reconnecting faster than a
/// stale session expires means evicting ourselves, forever.
const KEEP_ALIVE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
struct Config {
    player_url: String,
    broker_host: String,
    broker_port: u16,
    client_id: String,
    script_path: Option<String>,
}

impl Config {
    /// Resolved through an injected lookup rather than `std::env` directly,
    /// so tests never touch process environment. Sourcing `.env` before
    /// `cargo test` must not change a result.
    fn resolve(get: impl Fn(&str) -> Option<String>) -> Self {
        let non_empty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        Config {
            player_url: non_empty("OWL_PLAYER_URL").unwrap_or_else(|| {
                "http://owl-scenario-player:8090".to_string()
            }),
            broker_host: non_empty("OWL_MQTT_HOST").unwrap_or_else(|| "owl-mosquitto".to_string()),
            broker_port: non_empty("OWL_MQTT_PORT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1883),
            client_id: non_empty("OWL_MQTT_CLIENT_ID")
                .unwrap_or_else(|| "owl-sensor-gen".to_string()),
            script_path: non_empty("OWL_SCRIPT"),
        }
    }
}

/// What the player says about the scene right now.
#[derive(Debug, serde::Deserialize)]
struct PlayerState {
    now: ScenarioTime,
    #[serde(default = "one")]
    run_id: u64,
}

fn one() -> u64 {
    1
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    owl_core::init_tracing("sensor-gen");
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("emit") => emit(args.next().as_deref()),
        Some("run") | None => run(Config::resolve(|k| std::env::var(k).ok())).await,
        Some(other) => anyhow::bail!("unknown command {other}; expected emit or run"),
    }
}

/// Write the script the seed implies. Generated, never hand-written: a
/// hand-edited script would disagree with the seed the moment either moved,
/// and nothing would say so.
fn emit(path: Option<&str>) -> anyhow::Result<()> {
    let ndjson = to_ndjson(&script(seed()))?;
    match path {
        Some(p) => {
            std::fs::write(p, &ndjson)?;
            eprintln!("wrote {p}");
        }
        None => print!("{ndjson}"),
    }
    Ok(())
}

fn load_script(path: Option<&str>) -> anyhow::Result<Vec<SensorMessage>> {
    match path {
        // A file is the seam for a scene the seed does not describe. The
        // default is the seed itself, so the usual case cannot drift.
        Some(p) => owl_core::ingest::from_ndjson(&std::fs::read_to_string(p)?),
        None => Ok(script(seed())),
    }
}

async fn run(config: Config) -> anyhow::Result<()> {
    let messages = load_script(config.script_path.as_deref())?;
    tracing::info!(
        count = messages.len(),
        source = config.script_path.as_deref().unwrap_or("the baked seed"),
        "script loaded"
    );

    let mut options = MqttOptions::new(&config.client_id, &config.broker_host, config.broker_port);
    options.set_keep_alive(KEEP_ALIVE);
    // Clean session: the inbox in Postgres is the durable copy, so there is
    // nothing worth a broker-side queue, and a session left behind by a
    // previous pod is exactly what the backoff below exists to outlive.
    options.set_clean_session(true);
    let (client, mut eventloop) = AsyncClient::new(options, 32);

    // rumqttc only does its work while the event loop is polled; a client
    // whose loop is never driven simply never connects, with no error.
    tokio::spawn(async move {
        // Backoff that can outlast keep-alive, and resets on success.
        //
        // This was a flat 2s, and that is shorter than keep-alive, which
        // made the retry self-sustaining. mosquitto holds a session until
        // keep-alive expires, so a reconnect inside that window arrives as
        // a SECOND connection for the same client id:
        //
        //   Client owl-sensor-gen already connected, closing old connection.
        //
        // The broker then closes the one it had, we observe that as
        // "connection closed by peer", error, sleep 2s, reconnect, and
        // round again -- for as long as the pod lives. The messages
        // already published were fine; the log was not, and a genuinely
        // dropped feed would have been invisible in the noise.
        let mut backoff = Duration::from_secs(1);
        loop {
            match eventloop.poll().await {
                Ok(_) => backoff = Duration::from_secs(1),
                Err(e) => {
                    tracing::warn!(error = %e, retry_in = ?backoff, "mqtt event loop");
                    tokio::time::sleep(backoff).await;
                    // Ceiling above keep-alive, so a stale session always
                    // gets the chance to expire rather than being evicted
                    // by our own next attempt.
                    backoff = (backoff * 2).min(KEEP_ALIVE + Duration::from_secs(5));
                }
            }
        }
    });

    let http = reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?;
    let mut published: BTreeSet<String> = BTreeSet::new();
    let mut run_id: Option<u64> = None;
    let mut ticker = tokio::time::interval(POLL);

    loop {
        ticker.tick().await;
        let state = match state(&http, &config.player_url).await {
            Ok(s) => s,
            // The player not being up yet is normal: both start with the
            // platform and nothing orders them.
            Err(e) => {
                tracing::warn!(error = %e, url = %config.player_url, "player unreachable");
                continue;
            }
        };

        // A reset wiped the scene. The clock alone cannot say so -- after a
        // reset it reads 05:12Z paused, which is also what it read before
        // the scene began -- so this number is the only signal.
        if run_id.is_some_and(|seen| seen != state.run_id) {
            tracing::info!(run_id = state.run_id, "scene was reset; rewinding the feed");
            published.clear();
        }
        run_id = Some(state.run_id);

        for message in messages.iter().filter(|m| m.t <= state.now) {
            if !published.insert(message.id().to_string()) {
                continue;
            }
            let payload = serde_json::to_vec(message)?;
            if let Err(e) = client.publish(&message.topic, QOS, false, payload).await {
                tracing::warn!(error = %e, id = message.id(), "publish failed; will retry");
                published.remove(message.id());
                continue;
            }
            tracing::info!(id = message.id(), t = %message.t, topic = %message.topic, "published");
        }
    }
}

async fn state(http: &reqwest::Client, player_url: &str) -> anyhow::Result<PlayerState> {
    Ok(http
        .get(format!("{}/state", player_url.trim_end_matches('/')))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(pairs: &[(&str, &str)]) -> Config {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::resolve(move |k| {
            owned.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn the_defaults_name_the_in_cluster_services() {
        let c = from(&[]);
        assert_eq!(c.player_url, "http://owl-scenario-player:8090");
        assert_eq!(c.broker_host, "owl-mosquitto");
        assert_eq!(c.broker_port, 1883);
        assert!(c.script_path.is_none());
    }

    #[test]
    fn every_setting_is_overridable_and_a_blank_one_is_not_a_setting() {
        let c = from(&[
            ("OWL_PLAYER_URL", "http://localhost:8090"),
            ("OWL_MQTT_HOST", "broker.example"),
            ("OWL_MQTT_PORT", "8883"),
            ("OWL_SCRIPT", "  "),
        ]);
        assert_eq!(c.player_url, "http://localhost:8090");
        assert_eq!(c.broker_host, "broker.example");
        assert_eq!(c.broker_port, 8883);
        // A variable set to whitespace by a Helm template that rendered an
        // empty value must not become a path the generator then fails to
        // open.
        assert!(c.script_path.is_none());
    }

    #[test]
    fn an_unparseable_port_falls_back_rather_than_failing_to_start() {
        assert_eq!(from(&[("OWL_MQTT_PORT", "notaport")]).broker_port, 1883);
    }

    #[test]
    fn with_no_path_the_script_is_the_seed() {
        assert_eq!(load_script(None).unwrap(), script(seed()));
    }

    /// The checked-in script is an artifact, not a second source of truth.
    /// This fails the moment the seed changes and nobody re-emitted it.
    #[test]
    fn the_checked_in_script_still_matches_the_seed() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../seed/scene1-script.ndjson");
        let on_disk = std::fs::read_to_string(path).expect("seed/scene1-script.ndjson");
        assert_eq!(
            on_disk,
            to_ndjson(&script(seed())).unwrap(),
            "the seed moved; re-run `cargo run -p owl-sensor-gen -- emit seed/scene1-script.ndjson`"
        );
    }

    #[test]
    fn the_player_state_parses_and_an_old_player_without_a_run_id_still_works() {
        let s: PlayerState =
            serde_json::from_str(r#"{"now":"05:33Z","run_id":4,"clock":{}}"#).unwrap();
        assert_eq!(s.run_id, 4);
        assert_eq!(s.now, ScenarioTime::parse("05:33Z").unwrap());

        let old: PlayerState = serde_json::from_str(r#"{"now":"05:12Z"}"#).unwrap();
        assert_eq!(old.run_id, 1);
    }
}
