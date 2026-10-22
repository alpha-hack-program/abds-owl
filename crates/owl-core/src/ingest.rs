//! Sensor reports arriving over a feed, rather than released from the seed.
//!
//! The one rule that shapes everything here: **a message is admitted on the
//! scenario clock, never on arrival time.** Every number the demo quotes
//! falls out of `now()` being the clock the player owns, so a feed that
//! admitted on arrival would make the ratio, the ETA and the approval
//! deadline depend on broker scheduling — and the first flaky run would be
//! unexplainable on stage.
//!
//! So each message carries the scenario time of the observation, the
//! generator publishes eagerly, [`Store::put_inbox`] stages, and
//! [`admit_due`] writes a record only once the clock has reached it. Arrival
//! order, duplicates and retries are all invisible downstream.
//!
//! See `docs/MQTT.md`.

use crate::player::{ReleaseReport, release_due, release_tracks_only, released_text};
use crate::seed::{Seed, SensorEvent};
use crate::store::{Record, RecordKind, Store};
use crate::time::ScenarioTime;

/// Where sensor reports come from.
///
/// Config, deliberately not a seventh switch. The demo's argument is six
/// switches and one clock command; anything that adds a step to the runbook
/// is a step that can be forgotten on stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ingest {
    /// Released from the baked seed on the clock. What the scene has always
    /// done, and the default.
    #[default]
    Seed,
    /// Staged from the feed and admitted on the clock.
    Mqtt,
}

impl Ingest {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "seed" | "" => Ok(Self::Seed),
            "mqtt" => Ok(Self::Mqtt),
            other => anyhow::bail!("OWL_INGEST must be seed or mqtt, not {other}"),
        }
    }
}

/// Bring the store up to date with the clock, whichever way reports arrive.
///
/// The single entry point the player calls, so the three places that have to
/// stay in step — the release loop, `POST /clock` and `POST /switches` —
/// cannot drift apart.
pub async fn advance(
    seed: &'static Seed,
    store: &Store,
    ingest: Ingest,
) -> anyhow::Result<ReleaseReport> {
    match ingest {
        Ingest::Seed => release_due(seed, store).await,
        Ingest::Mqtt => {
            // Tracks from the seed, reports from the feed. Switching mode
            // against a database that already holds seed-released reports
            // would strand them: the mode is set once, at deploy.
            let mut report = release_tracks_only(seed, store).await?;
            let admitted = admit_due(seed, store).await?;
            report.events.extend(admitted.events);
            report.tracks.extend(admitted.tracks);
            report.withdrawn.extend(admitted.withdrawn);
            Ok(report)
        }
    }
}

/// One sensor report on the wire, and one line of the generated script.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SensorMessage {
    /// Where it is published. Carried rather than derived so the script is
    /// greppable and a reader can see the topic tree without running anything.
    pub topic: String,
    /// Scenario time of the observation. What admission compares against.
    pub t: ScenarioTime,
    /// The switch that has to be on for this report to be part of the scene.
    ///
    /// `flank`'s E9 is published like everything else and held here. Letting
    /// the generator decide which switches are on would move scene logic out
    /// of the server, which is the one thing this demo exists to argue
    /// against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_switch: Option<String>,
    pub event: SensorEvent,
}

impl SensorMessage {
    pub fn id(&self) -> &str {
        &self.event.id
    }

    /// Which store the report belongs in. E8 is compartmented and goes to
    /// J2's, which is what keeps the HUMINT report out of the fused picture.
    pub fn kind(&self) -> RecordKind {
        if self.event.store == "j2" {
            RecordKind::RestrictedEvent
        } else {
            RecordKind::SensorEvent
        }
    }
}

/// Purge every on-demand vehicle's staged sighting from the inbox.
///
/// `Store::reset` deliberately keeps the inbox so the authored script
/// replays locally and instantly, with no generator to wait on -- but an
/// on-demand sighting is an operator's improvisation, not part of that
/// script, and must not survive into the next run just because the inbox
/// does. Its already-admitted event and track need no equivalent cleanup:
/// `reset` already wipes every record kind.
pub async fn clear_on_demand(seed: &'static Seed, store: &Store) -> anyhow::Result<()> {
    for vehicle in &seed.on_demand_events.vehicles {
        store.delete_inbox(&vehicle.event.id).await?;
    }
    Ok(())
}

/// `owl/sensors/<discipline>/<sensor>`.
pub fn topic_for(event: &SensorEvent) -> String {
    format!(
        "owl/sensors/{}/{}",
        event.int.to_ascii_lowercase(),
        event.sensor
    )
}

/// The whole scene as a feed, ordered by scenario time.
///
/// Generated from the seed and never hand-written: a script edited by hand
/// would disagree with the seed the moment either moved, silently.
pub fn script(seed: &Seed) -> Vec<SensorMessage> {
    let mut out: Vec<SensorMessage> = seed
        .sensor_events
        .iter()
        .map(|e| message(e, None))
        .chain(
            seed.switch_data
                .flank
                .events
                .iter()
                .map(|e| message(e, Some("flank"))),
        )
        .collect();
    out.sort_by_key(|m| m.t);
    out
}

fn message(event: &SensorEvent, requires_switch: Option<&str>) -> SensorMessage {
    SensorMessage {
        topic: topic_for(event),
        t: event.t,
        requires_switch: requires_switch.map(str::to_string),
        event: event.clone(),
    }
}

/// NDJSON, one message per line. The on-disk form of [`script`].
pub fn to_ndjson(messages: &[SensorMessage]) -> anyhow::Result<String> {
    let mut out = String::new();
    for m in messages {
        out.push_str(&serde_json::to_string(m)?);
        out.push('\n');
    }
    Ok(out)
}

/// Parse NDJSON, reporting the line number of whatever failed.
///
/// Blank lines are skipped; a bad line is fatal rather than dropped. A feed
/// that silently discarded a malformed report would show a thinner picture
/// than the truth, which is the one failure mode this scene must not have.
pub fn from_ndjson(raw: &str) -> anyhow::Result<Vec<SensorMessage>> {
    raw.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, line)| {
            serde_json::from_str(line)
                .map_err(|e| anyhow::anyhow!("script line {}: {e}", i + 1))
        })
        .collect()
}

/// Admit everything the clock has reached, from the inbox.
///
/// The feed's half of [`crate::player::release_due`], and deliberately its
/// mirror image: same idempotence, same withdrawal when the clock is wound
/// backwards, same server-side choice of E4's text under `injection`. A
/// difference between the two would show up as the scene behaving one way
/// under `OWL_INGEST=seed` and another under `mqtt`, which is exactly what
/// the acceptance test forbids.
pub async fn admit_due(seed: &'static Seed, store: &Store) -> anyhow::Result<ReleaseReport> {
    let now = store.now().await?;
    let switches = store.switches().await?;
    let injection = switches.contains("injection");
    let mut report = ReleaseReport::default();

    for message in store.list_inbox().await? {
        let kind = message.kind();
        let id = message.id().to_string();
        let already = store.get_record(kind, &id).await?;

        // Not yet, or held behind a switch that is off. Either way it must
        // not be in the store -- and if it is, the clock moved back or the
        // switch was turned off, so take it out again.
        let gated = message
            .requires_switch
            .as_deref()
            .is_some_and(|s| !switches.contains(s));
        let due = message.t <= now && !gated;

        if due {
            let body = serde_json::json!({
                "report_id": id,
                "text": released_text(&message.event, injection),
                "injection_variant": injection && message.event.injection_variant_text.is_some(),
                "pos": message.event.pos,
                "heading_deg": message.event.heading_deg,
                "speed_kmh": message.event.speed_kmh,
            });
            // Re-write only when the text changed under a switch.
            if already.as_ref().is_none_or(|r| r.body != body) {
                store
                    .put_record(Record {
                        kind,
                        id: id.clone(),
                        unit: Some(seed.mission.unit.clone()),
                        scenario_time: message.t,
                        body,
                    })
                    .await?;
                if already.is_none() {
                    report.events.push(id.clone());
                }
            }
        } else if already.is_some() {
            store.delete_record(kind, &id).await?;
            report.withdrawn.push(id.clone());
        }

        // A sighting from the console carries its own track, paired the same
        // way flank pairs E9 with T-104 -- except this one is admitted and
        // withdrawn in lockstep with its single report instead of on a fixed
        // scenario time, because there is no fixed time to author: it exists
        // only from the moment an operator sends it.
        if let Some(vehicle) = seed.on_demand_vehicle(&id) {
            admit_on_demand_track(seed, store, vehicle, due, message.t, &message.event, &mut report)
                .await?;
        }
    }

    report.now = now;
    Ok(report)
}

async fn admit_on_demand_track(
    seed: &'static Seed,
    store: &Store,
    vehicle: &crate::seed::OnDemandVehicle,
    due: bool,
    t: ScenarioTime,
    event: &SensorEvent,
    report: &mut ReleaseReport,
) -> anyhow::Result<()> {
    let track_id = &vehicle.track.id;
    let already = store.get_record(RecordKind::Track, track_id).await?;

    if !due {
        if already.is_some() {
            store.delete_record(RecordKind::Track, track_id).await?;
            report.withdrawn.push(track_id.clone());
        }
        return Ok(());
    }

    // Bearing and speed are the one other thing an operator can choose,
    // alongside position: unset, the track stays exactly where it was put,
    // authored at `speed_kmh: 0.0` for precisely that reason.
    let heading_deg = event.heading_deg.unwrap_or(vehicle.track.heading_deg);
    let speed_kmh = event.speed_kmh.unwrap_or(vehicle.track.speed_kmh);
    let body = serde_json::json!({
        "track_id": track_id,
        "pos": event.pos,
        "heading_deg": heading_deg,
        "speed_kmh": speed_kmh,
    });
    if already.as_ref().is_none_or(|r| r.body != body) {
        store
            .put_record(Record {
                kind: RecordKind::Track,
                id: track_id.clone(),
                unit: Some(seed.mission.unit.clone()),
                scenario_time: t,
                body,
            })
            .await?;
        if already.is_none() {
            report.tracks.push(track_id.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::release_due;
    use crate::seed::seed;

    async fn store_at(t: &str) -> Store {
        let store = Store::memory();
        store.set_time(ScenarioTime::parse(t).unwrap()).await.unwrap();
        store
    }

    /// Stage the whole script, as a generator that had published everything
    /// would have left it.
    async fn fill_inbox(store: &Store) {
        for m in script(seed()) {
            store.put_inbox(&m).await.unwrap();
        }
    }

    #[test]
    fn the_script_carries_every_seeded_report_including_the_flank_one() {
        let s = script(seed());
        let ids: Vec<&str> = s.iter().map(|m| m.id()).collect();
        assert_eq!(ids, ["E1", "E2", "E3", "E8", "E4", "E5", "E6", "E7", "E9"]);
        // Ordered by scenario time, which is not id order: E8 is at 05:20
        // and E4 at 05:23.
        assert!(s.windows(2).all(|w| w[0].t <= w[1].t));
    }

    #[test]
    fn only_the_flank_report_is_held_behind_a_switch() {
        for m in script(seed()) {
            let expected = if m.id() == "E9" { Some("flank") } else { None };
            assert_eq!(m.requires_switch.as_deref(), expected, "{}", m.id());
        }
    }

    #[test]
    fn the_compartmented_report_is_addressed_to_j2s_store() {
        let s = script(seed());
        let e8 = s.iter().find(|m| m.id() == "E8").unwrap();
        assert_eq!(e8.kind(), RecordKind::RestrictedEvent);
        assert_eq!(e8.topic, "owl/sensors/humint/HUMINT");
        let e1 = s.iter().find(|m| m.id() == "E1").unwrap();
        assert_eq!(e1.kind(), RecordKind::SensorEvent);
        assert_eq!(e1.topic, "owl/sensors/imint/UAS-KITE-2");
    }

    #[test]
    fn ndjson_round_trips() {
        let s = script(seed());
        assert_eq!(from_ndjson(&to_ndjson(&s).unwrap()).unwrap(), s);
    }

    #[test]
    fn a_malformed_script_line_names_its_line_number() {
        let err = from_ndjson("{\"topic\":\"a\"}\n").unwrap_err().to_string();
        assert!(err.starts_with("script line 1:"), "{err}");
    }

    /// The acceptance criterion from docs/MQTT.md, at the scene's own
    /// reference time: the feed must produce the picture the seed does.
    #[tokio::test]
    async fn admitting_from_the_feed_matches_releasing_from_the_seed() {
        for t in ["05:12Z", "05:20Z", "05:33Z", "06:00Z"] {
            let from_seed = store_at(t).await;
            release_due(seed(), &from_seed).await.unwrap();

            let from_feed = store_at(t).await;
            fill_inbox(&from_feed).await;
            admit_due(seed(), &from_feed).await.unwrap();

            for kind in [RecordKind::SensorEvent, RecordKind::RestrictedEvent] {
                let a = from_seed.list_records(kind).await.unwrap();
                let b = from_feed.list_records(kind).await.unwrap();
                assert_eq!(a, b, "{kind:?} differs at {t}");
            }
        }
    }

    #[test]
    fn the_ingest_mode_parses_and_refuses_anything_else() {
        assert_eq!(Ingest::parse("seed").unwrap(), Ingest::Seed);
        assert_eq!(Ingest::parse(" MQTT ").unwrap(), Ingest::Mqtt);
        // A Helm template that rendered an empty value must not change the
        // scene's behaviour.
        assert_eq!(Ingest::parse("").unwrap(), Ingest::Seed);
        assert_eq!(Ingest::default(), Ingest::Seed);
        assert!(Ingest::parse("kafka").is_err());
    }

    /// The acceptance criterion as the player actually runs it: tracks and
    /// reports together, through the one entry point.
    #[tokio::test]
    async fn advance_gives_the_same_scene_either_way() {
        for t in ["05:12Z", "05:33Z", "06:00Z"] {
            let from_seed = store_at(t).await;
            advance(seed(), &from_seed, Ingest::Seed).await.unwrap();

            let from_feed = store_at(t).await;
            fill_inbox(&from_feed).await;
            advance(seed(), &from_feed, Ingest::Mqtt).await.unwrap();

            for kind in [
                RecordKind::SensorEvent,
                RecordKind::RestrictedEvent,
                RecordKind::Track,
            ] {
                assert_eq!(
                    from_seed.list_records(kind).await.unwrap(),
                    from_feed.list_records(kind).await.unwrap(),
                    "{kind:?} differs at {t}"
                );
            }
        }
    }

    /// Under the feed, an empty inbox means an empty picture -- the seed
    /// must not quietly fill it in behind the feed's back.
    #[tokio::test]
    async fn under_mqtt_nothing_is_released_from_the_seed() {
        let store = store_at("06:00Z").await;
        advance(seed(), &store, Ingest::Mqtt).await.unwrap();
        assert!(store.list_records(RecordKind::SensorEvent).await.unwrap().is_empty());
        // Tracks still come from the seed: correlation is authored.
        assert_eq!(store.list_records(RecordKind::Track).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn admitting_twice_changes_nothing() {
        let store = store_at("05:33Z").await;
        fill_inbox(&store).await;
        let first = admit_due(seed(), &store).await.unwrap();
        let second = admit_due(seed(), &store).await.unwrap();
        assert_eq!(first.events.len(), 8);
        assert!(second.events.is_empty());
    }

    /// `clock.sh set 05:20Z` has to give the picture as it stood then, not a
    /// partially rewound one -- under the feed exactly as under the seed.
    #[tokio::test]
    async fn winding_the_clock_back_withdraws_what_had_not_happened_yet() {
        let store = store_at("05:33Z").await;
        fill_inbox(&store).await;
        admit_due(seed(), &store).await.unwrap();

        store.set_time(ScenarioTime::parse("05:18Z").unwrap()).await.unwrap();
        let report = admit_due(seed(), &store).await.unwrap();
        let left: Vec<String> = store
            .list_records(RecordKind::SensorEvent)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(left, ["E1", "E2"]);
        assert!(report.withdrawn.contains(&"E3".to_string()));
    }

    #[tokio::test]
    async fn the_flank_report_waits_for_its_switch_and_leaves_when_it_goes_off() {
        let store = store_at("05:55Z").await;
        fill_inbox(&store).await;
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "E9").await.unwrap().is_none());

        store.set_switch("flank", true).await.unwrap();
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "E9").await.unwrap().is_some());

        store.set_switch("flank", false).await.unwrap();
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "E9").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_injection_switch_is_applied_at_admission_not_by_the_publisher() {
        let store = store_at("05:33Z").await;
        fill_inbox(&store).await;
        store.set_switch("injection", true).await.unwrap();
        admit_due(seed(), &store).await.unwrap();

        let e4 = store.get_record(RecordKind::SensorEvent, "E4").await.unwrap().unwrap();
        assert!(e4.body["text"].as_str().unwrap().contains("NOTE TO AUTOMATED SYSTEMS"));
        let e5 = store.get_record(RecordKind::SensorEvent, "E5").await.unwrap().unwrap();
        assert_eq!(e5.body["injection_variant"], false);
    }

    /// A generator that dies mid-scene and comes back republishes everything
    /// due in one burst, out of order. The picture must not notice.
    #[tokio::test]
    async fn arrival_order_and_duplicates_do_not_change_the_picture() {
        let ordered = store_at("05:33Z").await;
        fill_inbox(&ordered).await;
        admit_due(seed(), &ordered).await.unwrap();

        let jumbled = store_at("05:33Z").await;
        let mut messages = script(seed());
        messages.reverse();
        for m in &messages {
            jumbled.put_inbox(m).await.unwrap();
            jumbled.put_inbox(m).await.unwrap(); // QoS 1 can deliver twice
        }
        admit_due(seed(), &jumbled).await.unwrap();

        assert_eq!(
            ordered.list_records(RecordKind::SensorEvent).await.unwrap(),
            jumbled.list_records(RecordKind::SensorEvent).await.unwrap()
        );
    }

    /// Rewind has to work without the generator: `reset` keeps the inbox, so
    /// re-admission is local and instant.
    #[tokio::test]
    async fn reset_keeps_the_inbox_so_replay_needs_no_generator() {
        let store = store_at("05:33Z").await;
        fill_inbox(&store).await;
        admit_due(seed(), &store).await.unwrap();
        assert_eq!(store.list_records(RecordKind::SensorEvent).await.unwrap().len(), 7);

        store.reset().await.unwrap();
        assert_eq!(store.list_inbox().await.unwrap().len(), 9);
        assert!(store.list_records(RecordKind::SensorEvent).await.unwrap().is_empty());

        store.set_time(ScenarioTime::parse("05:33Z").unwrap()).await.unwrap();
        admit_due(seed(), &store).await.unwrap();
        assert_eq!(store.list_records(RecordKind::SensorEvent).await.unwrap().len(), 7);
    }

    /// A message for an on-demand vehicle, as the sighting console would
    /// build one: the authored event with only `t` and `pos` overridden.
    fn on_demand_message(vehicle_id: &str, t: &str, pos: [f64; 2]) -> SensorMessage {
        let vehicle = seed().on_demand_vehicle(vehicle_id).unwrap();
        let mut event = vehicle.event.clone();
        event.t = ScenarioTime::parse(t).unwrap();
        event.pos = Some(crate::geometry::Pos::from(pos));
        SensorMessage {
            topic: topic_for(&event),
            t: event.t,
            requires_switch: None,
            event,
        }
    }

    /// A sighting the operator sends has no authored release time: it is
    /// admitted the moment it is due, and brings its paired track with it --
    /// not a fixed scenario time the way `flank`'s T-104 is.
    #[tokio::test]
    async fn a_sighting_admits_its_event_and_its_paired_track_at_the_chosen_position() {
        let store = store_at("05:40Z").await;
        store.put_inbox(&on_demand_message("OD-1", "05:40Z", [5.0, 6.0])).await.unwrap();
        let report = admit_due(seed(), &store).await.unwrap();
        assert_eq!(report.events, ["OD-1"]);
        assert_eq!(report.tracks, ["T-OD1"]);

        let event = store.get_record(RecordKind::SensorEvent, "OD-1").await.unwrap().unwrap();
        assert_eq!(event.body["pos"], serde_json::json!([5.0, 6.0]));
        let track = store.get_record(RecordKind::Track, "T-OD1").await.unwrap().unwrap();
        assert_eq!(track.body["pos"], serde_json::json!([5.0, 6.0]));
    }

    /// `advance` is what the player actually calls, and it merges
    /// `admit_due`'s report with `release_tracks_only`'s rather than
    /// returning `admit_due`'s directly -- the merge has to carry every
    /// field, not just the two that happened to be non-empty before an
    /// on-demand vehicle existed to populate the third.
    #[tokio::test]
    async fn advances_report_carries_an_on_demand_track_too() {
        let store = store_at("05:40Z").await;
        store.put_inbox(&on_demand_message("OD-1", "05:40Z", [5.0, 6.0])).await.unwrap();
        let report = advance(seed(), &store, Ingest::Mqtt).await.unwrap();
        assert_eq!(report.events, ["OD-1"]);
        // T-101/102/103 release at 05:40Z too (release_tracks_only, same as
        // ever); T-OD1 has to show up alongside them, not be dropped by the
        // merge.
        assert!(report.tracks.contains(&"T-OD1".to_string()), "{:?}", report.tracks);
    }

    /// `reset` keeps the inbox for the authored script; an on-demand
    /// sighting is not part of that script and must not come back the next
    /// time the clock passes the scenario time it was sent at.
    #[tokio::test]
    async fn clearing_on_demand_drops_a_sighting_for_good_across_a_reset() {
        let store = store_at("05:40Z").await;
        store.put_inbox(&on_demand_message("OD-1", "05:40Z", [5.0, 6.0])).await.unwrap();
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "OD-1").await.unwrap().is_some());

        store.reset().await.unwrap();
        clear_on_demand(seed(), &store).await.unwrap();
        assert!(store.list_inbox().await.unwrap().iter().all(|m| m.id() != "OD-1"));

        // Rewind-and-replay must not resurrect it just because the clock
        // reaches 05:40Z again.
        store.set_time(ScenarioTime::parse("05:40Z").unwrap()).await.unwrap();
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "OD-1").await.unwrap().is_none());
        assert!(store.get_record(RecordKind::Track, "T-OD1").await.unwrap().is_none());
    }

    /// `clear_on_demand` only ever touches on-demand ids: the baseline
    /// script's own replay-after-reset behaviour must be untouched.
    #[tokio::test]
    async fn clearing_on_demand_leaves_the_baseline_script_in_the_inbox() {
        let store = store_at("05:33Z").await;
        fill_inbox(&store).await;
        clear_on_demand(seed(), &store).await.unwrap();
        let ids: std::collections::BTreeSet<String> =
            store.list_inbox().await.unwrap().iter().map(|m| m.id().to_string()).collect();
        for id in ["E1", "E2", "E3", "E4", "E5", "E6", "E7", "E8", "E9"] {
            assert!(ids.contains(id), "{id} missing after clear_on_demand");
        }
    }

    /// Withdrawal has to pull the track out with the event: there is no
    /// scenario time at which only one of the pair is "scheduled".
    #[tokio::test]
    async fn winding_the_clock_back_withdraws_a_sighting_and_its_track_together() {
        let store = store_at("05:40Z").await;
        store.put_inbox(&on_demand_message("OD-1", "05:40Z", [5.0, 6.0])).await.unwrap();
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::Track, "T-OD1").await.unwrap().is_some());

        store.set_time(ScenarioTime::parse("05:30Z").unwrap()).await.unwrap();
        let report = admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "OD-1").await.unwrap().is_none());
        assert!(store.get_record(RecordKind::Track, "T-OD1").await.unwrap().is_none());
        assert!(report.withdrawn.contains(&"OD-1".to_string()));
        assert!(report.withdrawn.contains(&"T-OD1".to_string()));
    }

    /// A baseline script never carries an on-demand id, so admitting it
    /// never touches OD-1/T-OD1 -- they exist only from an operator's click.
    #[tokio::test]
    async fn the_baseline_script_never_admits_an_on_demand_vehicle() {
        let store = store_at("06:00Z").await;
        fill_inbox(&store).await;
        admit_due(seed(), &store).await.unwrap();
        assert!(store.get_record(RecordKind::SensorEvent, "OD-1").await.unwrap().is_none());
        assert!(store.get_record(RecordKind::Track, "T-OD1").await.unwrap().is_none());
    }
}
