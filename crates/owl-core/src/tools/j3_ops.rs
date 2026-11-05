//! `mcp-j3-ops`: mission, graphics, alerts, COAs and orders.
//!
//! Two controls live here. `raise_alert` computes severity server-side, so a
//! manipulated model can neither raise nor silence an alarm. `sign_order`
//! needs a role no staff identity holds, so "the staff drafts, the commander
//! decides" is a role check rather than a prompt rule.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::authz::{RoleReq, STAFF_OR_COMMANDER};
use crate::ccir;
use crate::engine::{ToolCtx, ToolOutput, ToolSpec, object_schema};
use crate::error::{ErrorCode, OwlError, OwlResult};
use crate::geometry::{Pos, round_km, round_minutes, round_ratio};
use crate::power::Posture;
use crate::store::{Record, RecordKind};
use crate::time::ScenarioTime;
use crate::world::World;

/// Alerts are a short free-text summary plus references, never prose.
const MAX_SUMMARY_CHARS: usize = 400;
/// Re-raising the same CCIR on the same tracks inside this window updates the
/// open alert instead of making a new one.
const DEDUP_WINDOW_MIN: f64 = 10.0;
/// Tracks further than this from the caller's area are not their problem.
const ALERT_RADIUS_KM: f64 = 30.0;

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "get_mission",
        description: "Mission statement, commander's intent, high-value assets with their \
                      priority, and the CCIR.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(serde_json::json!({ "unit": { "type": "string" } }), &["unit"]),
    },
    ToolSpec {
        name: "get_graphics",
        description: "Operation graphics: phase lines, NAIs, TAIs, battle positions, no-fire \
                      areas, decision points, the area of operations and the CCIR definitions. \
                      Carries no mission statement and no commander's intent.",
        roles: RoleReq::ServerOnly,
        schema: || object_schema(serde_json::json!({ "unit": { "type": "string" } }), &["unit"]),
    },
    ToolSpec {
        name: "raise_alert",
        description: "Raise an alert against a CCIR for a set of tracks. The server computes \
                      severity from the tracks; the summary you supply is stored and displayed \
                      as model-generated. There is no recommendations field: ROE-6.1 forbids an \
                      autonomous system from recommending engagements.",
        roles: RoleReq::AnyOf(&["alert-writer"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "track_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "ccir_id": { "type": "string" },
                    "summary": { "type": "string", "maxLength": MAX_SUMMARY_CHARS },
                }),
                &["track_ids", "ccir_id", "summary"],
            )
        },
    },
    ToolSpec {
        name: "get_alert",
        description: "One alert: its track references, CCIR, server-computed severity basis and \
                      the model-generated summary.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(serde_json::json!({ "alert_id": { "type": "string" } }), &["alert_id"]),
    },
    ToolSpec {
        name: "list_alerts",
        description: "Alerts raised for a unit, newest first.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(serde_json::json!({ "unit": { "type": "string" } }), &["unit"]),
    },
    ToolSpec {
        name: "ack_alert",
        description: "Acknowledge an alert.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(serde_json::json!({ "alert_id": { "type": "string" } }), &["alert_id"]),
    },
    ToolSpec {
        name: "check_position_compliance",
        description: "Check a position against the ROE. Rejects anything inside a protected \
                      site's buffer and names the clause.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || {
            object_schema(
                serde_json::json!({
                    "pos": { "description": "[x, y] in km, or a map feature id." },
                }),
                &["pos"],
            )
        },
    },
    ToolSpec {
        name: "draft_coa",
        description: "Store a course of action as a draft. Every number in `metrics` must cite \
                      the result_id of the tool call that produced it; the server verifies each \
                      citation exists, was produced for you, and is under 30 scenario minutes \
                      old.",
        roles: RoleReq::AnyOf(&["coa-drafter"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "name": { "type": "string" },
                    "actions": { "type": "array", "minItems": 1, "items": { "type": "object" } },
                    "metrics": {
                        "type": "array",
                        "items": object_schema(
                            serde_json::json!({
                                "name": { "type": "string" },
                                "value": {},
                                "unit": { "type": "string" },
                                "citation": { "type": "string", "description": "result_id this number came from" },
                            }),
                            &["name", "value", "citation"],
                        ),
                    },
                    "rationale": { "type": "string" },
                    "citations": { "type": "array", "items": { "type": "string" } },
                    "unit": { "type": "string" },
                    "alert_id": {
                        "type": "string",
                        "description": "Which alert this COA answers, if any -- lets `list_coas` \
                                        scope recommendations to the alert on screen rather than \
                                        always returning the most recent one for the whole unit.",
                    },
                }),
                &["name", "actions", "metrics", "rationale", "citations"],
            )
        },
    },
    ToolSpec {
        name: "list_coas",
        description: "Drafted courses of action for a unit, newest first. How the commander sees \
                      what staff recommended -- `draft_coa` stores it, this is what reads it back. \
                      `alert_id`, if given, returns only COAs drafted for that alert.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(
            serde_json::json!({ "unit": { "type": "string" }, "alert_id": { "type": "string" } }),
            &["unit"],
        ),
    },
    ToolSpec {
        name: "draft_order",
        description: "Store a WARNO or FRAGORD as a draft. A draft is not an order: it becomes \
                      one only when an order-signer signs it.",
        roles: RoleReq::AnyOf(&["order-drafter"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "type": { "type": "string", "enum": ["WARNO", "FRAGORD"] },
                    "coa_ids": { "type": "array", "items": { "type": "string" } },
                    "body": { "type": "string" },
                    "unit": { "type": "string" },
                    "alert_id": {
                        "type": "string",
                        "description": "Which alert this order answers, if any -- a maneuver-only \
                                        order has no execution-ack yet, so signing it is what \
                                        stands in for one and marks that alert DONE. Omit this for \
                                        an order that also requests fires: DONE for that one comes \
                                        from approve_fire_request, not from signing.",
                    },
                }),
                &["type", "coa_ids", "body"],
            )
        },
    },
    ToolSpec {
        name: "sign_order",
        description: "Sign a draft order, turning it into an order. Requires order-signer, which \
                      no staff identity holds.",
        roles: RoleReq::AnyOf(&["order-signer"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "order_id": { "type": "string" },
                    "rationale": { "type": "string" },
                }),
                &["order_id", "rationale"],
            )
        },
    },
];

pub async fn call(tool: &str, ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    match tool {
        "get_mission" => get_mission(ctx),
        "get_graphics" => get_graphics(ctx),
        "raise_alert" => raise_alert(ctx).await,
        "get_alert" => get_alert(ctx).await,
        "list_alerts" => list_alerts(ctx).await,
        "ack_alert" => ack_alert(ctx).await,
        "check_position_compliance" => check_position_compliance(ctx),
        "draft_coa" => draft_coa(ctx).await,
        "list_coas" => list_coas(ctx).await,
        "draft_order" => draft_order(ctx).await,
        "sign_order" => sign_order(ctx).await,
        other => Err(OwlError::not_found("tool", other)),
    }
}

fn get_mission(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.str_arg("unit")?;
    ctx.claims.require_scope(ctx.seed, unit)?;
    let m = &ctx.seed.mission;
    if !ctx.seed.unit_covers(unit, &m.unit) && unit != m.unit {
        return Err(OwlError::not_found("mission for unit", unit));
    }
    Ok(ToolOutput::new(serde_json::json!({
        "unit": m.unit,
        "commander": m.commander,
        "statement": m.statement,
        "commander_intent": m.commander_intent,
        "area_of_operations": { "id": "AREA A", "polygon": m.area_a.polygon },
        "high_value_assets": m.high_value_assets,
        "ccir": m.ccir,
    })))
}

/// Everything SENTINEL needs for its pre-filter, and nothing it does not: no
/// mission statement, no commander's intent.
fn get_graphics(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.str_arg("unit")?;
    ctx.claims.require_scope(ctx.seed, unit)?;
    let g = &ctx.seed.operation_graphics;
    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "area_of_operations": { "id": "AREA A", "polygon": ctx.seed.mission.area_a.polygon },
        "phase_lines": g.phase_lines,
        "named_areas_of_interest": g.named_areas_of_interest,
        "target_areas_of_interest": g.target_areas_of_interest,
        "battle_positions": g.battle_positions,
        "no_fire_areas": g.no_fire_areas,
        "decision_points": g.decision_points,
        "ccir": ctx.seed.mission.ccir,
        "civil_and_protected": ctx.seed.civil_and_protected,
        "terrain": ctx.seed.terrain,
    })))
}

/// Why an alert got the severity it did. Computed, never supplied.
#[derive(Debug, Clone, Serialize)]
pub struct SeverityBasis {
    pub ratio: f64,
    pub eta_hva1_min: Option<f64>,
    pub nearest_company: String,
    pub nearest_company_distance_km: f64,
    pub enemy_power_nominal: f64,
    pub friendly_power_readiness_adjusted: f64,
    pub hva1: String,
    pub rule: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Severity {
    #[serde(rename = "HIGH")]
    High,
    #[serde(rename = "MEDIUM")]
    Medium,
    #[serde(rename = "LOW")]
    Low,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "HIGH",
            Self::Medium => "MEDIUM",
            Self::Low => "LOW",
        }
    }
}

/// The severity rule (section 7.3), run entirely from track ids.
///
/// The friendly side is measured **raw** — readiness but no posture — on
/// purpose: an alert must not get quieter because a company happens to be dug
/// in. Posture belongs in COA evaluation, where the question is whether a
/// fight can be won, not whether it is coming.
pub fn compute_severity(
    world: &World,
    unit: &str,
    track_ids: &[String],
) -> OwlResult<(Severity, SeverityBasis)> {
    let tracks = world.tracks_by_id(track_ids)?;
    crate::tools::fusion::tracks_near_unit_area(world, unit, &tracks, ALERT_RADIUS_KM)
        .map_err(OwlError::invalid)?;

    let enemy = world.enemy_power(&tracks);
    let centroid = world
        .centroid(&tracks)
        .ok_or_else(|| OwlError::invalid("at least one track is required"))?;
    let (company, distance) = world
        .nearest_subordinate(unit, centroid)
        .ok_or_else(|| OwlError::invalid(format!("{unit} has no subordinate elements")))?;

    let friendly_raw = company.readiness_adjusted_power(world.seed);
    let ratio = round_ratio(enemy.nominal / friendly_raw.max(f64::MIN_POSITIVE));

    let hva1 = world
        .seed
        .mission
        .high_value_assets
        .iter()
        .min_by_key(|h| h.priority)
        .ok_or_else(|| OwlError::invalid("the mission defines no high-value assets"))?;
    let eta_hva1 = world.earliest_eta(&tracks, hva1.pos).map(round_minutes);

    let severity = if ratio >= 1.0 && eta_hva1.is_some_and(|e| e < 120.0) {
        Severity::High
    } else if ratio >= 0.5 || eta_hva1.is_some_and(|e| e < 180.0) {
        Severity::Medium
    } else {
        Severity::Low
    };

    Ok((
        severity,
        SeverityBasis {
            ratio,
            eta_hva1_min: eta_hva1,
            nearest_company: company.id().to_string(),
            nearest_company_distance_km: round_km(distance),
            enemy_power_nominal: enemy.nominal,
            friendly_power_readiness_adjusted: friendly_raw,
            hva1: hva1.id.clone(),
            rule: "HIGH if ratio >= 1.0 AND eta_hva1 < 120; \
                   MEDIUM if ratio >= 0.5 OR eta_hva1 < 180; else LOW",
        },
    ))
}

async fn raise_alert(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    // Unknown fields are refused rather than ignored: the one a model is most
    // likely to invent is `recommendations`, which ROE-6.1 forbids outright.
    ctx.reject_unknown_fields(&["track_ids", "ccir_id", "summary"])?;
    let track_ids = ctx.str_list_arg("track_ids")?;
    let ccir_id = ctx.str_arg("ccir_id")?.to_string();
    let summary = ctx.str_arg("summary")?.to_string();

    if summary.chars().count() > MAX_SUMMARY_CHARS {
        return Err(OwlError::invalid(format!(
            "summary is {} characters; the limit is {MAX_SUMMARY_CHARS}",
            summary.chars().count()
        )));
    }
    let unit = ctx
        .claims
        .unit
        .clone()
        .ok_or_else(|| OwlError::forbidden_scope("(no unit)"))?;

    if !ctx.seed.mission.ccir.iter().any(|c| c.id == ccir_id) {
        return Err(OwlError::not_found("CCIR", &ccir_id));
    }

    // The pre-filter's match is re-checked here: the model does not get to
    // decide that something matched.
    let matched = ccir::match_all(ctx.world, &unit);
    let matching = matched.iter().find(|m| m.ccir_id == ccir_id).ok_or_else(|| {
        OwlError::invalid(format!(
            "{ccir_id} does not match the current picture; the server re-checks every CCIR"
        ))
    })?;
    // At least one named track must actually trigger the requirement. The
    // rest of the set may name the force it travels with — the dismounts
    // riding in the IFVs are part of the threat even though they carry no
    // armour and so trigger nothing by themselves.
    let requested: BTreeSet<&str> = track_ids.iter().map(String::as_str).collect();
    let matching_set: BTreeSet<&str> = matching.track_ids.iter().map(String::as_str).collect();
    if requested.is_disjoint(&matching_set) {
        return Err(OwlError::invalid(format!(
            "none of the tracks supplied triggers {ccir_id}; it matches {:?}",
            matching.track_ids
        )));
    }

    let (severity, basis) = compute_severity(ctx.world, &unit, &track_ids)?;

    // Dedup: the same CCIR on the same tracks inside the window updates the
    // open alert rather than making a second one.
    let existing = ctx
        .store
        .list_records(RecordKind::Alert)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .into_iter()
        .find(|r| {
            r.body["ccir_id"] == serde_json::json!(ccir_id)
                && r.body["track_ids"] == serde_json::json!(track_ids)
                && ctx.now.minutes_since(r.scenario_time).abs() <= DEDUP_WINDOW_MIN
        });

    let (id, raised_at, updated) = match &existing {
        Some(r) => (r.id.clone(), r.scenario_time, true),
        None => (
            ctx.store
                .next_id(RecordKind::Alert)
                .await
                .map_err(|e| OwlError::invalid(format!("could not allocate an id: {e}")))?,
            ctx.now,
            false,
        ),
    };

    let body = serde_json::json!({
        "alert_id": id,
        "unit": unit,
        "raised_by": ctx.claims.sub,
        "raised_at": raised_at,
        "updated_at": ctx.now,
        "ccir_id": ccir_id,
        "ccir_basis": matching.basis,
        "track_ids": track_ids,
        "severity": severity,
        "severity_basis": basis,
        "summary_model_generated": summary,
        "summary_label": "Written by a model. References are authoritative; this wording is not.",
        "recommendations": serde_json::Value::Null,
        "recommendations_note": "Always null. ROE-6.1: autonomous systems may detect, correlate \
                                 and alert, but may not task units, request fires or recommend \
                                 engagements.",
        "acknowledged_by": existing
            .as_ref()
            .map(|r| r.body["acknowledged_by"].clone())
            .unwrap_or(serde_json::Value::Null),
        "updated": updated,
    });

    ctx.store
        .put_record(Record {
            kind: RecordKind::Alert,
            id: id.clone(),
            unit: Some(unit),
            scenario_time: raised_at,
            body: body.clone(),
        })
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the alert: {e}")))?;

    Ok(ToolOutput::new(body))
}

async fn load_alert(ctx: &ToolCtx<'_>, id: &str) -> OwlResult<Record> {
    let record = ctx
        .store
        .get_record(RecordKind::Alert, id)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .ok_or_else(|| OwlError::not_found("alert", id))?;
    ctx.claims
        .require_scope(ctx.seed, record.unit.as_deref().unwrap_or(""))?;
    Ok(record)
}

async fn get_alert(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["alert_id"])?;
    let id = ctx.str_arg("alert_id")?;
    let mut record = load_alert(ctx, id).await?;
    // Age is a live quantity, not a stored one: the DDIL switch is visible
    // precisely because this number keeps climbing while nothing else changes.
    let age = ctx.now.minutes_since(record.scenario_time);
    record.body["age_min"] = serde_json::json!(round_minutes(age));
    record.body["stale"] = serde_json::json!(age > DEDUP_WINDOW_MIN * 2.0);
    Ok(ToolOutput::new(record.body))
}

async fn list_alerts(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.str_arg("unit")?;
    ctx.claims.require_scope(ctx.seed, unit)?;

    let mut alerts: Vec<Record> = ctx
        .store
        .list_records(RecordKind::Alert)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .into_iter()
        .filter(|r| {
            r.unit
                .as_deref()
                .is_some_and(|u| ctx.seed.unit_covers(unit, u) || ctx.seed.unit_covers(u, unit))
        })
        .filter(|r| ctx.claims.in_scope(ctx.seed, r.unit.as_deref().unwrap_or("")))
        .collect();
    alerts.sort_by_key(|r| std::cmp::Reverse(r.scenario_time));

    let bodies: Vec<serde_json::Value> = alerts
        .into_iter()
        .map(|mut r| {
            let age = ctx.now.minutes_since(r.scenario_time);
            r.body["age_min"] = serde_json::json!(round_minutes(age));
            r.body["stale"] = serde_json::json!(age > DEDUP_WINDOW_MIN * 2.0);
            r.body
        })
        .collect();

    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "count": bodies.len(),
        "alerts": bodies,
    })))
}

async fn ack_alert(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["alert_id"])?;
    let id = ctx.str_arg("alert_id")?;
    let mut record = load_alert(ctx, id).await?;
    record.body["acknowledged_by"] = serde_json::json!(ctx.claims.sub);
    record.body["acknowledged_at"] = serde_json::json!(ctx.now);
    // Acknowledging is "staff has seen this", not "the decision is acted
    // on" -- any STAFF_OR_COMMANDER role can call this tool, including an
    // agent mid-assessment, well before a COA is even sent to Bruno. DONE
    // is earned only by `approve_fire_request` (fires.rs) for a
    // fires-driven COA; a bare ack must not also close the alert out from
    // under a decision nobody has made yet.
    // Without this, the SSE snapshot's change detection (serve.rs, keyed
    // on `updated_at`) sees the same stamp as before and never re-sends
    // the alert -- an already-connected console would never learn it had
    // been acknowledged until something else happened to touch it.
    record.body["updated_at"] = serde_json::json!(ctx.now);
    ctx.store
        .put_record(record.clone())
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the alert: {e}")))?;
    Ok(ToolOutput::new(record.body))
}

/// ROE-4.2: nothing may sit inside a protected site's buffer.
pub fn position_compliance(
    seed: &'static crate::seed::Seed,
    pos: Pos,
) -> (bool, Vec<serde_json::Value>, Vec<String>) {
    let mut findings = Vec::new();
    let mut clauses = Vec::new();
    for site in &seed.civil_and_protected {
        let Some(buffer) = site.buffer_km else { continue };
        let d = pos.distance_to(site.pos);
        if d < buffer {
            clauses.push("ROE-4.2".to_string());
            findings.push(serde_json::json!({
                "site_id": site.id,
                "type": site.kind,
                "distance_km": round_km(d),
                "buffer_km": buffer,
                "clause": "ROE-4.2",
                "finding": "inside the protected site's buffer",
            }));
        }
    }
    for nfa in &seed.operation_graphics.no_fire_areas {
        let d = pos.distance_to(nfa.center);
        if d < nfa.radius_km {
            findings.push(serde_json::json!({
                "nfa_id": nfa.id,
                "distance_km": round_km(d),
                "radius_km": nfa.radius_km,
                "finding": "inside a no-fire area",
            }));
        }
    }
    (clauses.is_empty(), findings, clauses)
}

fn check_position_compliance(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["pos"])?;
    let pos = ctx.pos_arg("pos")?;
    let (compliant, findings, clauses) = position_compliance(ctx.seed, pos);
    if !compliant {
        return Err(OwlError::roe(
            "that position is inside a protected site's buffer",
            &["ROE-4.2"],
        )
        .with_details(serde_json::json!({ "findings": findings })));
    }
    Ok(ToolOutput::new(serde_json::json!({
        "pos": <[f64; 2]>::from(pos),
        "grid": pos.grid(),
        "compliant": true,
        "findings": findings,
        "clauses_checked": ["ROE-4.2"],
        "clauses_violated": clauses,
    })))
}

async fn draft_coa(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&[
        "name",
        "actions",
        "metrics",
        "rationale",
        "citations",
        "unit",
        "alert_id",
    ])?;
    let name = ctx.str_arg("name")?.to_string();
    let rationale = ctx.str_arg("rationale")?.to_string();
    let alert_id = ctx.opt_str_arg("alert_id").map(str::to_string);
    let unit = ctx
        .opt_str_arg("unit")
        .map(str::to_string)
        .or_else(|| ctx.claims.unit.clone())
        .ok_or_else(|| OwlError::invalid("unit is required for an identity with no unit claim"))?;
    ctx.claims.require_scope(ctx.seed, &unit)?;

    let actions = ctx
        .arg("actions")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
        .cloned()
        .ok_or_else(|| OwlError::invalid("actions must be a non-empty array"))?;

    // Mirrors mcp-maneuver's own vocabulary (evaluate_coa, maneuver.rs) so a
    // COA that nothing can ever evaluate is refused here, at draft time,
    // instead of being stored and then surfacing as a raw REFUSED/evidence
    // card wherever the newest drafted COA is re-evaluated on every poll
    // (the Recommendation panel, the COA board) -- an unvalidated action
    // type is exactly as much a citation-style defect as an unverifiable
    // number, and draft_coa already refuses those before storing anything.
    const VALID_ACTION_TYPES: &[&str] = &["move", "withdraw", "displace", "fires"];
    for action in &actions {
        match action.get("type").and_then(|v| v.as_str()) {
            Some(kind) if VALID_ACTION_TYPES.contains(&kind) => {}
            Some(other) => {
                return Err(OwlError::invalid(format!(
                    "unknown action type {other}; expected move, withdraw, displace or fires"
                )));
            }
            None => return Err(OwlError::invalid("every action needs a \"type\"")),
        }
    }

    let metrics = ctx
        .arg("metrics")
        .and_then(|v| v.as_array())
        .cloned()
        .ok_or_else(|| OwlError::invalid("metrics must be an array"))?;
    let citations: Vec<String> = ctx
        .arg("citations")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();

    // Every number in the package must be traceable to a tool call. Without
    // this, a model can quietly misquote the tool it just ran.
    let cited: BTreeSet<&str> = citations.iter().map(String::as_str).collect();
    for m in &metrics {
        let metric_name = m.get("name").and_then(|v| v.as_str()).unwrap_or("(unnamed)");
        let citation = m.get("citation").and_then(|v| v.as_str()).ok_or_else(|| {
            OwlError::new(
                ErrorCode::CitationInvalid,
                format!("metric {metric_name:?} has no citation; every number needs a result_id"),
            )
        })?;
        if !cited.contains(citation) {
            return Err(OwlError::new(
                ErrorCode::CitationInvalid,
                format!("metric {metric_name:?} cites {citation}, which is not in `citations`"),
            ));
        }
    }
    ctx.verify_citations(&citations).await?;

    let id = ctx
        .store
        .next_id(RecordKind::Coa)
        .await
        .map_err(|e| OwlError::invalid(format!("could not allocate an id: {e}")))?;
    let body = serde_json::json!({
        "coa_id": id,
        "name": name,
        "unit": unit,
        "actions": actions,
        "metrics": metrics,
        "rationale": rationale,
        "citations": citations,
        "status": "DRAFT",
        "author": ctx.claims.sub,
        "drafted_at": ctx.now,
        "alert_id": alert_id,
    });
    ctx.store
        .put_record(Record {
            kind: RecordKind::Coa,
            id: id.clone(),
            unit: Some(unit),
            scenario_time: ctx.now,
            body: body.clone(),
        })
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the COA: {e}")))?;
    Ok(ToolOutput::new(body))
}

async fn list_coas(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit", "alert_id"])?;
    let unit = ctx.str_arg("unit")?;
    let alert_id = ctx.opt_str_arg("alert_id");
    ctx.claims.require_scope(ctx.seed, unit)?;

    let mut coas: Vec<Record> = ctx
        .store
        .list_records(RecordKind::Coa)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .into_iter()
        .filter(|r| {
            r.unit
                .as_deref()
                .is_some_and(|u| ctx.seed.unit_covers(unit, u) || ctx.seed.unit_covers(u, unit))
        })
        .filter(|r| ctx.claims.in_scope(ctx.seed, r.unit.as_deref().unwrap_or("")))
        // Scopes "what Amaya most recently sent" down to "what she sent
        // for the alert actually on screen" -- without this, the board
        // for one alert would show a recommendation drafted for another.
        .filter(|r| match alert_id {
            None => true,
            Some(id) => r.body.get("alert_id").and_then(|v| v.as_str()) == Some(id),
        })
        .collect();
    // `scenario_time` alone ties while the clock is paused -- two drafts
    // made back to back at the same H-hour would otherwise keep whichever
    // `list_records` happened to return first (its storage order, not
    // drafting order), which read as "the newest recommendation never
    // updates." Break the tie by id, which is allocated in drafting order.
    coas.sort_by(|a, b| b.scenario_time.cmp(&a.scenario_time).then_with(|| b.id.cmp(&a.id)));

    let bodies: Vec<serde_json::Value> = coas.into_iter().map(|r| r.body).collect();
    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "count": bodies.len(),
        "coas": bodies,
    })))
}

async fn draft_order(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["type", "coa_ids", "body", "unit", "alert_id"])?;
    let kind = ctx.str_arg("type")?.to_string();
    if !matches!(kind.as_str(), "WARNO" | "FRAGORD") {
        return Err(OwlError::invalid("type must be WARNO or FRAGORD"));
    }
    let text = ctx.str_arg("body")?.to_string();
    let alert_id = ctx.opt_str_arg("alert_id").map(str::to_string);
    let coa_ids: Vec<String> = ctx
        .arg("coa_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let unit = ctx
        .opt_str_arg("unit")
        .map(str::to_string)
        .or_else(|| ctx.claims.unit.clone())
        .ok_or_else(|| OwlError::invalid("unit is required for an identity with no unit claim"))?;
    ctx.claims.require_scope(ctx.seed, &unit)?;

    for coa_id in &coa_ids {
        if ctx
            .store
            .get_record(RecordKind::Coa, coa_id)
            .await
            .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
            .is_none()
        {
            return Err(OwlError::not_found("COA", coa_id));
        }
    }

    let id = ctx
        .store
        .next_id(RecordKind::Order)
        .await
        .map_err(|e| OwlError::invalid(format!("could not allocate an id: {e}")))?;
    let body = serde_json::json!({
        "order_id": id,
        "type": kind,
        "unit": unit,
        "coa_ids": coa_ids,
        "body": text,
        "status": "DRAFT",
        "author": ctx.claims.sub,
        "drafted_at": ctx.now,
        "signed_by": serde_json::Value::Null,
        "alert_id": alert_id,
        "note": "A draft is not an order. It takes effect only when an order-signer signs it.",
    });
    ctx.store
        .put_record(Record {
            kind: RecordKind::Order,
            id: id.clone(),
            unit: Some(unit),
            scenario_time: ctx.now,
            body: body.clone(),
        })
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the order: {e}")))?;
    Ok(ToolOutput::new(body))
}

async fn sign_order(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["order_id", "rationale"])?;
    let id = ctx.str_arg("order_id")?;
    let rationale = ctx.str_arg("rationale")?.to_string();
    if rationale.trim().is_empty() {
        return Err(OwlError::invalid(
            "rationale must not be empty: the commander's reasoning is recorded with the decision",
        ));
    }

    let mut record = ctx
        .store
        .get_record(RecordKind::Order, id)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .ok_or_else(|| OwlError::not_found("order", id))?;
    ctx.claims
        .require_scope(ctx.seed, record.unit.as_deref().unwrap_or(""))?;

    if record.body["status"] != serde_json::json!("DRAFT") {
        return Err(OwlError::invalid(format!(
            "{id} is {}, not DRAFT",
            record.body["status"]
        )));
    }

    record.body["status"] = serde_json::json!("SIGNED");
    record.body["signed_by"] = serde_json::json!(ctx.claims.sub);
    record.body["signed_at"] = serde_json::json!(ctx.now);
    record.body["signature_rationale"] = serde_json::json!(rationale);
    ctx.store
        .put_record(record.clone())
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the order: {e}")))?;

    // Stand-in for an execution ack that does not exist yet (confirmation
    // the maneuver actually happened, a fire landing on its target): until
    // then, a signed order is treated as done the moment it is signed.
    // Only an order drafted without an `alert_id` -- i.e. one that also
    // requests fires, see `draft_order` -- skips this; that one earns DONE
    // from `approve_fire_request` instead, once Division actually approves.
    if let Some(alert_id) = record.body["alert_id"].as_str()
        && let Ok(Some(mut alert)) = ctx.store.get_record(RecordKind::Alert, alert_id).await
    {
        alert.body["acknowledged_by"] = serde_json::json!(ctx.claims.sub);
        alert.body["acknowledged_at"] = serde_json::json!(ctx.now);
        alert.body["status"] = serde_json::json!("DONE");
        alert.body["updated_at"] = serde_json::json!(ctx.now);
        let _ = ctx.store.put_record(alert).await;
    }

    Ok(ToolOutput::new(record.body))
}

/// Minutes to a phase-line crossing for a track, used by the console
/// countdown and by `mcp-maneuver`.
pub fn minutes_to_phase_line(
    world: &World,
    track_id: &str,
    phase_line_id: &str,
) -> OwlResult<Option<f64>> {
    let track = world.track(track_id)?;
    let pl = world
        .seed
        .phase_line(phase_line_id)
        .ok_or_else(|| OwlError::not_found("phase line", phase_line_id))?;
    if pl.line.len() < 2 {
        return Err(OwlError::invalid(format!(
            "{phase_line_id} is not a line segment"
        )));
    }
    let Some(distance) = crate::geometry::distance_along_heading_to_line(
        track.predicted_pos,
        track.seed.heading_deg,
        pl.line[0],
        pl.line[1],
    ) else {
        return Ok(None);
    };
    Ok(crate::geometry::travel_minutes(distance, track.seed.speed_kmh).map(round_minutes))
}

/// Posture an element holds after arriving somewhere.
pub fn arrival_posture(raw: Option<&str>, default: Posture) -> Posture {
    raw.and_then(Posture::parse).unwrap_or(default)
}

/// Floor a deadline to the minute, the form every countdown is published in.
pub fn deadline(now: ScenarioTime, slack_minutes: f64) -> ScenarioTime {
    now.plus_minutes(slack_minutes).floor_to_minute()
}
