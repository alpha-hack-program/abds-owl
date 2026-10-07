//! CCIR matching.
//!
//! The commander's critical information requirements, as rules. SENTINEL runs
//! them locally as a cheap pre-filter so the model is only woken when
//! something actually matches, and `raise_alert` runs them again server-side
//! so a model cannot invent a match.

use crate::geometry::{Pos, distance_point_to_polygon};
use crate::power::readiness_rank;
use crate::seed::Seed;
use crate::world::World;

/// The little a CCIR rule needs to know about a track.
///
/// SENTINEL runs the same rules from the JSON `get_tracks` returned, so the
/// pre-filter in the sandbox and the re-check inside `raise_alert` cannot
/// disagree about what matched.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackFacts {
    pub id: String,
    pub pos: Pos,
    pub armour_count: f64,
}

impl TrackFacts {
    /// Read the facts out of a `get_tracks` payload entry.
    pub fn from_payload(track: &serde_json::Value) -> Option<Self> {
        let id = track.get("track_id")?.as_str()?.to_string();
        let pos = track
            .get("predicted_pos")
            .and_then(|v| v.as_array())
            .filter(|a| a.len() == 2)
            .and_then(|a| Some(Pos::new(a[0].as_f64()?, a[1].as_f64()?)))?;
        let count = |class: &str| -> f64 {
            track
                .pointer(&format!("/classification/{class}"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0)
        };
        Some(Self {
            id,
            pos,
            armour_count: count("M") + count("B"),
        })
    }
}

impl From<&crate::world::Track> for TrackFacts {
    fn from(t: &crate::world::Track) -> Self {
        Self {
            id: t.id().to_string(),
            pos: t.predicted_pos,
            armour_count: t.composition.count_of("M") + t.composition.count_of("B"),
        }
    }
}

/// Enemy armour of platoon size or larger: Class M + Class B in a single
/// track. Counting across tracks would double-count a column that fusion split
/// by vehicle type.
pub const CCIR1_MIN_ARMOUR: f64 = 3.0;
/// How far from AREA A a track still counts for CCIR-1.
pub const CCIR1_RADIUS_KM: f64 = 30.0;

#[derive(Debug, Clone, PartialEq)]
pub struct CcirMatch {
    pub ccir_id: String,
    /// Tracks that triggered it; empty for a friendly-forces requirement.
    pub track_ids: Vec<String>,
    /// Friendly units that triggered it; empty for an enemy requirement.
    pub unit_ids: Vec<String>,
    pub basis: String,
}

/// Every CCIR the current picture satisfies, for `unit`.
pub fn match_all(world: &World, unit: &str) -> Vec<CcirMatch> {
    let facts: Vec<TrackFacts> = world.tracks.iter().map(TrackFacts::from).collect();
    let area = world.area_for_unit(unit);
    [
        area.and_then(|a| ccir_1(world.seed, &facts, a)),
        ccir_2(world.seed, &facts),
        ccir_3(world, unit),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The two track-driven requirements, from facts alone. This is what
/// SENTINEL's pre-filter calls.
pub fn match_tracks(seed: &Seed, facts: &[TrackFacts], area: &[Pos]) -> Vec<CcirMatch> {
    [ccir_1(seed, facts, area), ccir_2(seed, facts)]
        .into_iter()
        .flatten()
        .collect()
}

/// CCIR-1 (PIR): enemy armour of platoon size or larger within 30 km of
/// AREA A.
///
/// Armour is counted **within one track**. Summing across tracks would make
/// three scattered single vehicles look like a platoon.
pub fn ccir_1(_seed: &Seed, facts: &[TrackFacts], area: &[Pos]) -> Option<CcirMatch> {
    let hits: Vec<&TrackFacts> = facts
        .iter()
        .filter(|t| {
            t.armour_count >= CCIR1_MIN_ARMOUR
                && distance_point_to_polygon(t.pos, area) <= CCIR1_RADIUS_KM
        })
        .collect();
    if hits.is_empty() {
        return None;
    }
    let nearest = hits
        .iter()
        .map(|t| distance_point_to_polygon(t.pos, area))
        .fold(f64::INFINITY, f64::min);
    Some(CcirMatch {
        ccir_id: "CCIR-1".into(),
        track_ids: hits.iter().map(|t| t.id.clone()).collect(),
        unit_ids: Vec::new(),
        basis: format!(
            "{} track(s) with >= {CCIR1_MIN_ARMOUR:.0} armoured vehicles, nearest {nearest:.1} km from the area of operations",
            hits.len()
        ),
    })
}

/// CCIR-2 (PIR): any hostile track inside NAI-4 (FORD-4).
pub fn ccir_2(seed: &Seed, facts: &[TrackFacts]) -> Option<CcirMatch> {
    let nai = seed.nai("NAI-4")?;
    let hits: Vec<&TrackFacts> = facts
        .iter()
        .filter(|t| t.pos.distance_to(nai.pos) <= nai.radius_km)
        .collect();
    if hits.is_empty() {
        return None;
    }
    let nearest = hits
        .iter()
        .map(|t| t.pos.distance_to(nai.pos))
        .fold(f64::INFINITY, f64::min);
    Some(CcirMatch {
        ccir_id: "CCIR-2".into(),
        track_ids: hits.iter().map(|t| t.id.clone()).collect(),
        unit_ids: Vec::new(),
        basis: format!(
            "{} track(s) inside NAI-4 (FORD-4), nearest {nearest:.2} km from its centre",
            hits.len()
        ),
    })
}

/// CCIR-3 (FFIR): any company of `unit` below readiness C2.
///
/// This one names no track, so it does not produce an alert through
/// `raise_alert` (which is a track-referencing tool). SENTINEL reports it as a
/// readiness condition instead; see `DECISIONS.md`.
pub fn ccir_3(world: &World, unit: &str) -> Option<CcirMatch> {
    let below: Vec<&crate::world::BlueElement> = world
        .seed
        .subordinate_elements(unit)
        .iter()
        .filter_map(|b| world.blue.iter().find(|e| e.id() == b.id))
        .filter(|e| readiness_rank(&e.seed.readiness) > readiness_rank("C2"))
        .collect();
    if below.is_empty() {
        return None;
    }
    Some(CcirMatch {
        ccir_id: "CCIR-3".into(),
        track_ids: Vec::new(),
        unit_ids: below.iter().map(|b| b.id().to_string()).collect(),
        basis: below
            .iter()
            .map(|b| {
                format!(
                    "{} at {}{}",
                    b.id(),
                    b.seed.readiness,
                    b.seed
                        .readiness_reason
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("; "),
    })
}

/// CCIRs that can be alerted on, i.e. the ones that name tracks.
pub fn alertable(matches: &[CcirMatch]) -> Vec<&CcirMatch> {
    matches.iter().filter(|m| !m.track_ids.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn facts(w: &World) -> Vec<TrackFacts> {
        w.tracks.iter().map(TrackFacts::from).collect()
    }

    #[tokio::test]
    async fn at_0533_the_armour_requirement_fires_on_both_vehicle_tracks() {
        let w = testing::world_at("05:33Z").await;
        let area = w.area_for_unit("TF-1").unwrap();
        let m = ccir_1(w.seed, &facts(&w), area).unwrap();
        // T-101 has 3 x M, T-102 has 4 x B; T-103 is dismounts only.
        assert_eq!(m.track_ids, ["T-101", "T-102"]);
    }

    #[tokio::test]
    async fn the_ford_requirement_is_quiet_until_the_flank_switch() {
        let quiet = testing::world_at("05:33Z").await;
        assert!(ccir_2(quiet.seed, &facts(&quiet)).is_none());
        let w = testing::world_with("05:50Z", &["flank"]).await;
        let m = ccir_2(w.seed, &facts(&w)).unwrap();
        assert_eq!(m.track_ids, ["T-104"]);
    }

    #[tokio::test]
    async fn the_prefilter_reads_the_same_matches_out_of_a_tool_payload() {
        // SENTINEL sees JSON, not a World. It must reach the same answer.
        let w = testing::world_with("05:50Z", &["flank"]).await;
        let payload: Vec<serde_json::Value> =
            w.tracks.iter().map(|t| t.to_payload(w.seed)).collect();
        let from_json: Vec<TrackFacts> = payload
            .iter()
            .map(|t| TrackFacts::from_payload(t).expect("every track payload parses"))
            .collect();
        // The payload rounds positions to two decimals, so the pre-filter
        // works from a position up to 5 m off. The thresholds it tests are
        // 2 km and 30 km, so that cannot change an answer.
        for (a, b) in from_json.iter().zip(facts(&w)) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.armour_count, b.armour_count);
            assert!(a.pos.distance_to(b.pos) < 0.01, "{a:?} vs {b:?}");
        }

        let area = w.area_for_unit("TF-1").unwrap();
        let ids: Vec<_> = match_tracks(w.seed, &from_json, area)
            .iter()
            .map(|m| m.ccir_id.clone())
            .collect();
        assert_eq!(ids, ["CCIR-1", "CCIR-2"]);
    }

    #[tokio::test]
    async fn nothing_before_the_tracks_are_fused() {
        let w = testing::world_at("05:20Z").await;
        let area = w.area_for_unit("TF-1").unwrap();
        assert!(match_tracks(w.seed, &facts(&w), area).is_empty());
    }

    #[tokio::test]
    async fn co_a_at_c3_trips_the_readiness_requirement() {
        let w = testing::world_at("05:33Z").await;
        let m = ccir_3(&w, "TF-1").unwrap();
        assert_eq!(m.unit_ids, ["CO-A"]);
        assert!(m.basis.contains("C3") && m.basis.contains("Class V at 40%"));
    }

    #[tokio::test]
    async fn only_track_bearing_matches_can_become_alerts() {
        let w = testing::world_at("05:33Z").await;
        let all = match_all(&w, "TF-1");
        assert_eq!(all.len(), 2, "CCIR-1 and CCIR-3 match at 05:33");
        let ids: Vec<_> = alertable(&all).iter().map(|m| m.ccir_id.clone()).collect();
        assert_eq!(ids, ["CCIR-1"]);
    }


}
