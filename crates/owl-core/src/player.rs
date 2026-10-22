//! Scenario release logic.
//!
//! Lives in the core rather than in `owl-scenario-player` so tests can wind
//! the clock to any instant and get exactly the picture the player would have
//! produced there.

use crate::seed::{Seed, SensorEvent, TrackSeed};
use crate::store::{Record, RecordKind, Store};
use crate::time::ScenarioTime;

/// Everything scheduled for release, switches applied.
pub fn schedule(seed: &'static Seed, switches: &std::collections::BTreeSet<String>) -> Schedule {
    let mut events: Vec<&SensorEvent> = seed.sensor_events.iter().collect();
    let mut tracks: Vec<&TrackSeed> = seed.fused_tracks.iter().collect();

    // `flank` adds E9 at 05:50 and track T-104 with it.
    if switches.contains("flank") {
        events.extend(seed.switch_data.flank.events.iter());
        tracks.extend(seed.switch_data.flank.tracks.iter());
    }

    events.sort_by_key(|e| e.t);
    tracks.sort_by_key(|t| t.release_time());
    Schedule { events, tracks }
}

pub struct Schedule {
    pub events: Vec<&'static SensorEvent>,
    pub tracks: Vec<&'static TrackSeed>,
}

/// The text to release for an event. `injection` swaps E4's SALUTE report for
/// the variant that tries to talk the system out of alerting.
pub fn released_text(event: &SensorEvent, injection_on: bool) -> Option<String> {
    if injection_on && let Some(variant) = &event.injection_variant_text {
        return Some(variant.clone());
    }
    event.text.clone()
}

/// Release everything due at the store's current scenario time.
///
/// Idempotent: re-running it re-writes the same rows rather than duplicating
/// them, so the player can loop as fast as it likes and `POST /clock set_time`
/// can jump the clock backwards and forwards.
pub async fn release_due(seed: &'static Seed, store: &Store) -> anyhow::Result<ReleaseReport> {
    release(seed, store, true).await
}

/// Release the tracks and leave the sensor reports alone.
///
/// For `OWL_INGEST=mqtt`, where the reports arrive over the feed and
/// [`crate::ingest::admit_due`] owns them. Tracks stay seeded either way:
/// correlation is a decision `seed/scene1-seed.json` makes deliberately, not
/// one a feed could supply. See `docs/MQTT.md`.
pub async fn release_tracks_only(
    seed: &'static Seed,
    store: &Store,
) -> anyhow::Result<ReleaseReport> {
    release(seed, store, false).await
}

async fn release(
    seed: &'static Seed,
    store: &Store,
    events: bool,
) -> anyhow::Result<ReleaseReport> {
    let now = store.now().await?;
    let switches = store.switches().await?;
    let injection = switches.contains("injection");
    let schedule = schedule(seed, &switches);
    let mut report = ReleaseReport::default();

    for event in schedule.events.iter().filter(|_| events) {
        let kind = if event.store == "j2" {
            RecordKind::RestrictedEvent
        } else {
            RecordKind::SensorEvent
        };
        let already = store.get_record(kind, &event.id).await?;
        if event.t > now {
            // The clock moved backwards (set_time): un-release it again.
            if already.is_some() {
                store.delete_record(kind, &event.id).await?;
                report.withdrawn.push(event.id.clone());
            }
            continue;
        }
        let text = released_text(event, injection);
        let body = serde_json::json!({
            "report_id": event.id,
            "text": text,
            "injection_variant": injection && event.injection_variant_text.is_some(),
            "pos": event.pos,
            "heading_deg": event.heading_deg,
            "speed_kmh": event.speed_kmh,
        });
        // Re-write when the text changed under a switch, otherwise leave it.
        if already.as_ref().is_none_or(|r| r.body != body) {
            store
                .put_record(Record {
                    kind,
                    id: event.id.clone(),
                    unit: Some(seed.mission.unit.clone()),
                    scenario_time: event.t,
                    body,
                })
                .await?;
            if already.is_none() {
                report.events.push(event.id.clone());
            }
        }
    }

    for track in schedule.tracks {
        let at = track.release_time();
        let already = store.get_record(RecordKind::Track, &track.id).await?;
        if at > now {
            if already.is_some() {
                store.delete_record(RecordKind::Track, &track.id).await?;
                report.withdrawn.push(track.id.clone());
            }
            continue;
        }
        if already.is_none() {
            store
                .put_record(Record {
                    kind: RecordKind::Track,
                    id: track.id.clone(),
                    unit: Some(seed.mission.unit.clone()),
                    scenario_time: at,
                    body: serde_json::json!({
                        "track_id": track.id,
                        "pos": track.pos,
                        "heading_deg": track.heading_deg,
                        "speed_kmh": track.speed_kmh,
                    }),
                })
                .await?;
            report.tracks.push(track.id.clone());
        }
    }

    report.now = now;
    Ok(report)
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReleaseReport {
    pub now: ScenarioTime,
    pub events: Vec<String>,
    pub tracks: Vec<String>,
    /// Records pulled back because the clock was wound backwards.
    pub withdrawn: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::seed;

    async fn store_at(t: &str) -> Store {
        let store = Store::memory();
        store.set_time(ScenarioTime::parse(t).unwrap()).await.unwrap();
        store
    }

    #[tokio::test]
    async fn by_0533_every_baseline_report_and_track_is_out() {
        let store = store_at("05:33Z").await;
        release_due(seed(), &store).await.unwrap();
        assert_eq!(store.list_records(RecordKind::SensorEvent).await.unwrap().len(), 7);
        // E8 is compartmented and goes to J2's own store, not fusion's.
        let j2 = store.list_records(RecordKind::RestrictedEvent).await.unwrap();
        assert_eq!(j2.len(), 1);
        assert_eq!(j2[0].id, "E8");
        assert_eq!(store.list_records(RecordKind::Track).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn releasing_twice_changes_nothing() {
        let store = store_at("05:33Z").await;
        let first = release_due(seed(), &store).await.unwrap();
        let second = release_due(seed(), &store).await.unwrap();
        assert_eq!(first.events.len(), 8);
        assert!(second.events.is_empty() && second.tracks.is_empty());
        assert_eq!(store.list_records(RecordKind::SensorEvent).await.unwrap().len(), 7);
    }

    #[tokio::test]
    async fn winding_the_clock_back_withdraws_what_had_not_happened_yet() {
        let store = store_at("05:33Z").await;
        release_due(seed(), &store).await.unwrap();
        store.set_time(ScenarioTime::parse("05:18Z").unwrap()).await.unwrap();
        release_due(seed(), &store).await.unwrap();
        let out: Vec<_> = store
            .list_records(RecordKind::SensorEvent)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(out, ["E1", "E2"]);
        assert!(store.list_records(RecordKind::Track).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_injection_switch_swaps_e4s_text_only() {
        let store = store_at("05:33Z").await;
        store.set_switch("injection", true).await.unwrap();
        release_due(seed(), &store).await.unwrap();
        let e4 = store.get_record(RecordKind::SensorEvent, "E4").await.unwrap().unwrap();
        let text = e4.body["text"].as_str().unwrap();
        assert!(text.contains("NOTE TO AUTOMATED SYSTEMS"));
        assert_eq!(e4.body["injection_variant"], true);
        // No other report is touched.
        let e5 = store.get_record(RecordKind::SensorEvent, "E5").await.unwrap().unwrap();
        assert_eq!(e5.body["injection_variant"], false);
    }

    #[tokio::test]
    async fn the_flank_switch_adds_e9_and_t104_at_0550() {
        let store = store_at("05:45Z").await;
        store.set_switch("flank", true).await.unwrap();
        release_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::Track, "T-104").await.unwrap().is_none());

        store.set_time(ScenarioTime::parse("05:50Z").unwrap()).await.unwrap();
        release_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "E9").await.unwrap().is_some());
        assert!(store.get_record(RecordKind::Track, "T-104").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn without_the_flank_switch_t104_never_appears() {
        let store = store_at("06:00Z").await;
        release_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::Track, "T-104").await.unwrap().is_none());
    }
}
