//! `mcp-maneuver`: movement and combat-power arithmetic.
//!
//! `evaluate_coa` is where the scene's real output comes from. Not "can this
//! be done" but "how long is it still possible": every course of action
//! carries a latest decision time, and an option whose slack has run out is
//! marked INFEASIBLE rather than quietly ranked last.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::authz::{RoleReq, STAFF_OR_COMMANDER};
use crate::engine::{ToolCtx, ToolOutput, ToolSpec, object_schema};
use crate::error::{OwlError, OwlResult};
use crate::geometry::{Pos, round_km, round_minutes, round_to, travel_minutes};
use crate::power::{Composition, PowerRange, Posture, force_ratio, readiness_multiplier};
use crate::time::ScenarioTime;
use crate::tools::fires;
use crate::tools::j3_ops::{deadline, minutes_to_phase_line, position_compliance};
use crate::world::World;

/// Two positions closer than this are the same place.
const SAME_PLACE_KM: f64 = 0.01;

/// The fields a `draft_coa` (mcp-j3-ops) action needs so that `evaluate_coa`
/// below can later act on it at all -- type-specific presence only, not the
/// laydown/world lookups that follow once evaluate_coa actually runs, since
/// those depend on state that can change between a draft and the COA being
/// sent.
///
/// `draft_coa` calls this at draft time so a COA missing a required field
/// is refused there, by the identity that drafted it, instead of being
/// stored and surfacing as a raw REFUSED/evidence card wherever the newest
/// drafted COA is next re-evaluated (the Recommendation panel, the COA
/// board) -- which is what a withdraw action with no `unit` did on a live
/// transcript, the same way an empty `actions` array and an unknown action
/// type already had. One function so the two tools' idea of "a usable
/// action" cannot drift apart a third time: keep this in step with
/// `evaluate_coa`'s own per-type field access below.
pub fn validate_action_shape(action: &serde_json::Value, i: usize) -> OwlResult<()> {
    let kind = action
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| OwlError::invalid(format!("action {i} has no type")))?;
    match kind {
        "move" => {
            action
                .get("to")
                .ok_or_else(|| OwlError::invalid(format!("move action {i} needs `to`")))?;
            let elements = action
                .get("elements")
                .and_then(|v| v.as_array())
                .filter(|a| !a.is_empty())
                .ok_or_else(|| {
                    OwlError::invalid(format!("move action {i} needs a non-empty `elements`"))
                })?;
            for element in elements {
                element
                    .get("unit")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OwlError::invalid("each element needs a `unit`"))?;
            }
        }
        "withdraw" => {
            action
                .get("unit")
                .and_then(|v| v.as_str())
                .ok_or_else(|| OwlError::invalid(format!("withdraw action {i} needs `unit`")))?;
            action
                .get("to")
                .ok_or_else(|| OwlError::invalid(format!("withdraw action {i} needs `to`")))?;
        }
        "displace" => {
            action
                .get("hva_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| OwlError::invalid(format!("displace action {i} needs `hva_id`")))?;
        }
        "fires" => {
            action
                .get("tai_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| OwlError::invalid(format!("fires action {i} needs `tai_id`")))?;
        }
        other => {
            return Err(OwlError::invalid(format!(
                "unknown action type {other}; expected move, withdraw, displace or fires"
            )));
        }
    }
    Ok(())
}

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "eta",
        description: "Minutes for a track to reach a point, map feature or phase line, from its \
                      dead-reckoned position now. For a phase line, the distance measured along \
                      the track's heading; null if that heading never crosses it.",
        roles: RoleReq::AnyOf(&["maneuver-calc", "staff", "commander"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "track_id": { "type": "string" },
                    "target": { "description": "[x, y] in km, or the id of a map feature or phase line." },
                }),
                &["track_id", "target"],
            )
        },
    },
    ToolSpec {
        name: "time_distance",
        description: "Movement time between two points for a set of vehicle classes, paced by \
                      the slowest class that drives itself. Returns the travel time and the \
                      totals once move preparation or breaking contact is added.",
        roles: RoleReq::ServerOnly,
        schema: || {
            object_schema(
                serde_json::json!({
                    "from": { "description": "[x, y] in km, or a map feature id." },
                    "to": { "description": "[x, y] in km, or a map feature id." },
                    "classes": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                }),
                &["from", "to", "classes"],
            )
        },
    },
    ToolSpec {
        name: "combat_power_ratio",
        description: "Enemy power over friendly effective power, carrying the enemy's count \
                      uncertainty as a range. Below 1.0 favours the defender. Posture defaults \
                      to each unit's current one; pass \"raw\" to ignore posture entirely.",
        roles: RoleReq::ServerOnly,
        schema: || {
            object_schema(
                serde_json::json!({
                    "red_track_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "blue_unit_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "posture": { "type": "string", "enum": ["prepared", "hasty", "moving", "raw"] },
                }),
                &["red_track_ids", "blue_unit_ids"],
            )
        },
    },
    ToolSpec {
        name: "threat_envelope",
        description: "Circle around a track's predicted position: its longest direct-fire range \
                      plus the distance its own staleness could have carried it.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(serde_json::json!({ "track_id": { "type": "string" } }), &["track_id"]),
    },
    ToolSpec {
        name: "evaluate_coa",
        description: "Evaluate a course of action: time needed, latest decision time, force \
                      ratio at the decisive position, what is left at each high-value asset, \
                      HVA exposure, approvals needed and ROE compliance.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || {
            object_schema(
                serde_json::json!({
                    "name": { "type": "string" },
                    "decisive_position": { "description": "[x, y] or a map feature id. Defaults to the destination of the last move or withdrawal." },
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "type": { "type": "string", "enum": ["move", "withdraw", "displace", "fires"] },
                                "elements": {
                                    "type": "array",
                                    "description": "For move: [{unit, classes: {M: 2}}].",
                                    "items": object_schema(
                                        serde_json::json!({
                                            "unit": { "type": "string" },
                                            "classes": { "type": "object", "additionalProperties": { "type": "number" } },
                                        }),
                                        &["unit", "classes"],
                                    ),
                                },
                                "unit": { "type": "string", "description": "For withdraw." },
                                "from": { "description": "For move and withdraw." },
                                "to": { "description": "For move and withdraw." },
                                "posture_on_arrival": { "type": "string", "enum": ["prepared", "hasty", "moving"] },
                                "hva_id": { "type": "string", "description": "For displace." },
                                "tai_id": { "type": "string", "description": "For fires." },
                                "effect": { "type": "string", "enum": fires::EFFECTS },
                            },
                            "required": ["type"],
                        },
                    },
                }),
                &["name", "actions"],
            )
        },
    },
];

pub async fn call(tool: &str, ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    match tool {
        "eta" => eta(ctx),
        "time_distance" => time_distance(ctx),
        "combat_power_ratio" => combat_power_ratio(ctx),
        "threat_envelope" => threat_envelope(ctx),
        "evaluate_coa" => evaluate_coa(ctx),
        other => Err(OwlError::not_found("tool", other)),
    }
}

fn eta(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["track_id", "target"])?;
    let track_id = ctx.str_arg("track_id")?;
    let track = ctx.world.track(track_id)?;
    let raw = ctx
        .arg("target")
        .ok_or_else(|| OwlError::invalid("target is required"))?;

    // A phase line is a line, not a point: the question is when the track
    // crosses it, which only has an answer along its current heading.
    if let Some(id) = raw.as_str()
        && ctx.seed.phase_line(id).is_some()
    {
        let minutes = minutes_to_phase_line(ctx.world, track_id, id)?;
        return Ok(ToolOutput::new(serde_json::json!({
            "track_id": track_id,
            "target": id,
            "target_kind": "phase_line",
            "eta_min": minutes,
            "eta_at": minutes.map(|m| ctx.now.plus_minutes(m)),
            "note": if minutes.is_none() {
                "the track's current heading never crosses this line"
            } else {
                "measured along the track's current heading"
            },
        })));
    }

    let target = ctx.pos_from(raw, "target")?;
    let distance = track.predicted_pos.distance_to(target);
    let minutes = track.eta_minutes_to(target).map(round_minutes);
    Ok(ToolOutput::new(serde_json::json!({
        "track_id": track_id,
        "target": raw,
        "target_pos": <[f64; 2]>::from(target),
        "target_kind": if raw.is_string() { "feature" } else { "point" },
        "from_pos": <[f64; 2]>::from(track.predicted_pos),
        "distance_km": round_km(distance),
        "speed_kmh": track.seed.speed_kmh,
        "eta_min": minutes,
        "eta_at": minutes.map(|m| ctx.now.plus_minutes(m)),
        "track_age_min": round_minutes(track.age_min),
    })))
}

fn time_distance(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["from", "to", "classes"])?;
    let from = ctx.pos_arg("from")?;
    let to = ctx.pos_arg("to")?;
    let classes = ctx.str_list_arg("classes")?;

    for c in &classes {
        if ctx.seed.class(c).is_none() {
            return Err(OwlError::invalid(format!("unknown vehicle class {c}")));
        }
    }
    let composition = Composition::from_counts(&classes.iter().map(|c| (c.clone(), 1.0)).collect());
    let speed = composition.slowest_cross_country_kmh(ctx.seed).ok_or_else(|| {
        OwlError::invalid(
            "none of these classes drives itself cross-country; they move with the element \
             carrying them",
        )
    })?;

    let distance = from.distance_to(to);
    let travel = travel_minutes(distance, speed)
        .ok_or_else(|| OwlError::invalid("the slowest class has no speed"))?;
    let prep = ctx.seed.modifiers.prep_time_min;
    let break_contact = ctx.seed.modifiers.break_contact_min;

    Ok(ToolOutput::new(serde_json::json!({
        "from": <[f64; 2]>::from(from),
        "to": <[f64; 2]>::from(to),
        "distance_km": round_km(distance),
        "classes": classes,
        "pace_set_by_kmh": speed,
        "travel_min": round_minutes(travel),
        "move_total_min": round_minutes(travel + prep),
        "withdraw_total_min": round_minutes(travel + break_contact),
        "prep_time_min": prep,
        "break_contact_min": break_contact,
    })))
}

fn combat_power_ratio(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["red_track_ids", "blue_unit_ids", "posture"])?;
    let red_ids = ctx.str_list_arg("red_track_ids")?;
    let blue_ids = ctx.str_list_arg("blue_unit_ids")?;
    let override_posture = match ctx.opt_str_arg("posture") {
        None => None,
        Some(raw) => Some(
            Posture::parse(raw)
                .ok_or_else(|| OwlError::invalid(format!("unknown posture {raw}")))?,
        ),
    };

    let tracks = ctx.world.tracks_by_id(&red_ids)?;
    let enemy = ctx.world.enemy_power(&tracks);

    let mut friendly_total = 0.0;
    let mut breakdown = Vec::new();
    for id in &blue_ids {
        let b = ctx.world.blue_element(id)?;
        ctx.claims.require_scope(ctx.seed, id)?;
        let posture = override_posture.unwrap_or(b.posture);
        let effective = b.readiness_adjusted_power(ctx.seed) * posture.multiplier(ctx.seed);
        friendly_total += effective;
        breakdown.push(serde_json::json!({
            "unit_id": id,
            "readiness": b.seed.readiness,
            "posture": posture.as_str(),
            "power_readiness_adjusted": round_to(b.readiness_adjusted_power(ctx.seed), 4),
            "power_effective": round_to(effective, 4),
        }));
    }

    let ratio = force_ratio(enemy, friendly_total)
        .ok_or_else(|| OwlError::invalid("friendly effective power is zero"))?;

    Ok(ToolOutput::new(serde_json::json!({
        "red_track_ids": red_ids,
        "blue_unit_ids": blue_ids,
        "posture": override_posture.map(Posture::as_str),
        "enemy_power": { "nominal": enemy.nominal, "range": enemy.range() },
        "friendly_effective_power": round_to(friendly_total, 4),
        "friendly_breakdown": breakdown,
        "ratio": { "nominal": ratio.nominal, "range": ratio.range() },
        "note": "Enemy over friendly. Below 1.0 favours the defender. The range comes from count \
                 uncertainty; do not report the nominal alone.",
    })))
}

fn threat_envelope(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["track_id"])?;
    let track_id = ctx.str_arg("track_id")?;
    let track = ctx.world.track(track_id)?;

    let direct_fire = track.composition.max_direct_fire_range_km(ctx.seed);
    // Staleness widens the circle: an hour-old fix could be an hour's drive
    // away from where the symbol is drawn.
    let uncertainty = track.seed.speed_kmh * (track.age_min / 60.0);
    Ok(ToolOutput::new(serde_json::json!({
        "track_id": track_id,
        "centre": <[f64; 2]>::from(track.predicted_pos),
        "grid": track.predicted_pos.grid(),
        "radius_km": round_km(direct_fire + uncertainty),
        "direct_fire_range_km": round_km(direct_fire),
        "uncertainty_growth_km": round_km(uncertainty),
        "track_age_min": round_minutes(track.age_min),
    })))
}

// ---------------------------------------------------------------- COA model

/// One friendly element in a hypothetical laydown.
#[derive(Debug, Clone)]
struct LaydownElement {
    unit: String,
    pos: Pos,
    posture: Posture,
    readiness: String,
    composition: Composition,
    /// How it got here, for the breakdown.
    role: &'static str,
}

impl LaydownElement {
    fn effective_power(&self, seed: &'static crate::seed::Seed) -> f64 {
        self.composition.power(seed).nominal
            * readiness_multiplier(seed, &self.readiness)
            * self.posture.multiplier(seed)
    }
}

/// The friendly laydown, mutated action by action.
struct Laydown {
    elements: Vec<LaydownElement>,
}

impl Laydown {
    fn initial(world: &World) -> Self {
        Self {
            elements: world
                .blue
                .iter()
                .map(|b| LaydownElement {
                    unit: b.seed.id.clone(),
                    pos: b.seed.pos,
                    posture: b.posture,
                    readiness: b.seed.readiness.clone(),
                    composition: b.composition.clone(),
                    role: "in place",
                })
                .collect(),
        }
    }

    fn power_at(&self, seed: &'static crate::seed::Seed, pos: Pos) -> f64 {
        self.elements
            .iter()
            .filter(|e| e.pos.distance_to(pos) <= SAME_PLACE_KM)
            .map(|e| e.effective_power(seed))
            .sum()
    }

    fn at(&self, pos: Pos) -> Vec<&LaydownElement> {
        self.elements
            .iter()
            .filter(|e| e.pos.distance_to(pos) <= SAME_PLACE_KM)
            .collect()
    }
}

#[derive(Debug, Clone, Serialize)]
struct ActionResult {
    #[serde(rename = "type")]
    kind: String,
    description: String,
    duration_min: f64,
    /// Minutes before the enemy makes this action impossible.
    enemy_time_min: Option<f64>,
    slack_min: Option<f64>,
    feasible: bool,
    latest_decision_time: Option<ScenarioTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<serde_json::Value>,
}

fn evaluate_coa(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["name", "decisive_position", "actions"])?;
    let name = ctx.str_arg("name")?.to_string();
    let actions = ctx
        .arg("actions")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
        .ok_or_else(|| OwlError::invalid("actions must be a non-empty array"))?;

    let world = ctx.world;
    let seed = ctx.seed;
    let tracks: Vec<&crate::world::Track> = world.tracks.iter().collect();
    if tracks.is_empty() {
        return Err(OwlError::invalid(
            "no tracks are released; there is nothing to evaluate a COA against",
        ));
    }

    let mut laydown = Laydown::initial(world);
    let mut results: Vec<ActionResult> = Vec::new();
    let mut approvals: Vec<serde_json::Value> = Vec::new();
    let mut compliance: Vec<serde_json::Value> = Vec::new();
    let mut displaced_hvas: Vec<String> = Vec::new();
    let mut fires_effect: Option<[f64; 2]> = None;
    let mut last_maneuver_to: Option<Pos> = None;
    let mut maneuver_durations: Vec<f64> = Vec::new();

    for (i, action) in actions.iter().enumerate() {
        validate_action_shape(action, i)?;
        let kind = action
            .get("type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| OwlError::invalid(format!("action {i} has no type")))?;

        let result = match kind {
            "move" => {
                let to_raw = action
                    .get("to")
                    .ok_or_else(|| OwlError::invalid(format!("move action {i} needs `to`")))?;
                let to = ctx.pos_from(to_raw, "to")?;
                let elements = action
                    .get("elements")
                    .and_then(|v| v.as_array())
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| {
                        OwlError::invalid(format!("move action {i} needs a non-empty `elements`"))
                    })?;
                let posture = action
                    .get("posture_on_arrival")
                    .and_then(|v| v.as_str())
                    .and_then(Posture::parse)
                    .unwrap_or(Posture::Hasty);

                let mut moved = Composition::default();
                let mut origin = None;
                let mut unit_names = Vec::new();
                for element in elements {
                    let unit = element
                        .get("unit")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| OwlError::invalid("each element needs a `unit`"))?;
                    ctx.claims.require_scope(seed, unit)?;
                    let source = laydown
                        .elements
                        .iter_mut()
                        .find(|e| e.unit == unit && e.role == "in place")
                        .ok_or_else(|| OwlError::not_found("friendly element", unit))?;
                    let classes: BTreeMap<String, f64> = element
                        .get("classes")
                        .and_then(|v| v.as_object())
                        .map(|o| {
                            o.iter()
                                .filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), n)))
                                .collect()
                        })
                        .unwrap_or_default();
                    if classes.is_empty() {
                        return Err(OwlError::invalid(format!(
                            "element {unit} in move action {i} lists no classes"
                        )));
                    }
                    for (class, want) in &classes {
                        let have = source.composition.count_of(class);
                        if *want > have {
                            return Err(OwlError::invalid(format!(
                                "{unit} has {have} x {class}, not {want}"
                            )));
                        }
                    }
                    let detach = Composition::from_counts(&classes);
                    source.composition = source.composition.minus(&detach);
                    origin.get_or_insert((source.pos, source.readiness.clone()));
                    for (class, n) in &detach.counts {
                        *moved.counts.entry(class.clone()).or_insert(0.0) += n;
                    }
                    unit_names.push(unit.to_string());
                }
                let (from_default, readiness) =
                    origin.expect("at least one element, so an origin exists");
                let from = match action.get("from") {
                    Some(raw) => ctx.pos_from(raw, "from")?,
                    None => from_default,
                };

                let distance = from.distance_to(to);
                let speed = moved.slowest_cross_country_kmh(seed).ok_or_else(|| {
                    OwlError::invalid("nothing in this move drives itself cross-country")
                })?;
                let duration = travel_minutes(distance, speed).unwrap_or(f64::INFINITY)
                    + seed.modifiers.prep_time_min;

                laydown.elements.push(LaydownElement {
                    unit: unit_names.join("+"),
                    pos: to,
                    posture,
                    readiness,
                    composition: moved.clone(),
                    role: "arriving",
                });
                last_maneuver_to = Some(to);
                maneuver_durations.push(duration);
                compliance.push(compliance_entry(ctx, "move destination", to));

                let enemy_time = world.minutes_until_enemy_threatens(&tracks, to);
                finish_action(
                    ctx,
                    "move",
                    format!(
                        "{} moves {} km from {} to {}, {} on arrival",
                        unit_names.join(" and "),
                        round_km(distance),
                        from.grid(),
                        to.grid(),
                        posture.as_str()
                    ),
                    duration,
                    enemy_time,
                    Some(serde_json::json!({
                        "distance_km": round_km(distance),
                        "pace_set_by_kmh": speed,
                        "travel_min": round_minutes(duration - seed.modifiers.prep_time_min),
                        "prep_time_min": seed.modifiers.prep_time_min,
                        "classes_moved": moved.counts,
                        "posture_on_arrival": posture.as_str(),
                    })),
                )
            }
            "withdraw" => {
                let unit = action
                    .get("unit")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OwlError::invalid(format!("withdraw action {i} needs `unit`")))?;
                ctx.claims.require_scope(seed, unit)?;
                let to = ctx.pos_from(
                    action.get("to").ok_or_else(|| {
                        OwlError::invalid(format!("withdraw action {i} needs `to`"))
                    })?,
                    "to",
                )?;
                let element = laydown
                    .elements
                    .iter_mut()
                    .find(|e| e.unit == unit && e.role == "in place")
                    .ok_or_else(|| OwlError::not_found("friendly element", unit))?;
                let from = match action.get("from") {
                    Some(raw) => ctx.pos_from(raw, "from")?,
                    None => element.pos,
                };
                let distance = from.distance_to(to);
                let speed = element
                    .composition
                    .slowest_cross_country_kmh(seed)
                    .ok_or_else(|| {
                        OwlError::invalid(format!("{unit} has nothing that drives itself"))
                    })?;
                let duration = travel_minutes(distance, speed).unwrap_or(f64::INFINITY)
                    + seed.modifiers.break_contact_min;

                // A unit that breaks contact arrives in hasty defence: there
                // is no time to prepare a position it is falling back to.
                element.pos = to;
                element.posture = Posture::Hasty;
                element.role = "withdrawn";
                last_maneuver_to = Some(to);
                maneuver_durations.push(duration);
                compliance.push(compliance_entry(ctx, "withdrawal destination", to));

                // The clock on a withdrawal runs against the position being
                // left, not the one being reached.
                let enemy_time = world.minutes_until_enemy_threatens(&tracks, from);
                finish_action(
                    ctx,
                    "withdraw",
                    format!(
                        "{unit} breaks contact at {} and withdraws {} km to {}, hasty defence",
                        from.grid(),
                        round_km(distance),
                        to.grid()
                    ),
                    duration,
                    enemy_time,
                    Some(serde_json::json!({
                        "distance_km": round_km(distance),
                        "pace_set_by_kmh": speed,
                        "travel_min": round_minutes(duration - seed.modifiers.break_contact_min),
                        "break_contact_min": seed.modifiers.break_contact_min,
                        "posture_on_arrival": "hasty_defense",
                    })),
                )
            }
            "displace" => {
                let hva_id = action
                    .get("hva_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OwlError::invalid(format!("displace action {i} needs `hva_id`")))?;
                let hva = seed
                    .hva(hva_id)
                    .ok_or_else(|| OwlError::not_found("high-value asset", hva_id))?;
                let duration = hva.displacement_time_min.ok_or_else(|| {
                    OwlError::invalid(format!("{hva_id} has no displacement time; it cannot move"))
                })?;
                displaced_hvas.push(hva_id.to_string());
                let enemy_time = world.minutes_until_enemy_threatens(&tracks, hva.pos);
                finish_action(
                    ctx,
                    "displace",
                    format!("{hva_id} displaces from {}", hva.pos.grid()),
                    duration,
                    enemy_time,
                    Some(serde_json::json!({
                        "hva_id": hva_id,
                        "displacement_time_min": duration,
                        "priority": hva.priority,
                    })),
                )
            }
            "fires" => {
                let tai_id = action
                    .get("tai_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OwlError::invalid(format!("fires action {i} needs `tai_id`")))?;
                let effect = action.get("effect").and_then(|v| v.as_str()).unwrap_or("attrit");
                let evaluation = fires::evaluate(world, tai_id, effect)?;
                let duration = fires::fires_duration_minutes(&evaluation);
                approvals.push(serde_json::json!({
                    "for": tai_id,
                    "cde_tier": evaluation.cde_tier,
                    "approver": evaluation.approver,
                    "approver_role": evaluation.approver_role,
                    "approval_latency_min": evaluation.approval_latency_min,
                    "clauses": evaluation.clauses,
                }));
                fires_effect = Some(evaluation.enemy_power_after_fires);
                compliance.push(compliance_entry(
                    ctx,
                    "target area",
                    fires::tai_pos(seed, tai_id)?,
                ));
                let enemy_time = Some(evaluation.enemy_arrival_min);
                finish_action(
                    ctx,
                    "fires",
                    format!(
                        "{effect} at {tai_id}, CDE tier {} ({} approval)",
                        evaluation.cde_tier, evaluation.approver
                    ),
                    duration,
                    enemy_time,
                    Some(evaluation.to_payload()),
                )
            }
            other => {
                return Err(OwlError::invalid(format!(
                    "unknown action type {other}; expected move, withdraw, displace or fires"
                )));
            }
        };
        results.push(result);
    }

    // The decisive position is where the fight happens: the destination of
    // the last repositioning, unless the caller names one.
    let decisive = match ctx.arg("decisive_position") {
        Some(raw) => ctx.pos_from(raw, "decisive_position")?,
        None => last_maneuver_to.ok_or_else(|| {
            OwlError::invalid(
                "this COA repositions nothing, so name the decisive_position explicitly",
            )
        })?,
    };

    let enemy = world.enemy_power(&tracks);
    let friendly_at_decisive = laydown.power_at(seed, decisive);
    let ratio = force_ratio(enemy, friendly_at_decisive).ok_or_else(|| {
        OwlError::invalid(format!(
            "no friendly element is at the decisive position {}",
            decisive.grid()
        ))
    })?;

    // Time needed is the time to get the force into position. Supporting
    // actions (an HVA displacing, a fire mission waiting on approval) run on
    // their own clocks and are reported per action.
    let time_needed = maneuver_durations
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let time_needed = if time_needed.is_finite() {
        time_needed
    } else {
        results.iter().map(|r| r.duration_min).fold(0.0, f64::max)
    };

    let min_slack = results
        .iter()
        .filter_map(|r| r.slack_min)
        .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.min(v))));
    let all_feasible = results.iter().all(|r| r.feasible);

    Ok(ToolOutput::new(serde_json::json!({
        "name": name,
        "scenario_now": ctx.now,
        "feasible": all_feasible,
        "time_needed_min": round_minutes(time_needed),
        "latest_decision_time": min_slack.map(|s| deadline(ctx.now, s)),
        "decisive_position": <[f64; 2]>::from(decisive),
        "decisive_position_grid": decisive.grid(),
        "enemy_power": { "nominal": enemy.nominal, "range": enemy.range() },
        "friendly_effective_power_at_decisive": round_to(friendly_at_decisive, 4),
        "ratio_at_decisive_position": { "nominal": ratio.nominal, "range": ratio.range() },
        "ratio_at_decisive_position_after_fires": fires_effect.map(|[lo, hi]| {
            serde_json::json!([
                crate::geometry::round_ratio(lo / friendly_at_decisive),
                crate::geometry::round_ratio(hi / friendly_at_decisive),
            ])
        }),
        "enemy_power_after_fires": fires_effect,
        "forces_at_decisive_position": laydown.at(decisive).iter().map(|e| {
            serde_json::json!({
                "unit": e.unit,
                "role": e.role,
                "readiness": e.readiness,
                "posture": e.posture.as_str(),
                "composition": e.composition.counts,
                "power_effective": round_to(e.effective_power(seed), 4),
            })
        }).collect::<Vec<_>>(),
        "strength_left_at_hvas": hva_coverage(ctx, &laydown, &displaced_hvas),
        "hva_exposure": hva_exposure(ctx, &tracks, &displaced_hvas),
        "actions": results,
        "approvals_needed": approvals,
        "compliance": compliance,
        "note": "Ratios below 1.0 favour the defender. latest_decision_time is the earliest \
                 deadline across all actions, floored to the minute.",
    })))
}

fn finish_action(
    ctx: &ToolCtx<'_>,
    kind: &str,
    description: String,
    duration: f64,
    enemy_time: Option<f64>,
    detail: Option<serde_json::Value>,
) -> ActionResult {
    let slack = enemy_time.map(|e| e - duration);
    ActionResult {
        kind: kind.to_string(),
        description,
        duration_min: round_minutes(duration),
        enemy_time_min: enemy_time.map(round_minutes),
        slack_min: slack.map(round_minutes),
        // No enemy time means nothing is racing this action; it stays viable.
        feasible: slack.is_none_or(|s| s >= 0.0),
        latest_decision_time: slack.map(|s| deadline(ctx.now, s)),
        detail,
    }
}

fn compliance_entry(ctx: &ToolCtx<'_>, what: &str, pos: Pos) -> serde_json::Value {
    let (compliant, findings, clauses) = position_compliance(ctx.seed, pos);
    serde_json::json!({
        "what": what,
        "pos": <[f64; 2]>::from(pos),
        "grid": pos.grid(),
        "compliant": compliant,
        "findings": findings,
        "clauses_violated": clauses,
    })
}

/// What is left covering each high-value asset.
///
/// A unit covers the HVA nearest the battle position it holds. Elements that
/// hold no battle position (the reserve) are counted as uncommitted rather
/// than attached to whichever asset they happen to be near.
fn hva_coverage(
    ctx: &ToolCtx<'_>,
    laydown: &Laydown,
    displaced: &[String],
) -> Vec<serde_json::Value> {
    let seed = ctx.seed;
    let bp_of = |pos: Pos| -> Option<&crate::seed::NamedPoint> {
        seed.operation_graphics
            .battle_positions
            .iter()
            .find(|bp| bp.pos.distance_to(pos) <= SAME_PLACE_KM)
    };

    seed.mission
        .high_value_assets
        .iter()
        .map(|hva| {
            let mut power = 0.0;
            let mut units = Vec::new();
            for element in &laydown.elements {
                let Some(bp) = bp_of(element.pos) else { continue };
                let nearest = seed
                    .mission
                    .high_value_assets
                    .iter()
                    .min_by(|a, b| {
                        bp.pos
                            .distance_to(a.pos)
                            .total_cmp(&bp.pos.distance_to(b.pos))
                    })
                    .map(|h| h.id.as_str());
                if nearest == Some(hva.id.as_str()) {
                    power += element.effective_power(seed);
                    units.push(element.unit.clone());
                }
            }
            serde_json::json!({
                "hva_id": hva.id,
                "priority": hva.priority,
                "covering_units": units,
                "power_effective": round_to(power, 4),
                "displaced": displaced.contains(&hva.id),
            })
        })
        .collect()
}

fn hva_exposure(
    ctx: &ToolCtx<'_>,
    tracks: &[&crate::world::Track],
    displaced: &[String],
) -> Vec<serde_json::Value> {
    ctx.seed
        .mission
        .high_value_assets
        .iter()
        .map(|hva| {
            let eta = ctx.world.earliest_eta(tracks, hva.pos).map(round_minutes);
            serde_json::json!({
                "hva_id": hva.id,
                "priority": hva.priority,
                "enemy_eta_min": eta,
                "enemy_eta_at": eta.map(|m| ctx.now.plus_minutes(m)),
                "displacing": displaced.contains(&hva.id),
                "displacement_time_min": hva.displacement_time_min,
            })
        })
        .collect()
}

/// Enemy power after a fire mission, as `[low, high]`.
pub fn power_after_attrition(power: PowerRange, attrition_pct: [f64; 2]) -> [f64; 2] {
    [
        round_to(power.nominal * (1.0 - attrition_pct[1] / 100.0), 2),
        round_to(power.nominal * (1.0 - attrition_pct[0] / 100.0), 2),
    ]
}
