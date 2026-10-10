//! The MQTT subscriber.
//!
//! The player subscribes, and nothing else does. It already owns the clock
//! and the store, and it is the one component with no Route — so a report
//! arriving over the feed cannot have come from anything an agent can reach.
//!
//! What arrives is *staged*, never released: `put_inbox` and nothing more.
//! The 500 ms release loop admits whatever the scenario clock has reached.
//! That is the whole reason a live feed can exist without the scene becoming
//! dependent on broker timing. See `docs/MQTT.md`.

use std::time::Duration;

use owl_core::Store;
use owl_core::ingest::SensorMessage;
use rumqttc::{AsyncClient, Event, Incoming, MqttOptions, QoS};

/// Everything under the sensor tree. One subscription rather than one per
/// discipline: a new sensor type must not need a player redeploy.
const TOPIC: &str = "owl/sensors/#";

#[derive(Debug, Clone, PartialEq)]
pub struct FeedConfig {
    pub host: String,
    pub port: u16,
    pub client_id: String,
}

impl FeedConfig {
    /// Through an injected lookup: no test may read process environment.
    pub fn resolve(get: impl Fn(&str) -> Option<String>) -> Self {
        let non_empty = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        Self {
            host: non_empty("OWL_MQTT_HOST").unwrap_or_else(|| "owl-mosquitto".to_string()),
            port: non_empty("OWL_MQTT_PORT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1883),
            client_id: non_empty("OWL_MQTT_CLIENT_ID")
                .unwrap_or_else(|| "owl-scenario-player".to_string()),
        }
    }
}

/// Subscribe forever, staging what arrives. Never returns.
pub async fn subscribe(store: Store, config: FeedConfig) {
    let mut options = MqttOptions::new(&config.client_id, &config.host, config.port);
    options.set_keep_alive(Duration::from_secs(30));
    // Clean session: the inbox is the durable copy, and a broker-side queue
    // of reports from a previous run would replay into a scene that has
    // moved on.
    options.set_clean_session(true);
    let (client, mut eventloop) = AsyncClient::new(options, 64);

    loop {
        match eventloop.poll().await {
            // Re-subscribe on every connection, not once at startup: after a
            // broker restart the subscription is gone and the feed would go
            // quiet with nothing in the log to say why.
            Ok(Event::Incoming(Incoming::ConnAck(_))) => {
                match client.subscribe(TOPIC, QoS::AtLeastOnce).await {
                    Ok(()) => tracing::info!(topic = TOPIC, "sensor feed subscribed"),
                    Err(e) => tracing::error!(error = %e, "subscribe failed"),
                }
            }
            Ok(Event::Incoming(Incoming::Publish(p))) => {
                match serde_json::from_slice::<SensorMessage>(&p.payload) {
                    Ok(message) => {
                        let id = message.id().to_string();
                        match store.put_inbox(&message).await {
                            Ok(()) => tracing::debug!(%id, t = %message.t, "staged"),
                            Err(e) => tracing::error!(error = %e, %id, "staging failed"),
                        }
                    }
                    // Loud, and not fatal. A report the player cannot parse
                    // is a hole in the picture, and a hole in the picture
                    // looks exactly like the enemy not being there.
                    Err(e) => tracing::error!(
                        error = %e,
                        topic = %p.topic,
                        "unparseable sensor report dropped"
                    ),
                }
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, host = %config.host, "mqtt feed; retrying");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(pairs: &[(&str, &str)]) -> FeedConfig {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        FeedConfig::resolve(move |k| {
            owned.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn the_defaults_name_the_in_cluster_broker() {
        let c = from(&[]);
        assert_eq!(c.host, "owl-mosquitto");
        assert_eq!(c.port, 1883);
        assert_eq!(c.client_id, "owl-scenario-player");
    }

    #[test]
    fn the_player_and_the_generator_must_not_share_a_client_id() {
        // MQTT brokers evict the older connection when two clients present
        // the same id, so a shared default would make the two fight: the
        // feed would connect, disconnect, reconnect, and publish almost
        // nothing, with no error anywhere.
        assert_ne!(from(&[]).client_id, "owl-sensor-gen");
    }

    #[test]
    fn a_whitespace_host_is_not_a_host() {
        assert_eq!(from(&[("OWL_MQTT_HOST", "   ")]).host, "owl-mosquitto");
    }

    #[test]
    fn the_subscription_covers_every_discipline() {
        assert!(TOPIC.ends_with('#'));
        for topic in [
            "owl/sensors/imint/UAS-KITE-2",
            "owl/sensors/humint/HUMINT",
            "owl/sensors/sigint/DF-3",
        ] {
            assert!(topic.starts_with(TOPIC.trim_end_matches('#')), "{topic}");
        }
    }
}
