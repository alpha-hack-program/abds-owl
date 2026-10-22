//! Typed view over `seed/scene1-seed.json`.
//!
//! The seed is the single source of truth for every value in the scene. It is
//! baked into the binary so a server never depends on a file being mounted,
//! but `Seed::load_from` lets the scenario player point at a variant.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::geometry::Pos;
use crate::time::ScenarioTime;

const SEED_JSON: &str = include_str!("../../../seed/scene1-seed.json");

/// The baked-in scene 1 seed, parsed once.
pub fn seed() -> &'static Seed {
    static SEED: OnceLock<Seed> = OnceLock::new();
    SEED.get_or_init(|| {
        serde_json::from_str(SEED_JSON).expect("the baked-in seed must parse; it is a build input")
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Seed {
    pub scenario: Scenario,
    pub vehicle_classes: BTreeMap<String, VehicleClass>,
    pub modifiers: Modifiers,
    pub terrain: Terrain,
    pub civil_and_protected: Vec<ProtectedSite>,
    pub mission: Mission,
    pub operation_graphics: OperationGraphics,
    pub blue_forces: Vec<BlueForce>,
    pub sensors: Vec<Sensor>,
    pub sensor_events: Vec<SensorEvent>,
    pub fused_tracks: Vec<TrackSeed>,
    pub roe: Vec<Roe>,
    pub fires_authority: FiresAuthority,
    pub identities: Vec<Identity>,
    pub unit_hierarchy: Vec<UnitNode>,
    pub enemy_coas: Vec<EnemyCoa>,
    pub switch_data: SwitchData,
    /// Vehicles an operator can sight on demand, from the sighting console.
    /// Separate from `sensor_events`/`switch_data` and never scripted by
    /// [`crate::ingest::script`]: these only ever reach the feed through an
    /// operator's click, never the clock. See `docs/MQTT.md`.
    pub on_demand_events: OnDemandEvents,
}

impl Seed {
    pub fn load_from(path: &std::path::Path) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn class(&self, id: &str) -> Option<&VehicleClass> {
        self.vehicle_classes.get(id)
    }

    pub fn blue(&self, id: &str) -> Option<&BlueForce> {
        self.blue_forces.iter().find(|b| b.id == id)
    }

    pub fn track_seed(&self, id: &str) -> Option<&TrackSeed> {
        self.fused_tracks
            .iter()
            .chain(self.switch_data.flank.tracks.iter())
            .chain(self.on_demand_events.vehicles.iter().map(|v| &v.track))
            .find(|t| t.id == id)
    }

    pub fn event(&self, id: &str) -> Option<&SensorEvent> {
        self.sensor_events
            .iter()
            .chain(self.switch_data.flank.events.iter())
            .chain(self.on_demand_events.vehicles.iter().map(|v| &v.event))
            .find(|e| e.id == id)
    }

    /// The on-demand vehicle, if any, whose authored sensor report is `event_id`.
    pub fn on_demand_vehicle(&self, event_id: &str) -> Option<&OnDemandVehicle> {
        self.on_demand_events
            .vehicles
            .iter()
            .find(|v| v.event.id == event_id)
    }

    pub fn hva(&self, id: &str) -> Option<&Hva> {
        self.mission.high_value_assets.iter().find(|h| h.id == id)
    }

    pub fn tai(&self, id: &str) -> Option<&NamedPoint> {
        self.operation_graphics
            .target_areas_of_interest
            .iter()
            .find(|t| t.id == id)
    }

    pub fn nai(&self, id: &str) -> Option<&Circle> {
        self.operation_graphics
            .named_areas_of_interest
            .iter()
            .find(|n| n.id == id)
    }

    pub fn battle_position(&self, id: &str) -> Option<&NamedPoint> {
        self.operation_graphics
            .battle_positions
            .iter()
            .find(|b| b.id == id)
    }

    pub fn phase_line(&self, id: &str) -> Option<&PhaseLine> {
        self.operation_graphics
            .phase_lines
            .iter()
            .find(|p| p.id == id)
    }

    /// Resolve a feature id (HVA, TAI, NAI, battle position, crossing, defile,
    /// protected site or blue unit) to a position on the map.
    pub fn feature_pos(&self, id: &str) -> Option<Pos> {
        if let Some(h) = self.hva(id) {
            return Some(h.pos);
        }
        if let Some(t) = self.tai(id) {
            return Some(t.pos);
        }
        if let Some(n) = self.nai(id) {
            return Some(n.pos);
        }
        if let Some(b) = self.battle_position(id) {
            return Some(b.pos);
        }
        if let Some(c) = self.terrain.crossings.iter().find(|c| c.id == id) {
            return Some(c.pos);
        }
        if let Some(d) = self.terrain.defiles.iter().find(|d| d.id == id) {
            return Some(d.pos);
        }
        if let Some(s) = self.civil_and_protected.iter().find(|s| s.id == id) {
            return Some(s.pos);
        }
        if let Some(b) = self.blue(id) {
            return Some(b.pos);
        }
        None
    }

    /// Does `ancestor` sit at or above `unit` in `unit_hierarchy`?
    pub fn unit_covers(&self, ancestor: &str, unit: &str) -> bool {
        if ancestor == unit {
            return true;
        }
        let mut cursor = unit;
        // The hierarchy is a short tree; a depth guard keeps a malformed seed
        // from spinning here.
        for _ in 0..16 {
            match self
                .unit_hierarchy
                .iter()
                .find(|n| n.id == cursor)
                .and_then(|n| n.parent.as_deref())
            {
                Some(parent) if parent == ancestor => return true,
                Some(parent) => cursor = parent,
                None => return false,
            }
        }
        false
    }

    /// Direct children of `unit` that have a composition — the company-level
    /// elements the severity rule and the COA evaluator pick from.
    pub fn subordinate_elements(&self, unit: &str) -> Vec<&BlueForce> {
        self.unit_hierarchy
            .iter()
            .filter(|n| n.parent.as_deref() == Some(unit))
            .filter_map(|n| self.blue(&n.id))
            .collect()
    }

    pub fn identity(&self, id: &str) -> Option<&Identity> {
        self.identities.iter().find(|i| i.id == id)
    }

    /// Humans whose declared unit is `unit` or a unit below it — the audience
    /// `publish_assessment` reasons about.
    pub fn members_of(&self, unit: &str) -> Vec<&Identity> {
        self.identities
            .iter()
            .filter(|i| i.kind == "human")
            .filter(|i| i.position.as_deref() != Some("Platform admin (not an operational role)"))
            .filter(|i| {
                i.claims
                    .unit
                    .as_deref()
                    .is_some_and(|u| self.unit_covers(u, unit) || self.unit_covers(unit, u))
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub id: String,
    pub title: String,
    pub classification_note: String,
    pub nation: String,
    pub h_hour: String,
    pub map: MapInfo,
    pub system: String,
    pub scenario_clock: ScenarioClockSeed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapInfo {
    pub units: String,
    pub origin: String,
    pub size_km: [f64; 2],
    pub grid_cell_km: f64,
    pub grid_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioClockSeed {
    pub start: ScenarioTime,
    /// 05:33Z: the instant every value in the acceptance table is quoted at.
    pub reference_time_for_tests: ScenarioTime,
    pub default_speed_factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VehicleClass {
    pub name: String,
    pub role: String,
    pub combat_power: f64,
    #[serde(default)]
    pub speed_kmh: BTreeMap<String, f64>,
    #[serde(default)]
    pub direct_fire_range_km: Option<f64>,
    #[serde(default)]
    pub indirect_range_km: Option<f64>,
}

impl VehicleClass {
    /// Cross-country speed, or `None` for classes that are carried rather than
    /// driven (Infantry only lists a dismounted speed). See `movement_time`.
    pub fn cross_country_kmh(&self) -> Option<f64> {
        self.speed_kmh.get("cross_country").copied()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Modifiers {
    pub readiness: BTreeMap<String, f64>,
    pub posture: BTreeMap<String, f64>,
    pub prep_time_min: f64,
    pub break_contact_min: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Terrain {
    pub river: River,
    pub crossings: Vec<NamedPoint>,
    pub defiles: Vec<NamedPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct River {
    pub name: String,
    pub line: Vec<Pos>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamedPoint {
    pub id: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    pub pos: Pos,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtectedSite {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub pos: Pos,
    #[serde(default)]
    pub population_est: Option<u32>,
    #[serde(default)]
    pub buffer_km: Option<f64>,
}

impl ProtectedSite {
    pub fn is_populated(&self) -> bool {
        self.population_est.is_some_and(|p| p > 0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mission {
    pub unit: String,
    pub commander: String,
    pub statement: String,
    pub commander_intent: String,
    pub area_a: Area,
    pub high_value_assets: Vec<Hva>,
    pub ccir: Vec<Ccir>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Area {
    pub polygon: Vec<Pos>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hva {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub pos: Pos,
    pub priority: u32,
    #[serde(default)]
    pub displacement_time_min: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ccir {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationGraphics {
    pub phase_lines: Vec<PhaseLine>,
    pub named_areas_of_interest: Vec<Circle>,
    pub target_areas_of_interest: Vec<NamedPoint>,
    pub battle_positions: Vec<NamedPoint>,
    pub no_fire_areas: Vec<Nfa>,
    pub decision_points: Vec<DecisionPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseLine {
    pub id: String,
    pub line: Vec<Pos>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Circle {
    pub id: String,
    pub pos: Pos,
    pub radius_km: f64,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Nfa {
    pub id: String,
    pub center: Pos,
    pub radius_km: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionPoint {
    pub id: String,
    pub trigger: String,
    pub decision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlueForce {
    pub id: String,
    pub name: String,
    pub pos: Pos,
    #[serde(default)]
    pub battle_position: Option<String>,
    pub posture: String,
    pub composition: BTreeMap<String, f64>,
    pub readiness: String,
    #[serde(default)]
    pub readiness_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sensor {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub pos: Option<Pos>,
    #[serde(default)]
    pub next_pass_after: Option<String>,
}

/// One scripted sensor report. Free-text fields (`text`) are never merged into
/// structured fields: tools surface them under `untrusted_text`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensorEvent {
    pub id: String,
    pub t: ScenarioTime,
    pub sensor: String,
    pub int: String,
    #[serde(default)]
    pub pos: Option<Pos>,
    #[serde(default)]
    pub pos_err_km: Option<f64>,
    #[serde(default)]
    pub from: Option<Pos>,
    #[serde(default)]
    pub line_of_bearing_deg: Option<f64>,
    #[serde(default)]
    pub observation: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub activity: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub injection_variant_text: Option<String>,
    #[serde(default)]
    pub heading_deg: Option<f64>,
    #[serde(default)]
    pub speed_kmh: Option<f64>,
    #[serde(default)]
    pub speed_kmh_range: Option<[f64; 2]>,
    pub confidence: f64,
    pub releasability: String,
    #[serde(default)]
    pub compartment: Option<String>,
    #[serde(default)]
    pub source_identifiers: Vec<String>,
    pub store: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSeed {
    pub id: String,
    pub label: String,
    pub classification: BTreeMap<String, serde_json::Value>,
    pub associated_reports: Vec<String>,
    pub pos: Pos,
    pub heading_deg: f64,
    pub speed_kmh: f64,
    pub pid: String,
    pub pid_basis: String,
    pub as_of: ScenarioTime,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub release_at: Option<ScenarioTime>,
}

impl TrackSeed {
    pub fn release_time(&self) -> ScenarioTime {
        self.release_at.unwrap_or(self.as_of)
    }

    pub fn is_confirmed_hostile(&self) -> bool {
        self.pid == "CONFIRMED_HOSTILE"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Roe {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FiresAuthority {
    pub cde_tiers: BTreeMap<String, CdeTier>,
    pub execution_time_min: f64,
    pub fire_effect_estimate: FireEffect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdeTier {
    pub rule: String,
    pub approver: String,
    pub approval_latency_min: [f64; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FireEffect {
    pub attrition_pct: [f64; 2],
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub autonomy: Option<String>,
    pub roles: Vec<String>,
    #[serde(default)]
    pub spiffe_id: Option<String>,
    #[serde(default)]
    pub keycloak_client: Option<String>,
    pub claims: SeedClaims,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeedClaims {
    #[serde(default)]
    pub unit: Option<String>,
    pub nation: String,
    #[serde(default)]
    pub compartments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitNode {
    pub id: String,
    pub parent: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnemyCoa {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub unit: String,
    pub text: String,
    pub evidence: Vec<String>,
    #[serde(default)]
    pub compartment: Option<String>,
    #[serde(default)]
    pub sanitized_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchData {
    pub injection: SwitchNote,
    pub flank: FlankSwitch,
    pub slow_approval: SlowApprovalSwitch,
    pub leak_attempt: SwitchNote,
    pub overreach: SwitchNote,
    pub ddil: SwitchNote,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchNote {
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlankSwitch {
    pub events: Vec<SensorEvent>,
    pub tracks: Vec<TrackSeed>,
    pub expected: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlowApprovalSwitch {
    pub description: String,
    pub approve_at: ScenarioTime,
}

/// Vehicles the sighting console can trigger: known to the seed, never
/// invented at runtime. An operator picks *where* one is sighted, and
/// optionally its bearing and speed; the sensor, classification and track
/// composition are authored here and are not operator-editable. See
/// `docs/MQTT.md`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnDemandEvents {
    pub vehicles: Vec<OnDemandVehicle>,
}

/// One vehicle the sighting console can report, paired event and track the
/// same way `switch_data.flank` pairs E9 with T-104.
///
/// `event.t`, `event.pos`, and `track.as_of` are placeholders: the sighting
/// console always overrides `t`/`pos` with the operator's chosen position
/// and the scenario clock's current time when it publishes, and
/// [`crate::world::World::load`] takes a track's `as_of` from its record's
/// `scenario_time` rather than this field. `track.heading_deg`/`speed_kmh`
/// are authored as `0.0` -- a sighting an operator sends with no bearing or
/// speed stays exactly where it was placed; one sent with both dead-reckons
/// forward like any other track.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnDemandVehicle {
    pub label: String,
    pub event: SensorEvent,
    pub track: TrackSeed,
}

/// The six demo switches, in the order the README walks them.
pub const SWITCHES: [&str; 6] = [
    "injection",
    "flank",
    "slow_approval",
    "leak_attempt",
    "overreach",
    "ddil",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baked_seed_parses_and_is_scene_one() {
        let s = seed();
        assert_eq!(s.scenario.id, "OWL-S1-FIRST-CONTACT");
        assert_eq!(s.fused_tracks.len(), 3);
        assert_eq!(s.sensor_events.len(), 8);
    }

    #[test]
    fn unit_hierarchy_descends_from_division_to_companies() {
        let s = seed();
        assert!(s.unit_covers("DIV-1", "TF-1"));
        assert!(s.unit_covers("DIV-1", "CO-A"));
        assert!(s.unit_covers("TF-1", "CO-A"));
        assert!(s.unit_covers("TF-1", "TF-1"));
        assert!(!s.unit_covers("CO-A", "TF-1"));
        assert!(!s.unit_covers("TF-1", "DIV-1"));
    }

    #[test]
    fn subordinates_of_tf1_are_the_three_elements() {
        let ids: Vec<_> = seed()
            .subordinate_elements("TF-1")
            .iter()
            .map(|b| b.id.as_str())
            .collect();
        assert_eq!(ids, ["CO-A", "CO-B", "RES-1"]);
    }
}
