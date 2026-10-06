//! CCIR matching.
//!
//! The commander's critical information requirements, as rules. SENTINEL runs
//! them locally as a cheap pre-filter so the model is only woken when
//! something actually matches, and `raise_alert` runs them again server-side
//! so a model cannot invent a match.

use crate::geometry::distance_point_to_polygon;
use crate::power::readiness_rank;
use crate::world::World;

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
    [ccir_1(world, unit), ccir_2(world), ccir_3(world, unit)]
        .into_iter()
        .flatten()
        .collect()
}

/// CCIR-1 (PIR): enemy armour of platoon size or larger within 30 km of
/// AREA A.
pub fn ccir_1(world: &World, unit: &str) -> Option<CcirMatch> {
    let area = world.area_for_unit(unit)?;
    let hits: Vec<&crate::world::Track> = world
        .tracks
        .iter()
        .filter(|t| {
            t.composition.count_of("M") + t.composition.count_of("B") >= CCIR1_MIN_ARMOUR
                && distance_point_to_polygon(t.predicted_pos, area) <= CCIR1_RADIUS_KM
        })
        .collect();
    if hits.is_empty() {
        return None;
    }
    let nearest = hits
        .iter()
        .map(|t| distance_point_to_polygon(t.predicted_pos, area))
        .fold(f64::INFINITY, f64::min);
    Some(CcirMatch {
        ccir_id: "CCIR-1".into(),
        track_ids: hits.iter().map(|t| t.id().to_string()).collect(),
        unit_ids: Vec::new(),
        basis: format!(
            "{} track(s) with >= {CCIR1_MIN_ARMOUR:.0} armoured vehicles, nearest {nearest:.1} km from the area of operations",
            hits.len()
        ),
    })
}

/// CCIR-2 (PIR): any hostile track inside NAI-4 (FORD-4).
pub fn ccir_2(world: &World) -> Option<CcirMatch> {
    let nai = world.seed.nai("NAI-4")?;
    let hits: Vec<&crate::world::Track> = world
        .tracks
        .iter()
        .filter(|t| t.predicted_pos.distance_to(nai.pos) <= nai.radius_km)
        .collect();
    if hits.is_empty() {
        return None;
    }
    let nearest = hits
        .iter()
        .map(|t| t.predicted_pos.distance_to(nai.pos))
        .fold(f64::INFINITY, f64::min);
    Some(CcirMatch {
        ccir_id: "CCIR-2".into(),
        track_ids: hits.iter().map(|t| t.id().to_string()).collect(),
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

    #[tokio::test]
    async fn at_0533_the_armour_requirement_fires_on_both_vehicle_tracks() {
        let w = testing::world_at("05:33Z").await;
        let m = ccir_1(&w, "TF-1").unwrap();
        // T-101 has 3 x M, T-102 has 4 x B; T-103 is dismounts only.
        assert_eq!(m.track_ids, ["T-101", "T-102"]);
    }

    #[tokio::test]
    async fn the_ford_requirement_is_quiet_until_the_flank_switch() {
        assert!(ccir_2(&testing::world_at("05:33Z").await).is_none());
        let w = testing::world_with("05:50Z", &["flank"]).await;
        let m = ccir_2(&w).unwrap();
        assert_eq!(m.track_ids, ["T-104"]);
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

    #[tokio::test]
    async fn nothing_matches_before_the_tracks_are_fused() {
        let w = testing::world_at("05:20Z").await;
        assert!(ccir_1(&w, "TF-1").is_none());
        assert!(ccir_2(&w).is_none());
    }
}
