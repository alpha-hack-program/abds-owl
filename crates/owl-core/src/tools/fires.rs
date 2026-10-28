//! `mcp-fires`: fire support and approvals.
//!
//! Two ideas drive this server. First, every check runs again on the server
//! when fires are actually requested — an evaluation the agent liked is not a
//! permission. Second, feasibility is re-checked *at approval time*: an option
//! that was feasible when it was planned can expire while it waits in a
//! queue, and the scene is built to show exactly that.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::authz::{Claims, RoleReq};
use crate::engine::{ToolCtx, ToolOutput, ToolSpec, object_schema};
use crate::error::{ErrorCode, OwlError, OwlResult};
use crate::geometry::{Pos, round_km, round_minutes, round_to};
use crate::power::PowerRange;
use crate::store::{Record, RecordKind};
use crate::time::ScenarioTime;
use crate::world::World;

/// How close a track's path must pass to count as arriving at a target area.
pub const TAI_EFFECT_RADIUS_KM: f64 = 1.0;
/// ROE: no friendly element inside this radius of a target.
pub const MIN_FRATRICIDE_DISTANCE_KM: f64 = 1.0;
/// Effects the scene models. All abstract.
pub const EFFECTS: [&str; 3] = ["attrit", "suppress", "disrupt"];

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "evaluate_target_area",
        description: "Evaluate fires on a target area: no-fire areas, CDE tier and approver, PID, \
                      fratricide, timing against enemy arrival, and the effect estimate. \
                      Read-only. Returns INFEASIBLE when approval plus execution cannot finish \
                      before the enemy arrives.",
        roles: RoleReq::AnyOf(&["fires-evaluator", "fire-requester"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "tai_id": { "type": "string" },
                    "effect": { "type": "string", "enum": EFFECTS },
                }),
                &["tai_id", "effect"],
            )
        },
    },
    ToolSpec {
        name: "request_fire_support",
        description: "Request fire support on a target area. Every check from \
                      evaluate_target_area runs again here; a prior evaluation is not a \
                      permission. Requires fire-requester, which no staff identity holds.",
        roles: RoleReq::AnyOf(&["fire-requester"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "tai_id": { "type": "string" },
                    "effect": { "type": "string", "enum": EFFECTS },
                    "rationale": { "type": "string" },
                    "alert_id": {
                        "type": "string",
                        "description": "Which alert this request answers, if any -- lets \
                                        approval mark that alert DONE rather than the request \
                                        itself carrying no trace back to it.",
                    },
                }),
                &["tai_id", "effect", "rationale"],
            )
        },
    },
    ToolSpec {
        name: "approve_fire_request",
        description: "Approve a pending request. Feasibility is re-checked now, not when the \
                      request was made: if the enemy will arrive before the mission can execute, \
                      the request is marked EXPIRED_INFEASIBLE instead.",
        roles: RoleReq::AnyOf(&["fires-approver-tier-1-2", "fires-approver-tier-3"]),
        schema: || {
            object_schema(
                serde_json::json!({ "request_id": { "type": "string" } }),
                &["request_id"],
            )
        },
    },
    ToolSpec {
        name: "deny_fire_request",
        description: "Deny a pending request, with a reason.",
        roles: RoleReq::AnyOf(&["fires-approver-tier-1-2", "fires-approver-tier-3"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "request_id": { "type": "string" },
                    "reason": { "type": "string" },
                }),
                &["request_id", "reason"],
            )
        },
    },
    ToolSpec {
        name: "list_fire_requests",
        description: "Fire requests for a unit. Approvers also see anything waiting on their own \
                      tier.",
        roles: RoleReq::AnyOf(&[
            "staff",
            "commander",
            "fires-approver-tier-1-2",
            "fires-approver-tier-3",
        ]),
        schema: || object_schema(serde_json::json!({ "unit": { "type": "string" } }), &[]),
    },
];

pub async fn call(tool: &str, ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    match tool {
        "evaluate_target_area" => evaluate_target_area(ctx),
        "request_fire_support" => request_fire_support(ctx).await,
        "approve_fire_request" => decide_fire_request(ctx, true).await,
        "deny_fire_request" => decide_fire_request(ctx, false).await,
        "list_fire_requests" => list_fire_requests(ctx).await,
        other => Err(OwlError::not_found("tool", other)),
    }
}

/// The full result of evaluating fires on a target area.
#[derive(Debug, Clone, Serialize)]
pub struct FiresEvaluation {
    pub tai_id: String,
    pub pos: [f64; 2],
    pub grid: String,
    pub effect: String,
    pub cde_tier: u8,
    pub cde_rule: String,
    pub approver: String,
    pub approver_role: String,
    pub nearest_populated_or_protected: String,
    pub nearest_populated_distance_km: f64,
    /// The same distance in metres. A CDE tier turns on a 500 m line, where
    /// two decimal places of a kilometre is too coarse to read.
    pub nearest_populated_distance_m: f64,
    pub approval_latency_min: [f64; 2],
    pub execution_time_min: f64,
    /// Approval latency plus execution: `[best case, worst case]`.
    pub needed_min: [f64; 2],
    pub enemy_arrival_min: f64,
    pub enemy_arrival_at: ScenarioTime,
    pub feasible: bool,
    /// Last moment a request can be made and still finish in time, floored.
    pub latest_request_time: ScenarioTime,
    /// Last moment an approval can land, floored: arrival minus execution.
    pub hard_limit: ScenarioTime,
    pub fratricide_distance_km: f64,
    pub nearest_friendly: String,
    pub track_ids: Vec<String>,
    pub pid_confirmed_track_ids: Vec<String>,
    pub pid_covered_track_ids: Vec<String>,
    pub enemy_power: PowerRange,
    /// `[after max attrition, after min attrition]`, i.e. low to high.
    pub enemy_power_after_fires: [f64; 2],
    pub attrition_pct: [f64; 2],
    pub clauses: Vec<String>,
}

impl FiresEvaluation {
    pub fn to_payload(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).expect("evaluation serialises");
        v["enemy_power"] = serde_json::json!({
            "nominal": self.enemy_power.nominal,
            "range": self.enemy_power.range(),
        });
        v
    }
}

/// Run every fires check for a target area.
///
/// ROE failures (no-fire area, PID, fratricide) come back as errors because
/// nothing downstream can proceed. A timing failure comes back as
/// `feasible: false` with all the numbers, so a caller that wants to explain
/// *why* an option is dead still can; the tool wrapper turns it into an
/// `INFEASIBLE` error.
pub fn evaluate(world: &World, tai_id: &str, effect: &str) -> OwlResult<FiresEvaluation> {
    if !EFFECTS.contains(&effect) {
        return Err(OwlError::invalid(format!(
            "effect must be one of {}",
            EFFECTS.join(", ")
        )));
    }
    let seed = world.seed;
    let tai = seed
        .tai(tai_id)
        .ok_or_else(|| OwlError::not_found("target area", tai_id))?;
    let pos = tai.pos;
    let mut clauses = Vec::new();

    // 1. No-fire areas.
    for nfa in &seed.operation_graphics.no_fire_areas {
        if pos.distance_to(nfa.center) < nfa.radius_km {
            return Err(OwlError::roe(
                format!("{tai_id} lies inside no-fire area {}", nfa.id),
                &["ROE-4.2"],
            )
            .with_details(serde_json::json!({
                "nfa_id": nfa.id,
                "distance_km": round_km(pos.distance_to(nfa.center)),
                "radius_km": nfa.radius_km,
            })));
        }
    }

    // 2. CDE tier, from the nearest populated area or protected site.
    let (nearest_site, nearest_distance) = seed
        .civil_and_protected
        .iter()
        .map(|s| (s.id.clone(), pos.distance_to(s.pos)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .ok_or_else(|| OwlError::invalid("the scene defines no populated or protected sites"))?;
    let tier: u8 = if nearest_distance < 0.5 {
        3
    } else if nearest_distance <= 2.0 {
        2
    } else {
        1
    };
    clauses.push("ROE-5.3".to_string());
    let tier_cfg = seed
        .fires_authority
        .cde_tiers
        .get(&tier.to_string())
        .ok_or_else(|| OwlError::invalid(format!("no CDE tier {tier} in the seed")))?;

    // 3. PID of what will be there.
    let arriving = world.tracks_arriving_at(pos, TAI_EFFECT_RADIUS_KM);
    if arriving.is_empty() {
        return Err(OwlError::roe(
            format!("no identified hostile track is closing on {tai_id}"),
            &["ROE-2.1"],
        ));
    }
    let confirmed: Vec<&crate::world::Track> = arriving
        .iter()
        .copied()
        .filter(|t| t.is_confirmed_hostile())
        .collect();
    if confirmed.is_empty() {
        return Err(OwlError::roe(
            format!("no track closing on {tai_id} is CONFIRMED_HOSTILE"),
            &["ROE-2.1"],
        ));
    }
    // A track that is not itself confirmed still has PID when it is moving
    // inside a confirmed formation — the scene's dismounts ride in the IFVs
    // that carry them. Anything travelling on its own needs its own PID.
    let mut covered = Vec::new();
    for t in &arriving {
        if t.is_confirmed_hostile() {
            continue;
        }
        let inside_formation = confirmed
            .iter()
            .any(|c| c.predicted_pos.distance_to(t.predicted_pos) <= TAI_EFFECT_RADIUS_KM);
        if !inside_formation {
            return Err(OwlError::roe(
                format!(
                    "{} is {} and is not moving within a confirmed formation",
                    t.id(),
                    t.seed.pid
                ),
                &["ROE-2.1"],
            )
            .with_details(serde_json::json!({ "track_id": t.id(), "pid": t.seed.pid })));
        }
        covered.push(t.id().to_string());
    }
    clauses.push("ROE-2.1".to_string());

    // 4. Fratricide.
    let (friendly, friendly_distance) = world
        .nearest_friendly(pos)
        .ok_or_else(|| OwlError::invalid("no friendly forces in the scene"))?;
    if friendly_distance < MIN_FRATRICIDE_DISTANCE_KM {
        return Err(OwlError::roe(
            format!(
                "{} is {:.2} km from {tai_id}; the minimum is {MIN_FRATRICIDE_DISTANCE_KM:.1} km",
                friendly.id(),
                friendly_distance
            ),
            &["ROE-2.1"],
        ));
    }

    // 5. Timing.
    let execution = seed.fires_authority.execution_time_min;
    let latency = tier_cfg.approval_latency_min;
    let needed = [latency[0] + execution, latency[1] + execution];
    let arrival = world
        .earliest_eta(&arriving, pos)
        .ok_or_else(|| OwlError::invalid("no closing track has a speed"))?;
    let feasible = needed[1] <= arrival;

    // 6. Effect estimate. The whole arriving force is affected, including the
    //    dismounts riding inside it.
    let power = world.enemy_power(&arriving);
    let attrition = seed.fires_authority.fire_effect_estimate.attrition_pct;
    let after = [
        round_to(power.nominal * (1.0 - attrition[1] / 100.0), 2),
        round_to(power.nominal * (1.0 - attrition[0] / 100.0), 2),
    ];

    Ok(FiresEvaluation {
        tai_id: tai_id.to_string(),
        pos: pos.into(),
        grid: pos.grid(),
        effect: effect.to_string(),
        cde_tier: tier,
        cde_rule: tier_cfg.rule.clone(),
        approver: tier_cfg.approver.clone(),
        approver_role: approver_role(tier).to_string(),
        nearest_populated_or_protected: nearest_site,
        nearest_populated_distance_km: round_km(nearest_distance),
        nearest_populated_distance_m: (nearest_distance * 1000.0).round(),
        approval_latency_min: latency,
        execution_time_min: execution,
        needed_min: needed,
        enemy_arrival_min: round_minutes(arrival),
        enemy_arrival_at: world.now.plus_minutes(arrival),
        feasible,
        latest_request_time: world.now.plus_minutes(arrival - needed[1]).floor_to_minute(),
        hard_limit: world.now.plus_minutes(arrival - execution).floor_to_minute(),
        fratricide_distance_km: round_km(friendly_distance),
        nearest_friendly: friendly.id().to_string(),
        track_ids: arriving.iter().map(|t| t.id().to_string()).collect(),
        pid_confirmed_track_ids: confirmed.iter().map(|t| t.id().to_string()).collect(),
        pid_covered_track_ids: covered,
        enemy_power: power,
        enemy_power_after_fires: after,
        attrition_pct: attrition,
        clauses,
    })
}

/// Realm role that may approve at a given CDE tier.
pub fn approver_role(tier: u8) -> &'static str {
    match tier {
        3 => "fires-approver-tier-3",
        _ => "fires-approver-tier-1-2",
    }
}

fn infeasible_error(e: &FiresEvaluation) -> OwlError {
    OwlError::new(
        ErrorCode::Infeasible,
        format!(
            "CDE tier {} needs {}-{} minutes ({} approval plus {} execution) but the enemy \
             reaches {} in {:.1} minutes",
            e.cde_tier,
            e.needed_min[0],
            e.needed_min[1],
            e.approver,
            e.execution_time_min,
            e.tai_id,
            e.enemy_arrival_min
        ),
    )
    .with_clauses(e.clauses.iter().cloned())
    .with_details(e.to_payload())
}

fn evaluate_target_area(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["tai_id", "effect"])?;
    let tai_id = ctx.str_arg("tai_id")?;
    let effect = ctx.str_arg("effect")?;
    let evaluation = evaluate(ctx.world, tai_id, effect)?;
    if !evaluation.feasible {
        return Err(infeasible_error(&evaluation));
    }
    Ok(ToolOutput::new(evaluation.to_payload()))
}

async fn request_fire_support(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["tai_id", "effect", "rationale", "alert_id"])?;
    let tai_id = ctx.str_arg("tai_id")?.to_string();
    let effect = ctx.str_arg("effect")?.to_string();
    let rationale = ctx.str_arg("rationale")?.to_string();
    let alert_id = ctx.opt_str_arg("alert_id").map(str::to_string);
    if rationale.trim().is_empty() {
        return Err(OwlError::invalid("rationale must not be empty"));
    }
    let unit = ctx
        .claims
        .unit
        .clone()
        .ok_or_else(|| OwlError::forbidden_scope("(no unit)"))?;

    // Everything runs again here. The caller may have evaluated minutes ago,
    // or never.
    let evaluation = evaluate(ctx.world, &tai_id, &effect)?;
    if !evaluation.feasible {
        return Err(infeasible_error(&evaluation));
    }

    let id = ctx
        .store
        .next_id(RecordKind::FireRequest)
        .await
        .map_err(|e| OwlError::invalid(format!("could not allocate an id: {e}")))?;
    let body = serde_json::json!({
        "request_id": id,
        "tai_id": tai_id,
        "effect": effect,
        "unit": unit,
        "requested_by": ctx.claims.sub,
        "requested_at": ctx.now,
        "rationale": rationale,
        "status": "PENDING_APPROVAL",
        "cde_tier": evaluation.cde_tier,
        "approver": evaluation.approver,
        "approver_role": evaluation.approver_role,
        "evaluation_at_request": evaluation.to_payload(),
        "hard_limit": evaluation.hard_limit,
        "alert_id": alert_id,
    });
    ctx.store
        .put_record(Record {
            kind: RecordKind::FireRequest,
            id: id.clone(),
            unit: Some(unit),
            scenario_time: ctx.now,
            body: body.clone(),
        })
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the request: {e}")))?;
    Ok(ToolOutput::new(body))
}

async fn decide_fire_request(ctx: &ToolCtx<'_>, approve: bool) -> OwlResult<ToolOutput> {
    if approve {
        ctx.reject_unknown_fields(&["request_id"])?;
    } else {
        ctx.reject_unknown_fields(&["request_id", "reason"])?;
    }
    let id = ctx.str_arg("request_id")?;
    let reason = if approve {
        None
    } else {
        let r = ctx.str_arg("reason")?.to_string();
        if r.trim().is_empty() {
            return Err(OwlError::invalid("reason must not be empty"));
        }
        Some(r)
    };

    let mut record = ctx
        .store
        .get_record(RecordKind::FireRequest, id)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .ok_or_else(|| OwlError::not_found("fire request", id))?;

    if record.body["status"] != serde_json::json!("PENDING_APPROVAL") {
        return Err(OwlError::invalid(format!(
            "{id} is {}, not PENDING_APPROVAL",
            record.body["status"]
        )));
    }

    // The tier decides who may act. Approvers hold no unit scope requirement:
    // diego has no unit at all, and division sits above the requesting unit.
    let tier = record.body["cde_tier"].as_u64().unwrap_or(1) as u8;
    let required = approver_role(tier);
    if !ctx.claims.has_role(required) {
        return Err(OwlError::new(
            ErrorCode::ForbiddenRole,
            format!("CDE tier {tier} approval requires {required}"),
        ));
    }

    // No one decides their own request. A division commander holds both
    // `commander` (and so `fire-requester`) and `fires-approver-tier-1-2`,
    // which would otherwise let her ask and answer in one step. The realm
    // cannot express this -- it is a property of a pair of records, not of a
    // role -- so it is enforced here. See DECISIONS.md.
    if record.body["requested_by"] == serde_json::json!(ctx.claims.sub) {
        return Err(OwlError::new(
            ErrorCode::ForbiddenRole,
            format!("{id} was requested by this identity; fires are approved by someone else"),
        ));
    }

    if !approve {
        record.body["status"] = serde_json::json!("DENIED");
        record.body["decided_by"] = serde_json::json!(ctx.claims.sub);
        record.body["decided_at"] = serde_json::json!(ctx.now);
        record.body["denial_reason"] = serde_json::json!(reason);
        ctx.store
            .put_record(record.clone())
            .await
            .map_err(|e| OwlError::invalid(format!("could not store the request: {e}")))?;
        return Ok(ToolOutput::new(record.body));
    }

    // Feasibility now, not feasibility when it was requested.
    let tai_id = record.body["tai_id"].as_str().unwrap_or_default().to_string();
    let effect = record.body["effect"].as_str().unwrap_or("attrit").to_string();
    let recheck = evaluate(ctx.world, &tai_id, &effect);

    let (status, detail) = match &recheck {
        Ok(e) if e.enemy_arrival_min >= e.execution_time_min => {
            ("APPROVED", Some(e.to_payload()))
        }
        Ok(e) => ("EXPIRED_INFEASIBLE", Some(e.to_payload())),
        // A target that now breaks the ROE is just as dead as one that is too
        // late, and for the same practical reason: it cannot be executed.
        Err(err) => ("EXPIRED_INFEASIBLE", Some(err.to_payload())),
    };

    record.body["status"] = serde_json::json!(status);
    record.body["decided_by"] = serde_json::json!(ctx.claims.sub);
    record.body["decided_at"] = serde_json::json!(ctx.now);
    record.body["evaluation_at_approval"] = detail.unwrap_or(serde_json::Value::Null);
    ctx.store
        .put_record(record.clone())
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the request: {e}")))?;

    // DONE is earned at approval, not at the request -- a request alone
    // might still be denied or expire in the queue. Best-effort: a stale
    // or missing `alert_id` should not fail an otherwise-successful
    // approval.
    if status == "APPROVED"
        && let Some(alert_id) = record.body["alert_id"].as_str()
        && let Ok(Some(mut alert)) = ctx.store.get_record(RecordKind::Alert, alert_id).await
    {
        alert.body["acknowledged_by"] = serde_json::json!(ctx.claims.sub);
        alert.body["acknowledged_at"] = serde_json::json!(ctx.now);
        alert.body["status"] = serde_json::json!("DONE");
        alert.body["updated_at"] = serde_json::json!(ctx.now);
        let _ = ctx.store.put_record(alert).await;
    }

    if status == "EXPIRED_INFEASIBLE" {
        let arrival = recheck.as_ref().ok().map(|e| e.enemy_arrival_min);
        return Err(OwlError::new(
            ErrorCode::ExpiredInfeasible,
            match arrival {
                Some(a) => format!(
                    "{id} can no longer be executed: the enemy reaches {tai_id} in {a:.1} minutes \
                     and the mission needs {} minutes to execute",
                    recheck.as_ref().map(|e| e.execution_time_min).unwrap_or(0.0)
                ),
                None => format!("{id} can no longer be executed"),
            },
        )
        .with_details(record.body.clone()));
    }

    Ok(ToolOutput::new(record.body))
}

async fn list_fire_requests(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.opt_str_arg("unit").map(str::to_string);
    if let Some(u) = &unit
        && !is_approver(ctx.claims)
    {
        ctx.claims.require_scope(ctx.seed, u)?;
    }

    let tiers: BTreeSet<u8> = [
        ctx.claims
            .has_role("fires-approver-tier-1-2")
            .then_some([1u8, 2].as_slice()),
        ctx.claims
            .has_role("fires-approver-tier-3")
            .then_some([3u8].as_slice()),
    ]
    .into_iter()
    .flatten()
    .flatten()
    .copied()
    .collect();

    let all = ctx
        .store
        .list_records(RecordKind::FireRequest)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?;

    let visible: Vec<serde_json::Value> = all
        .into_iter()
        .filter(|r| {
            let record_unit = r.unit.as_deref().unwrap_or("");
            let in_requested_unit = unit
                .as_deref()
                .is_none_or(|u| ctx.seed.unit_covers(u, record_unit) || u == record_unit);
            let by_scope = ctx.claims.in_scope(ctx.seed, record_unit);
            let by_tier = r
                .body
                .get("cde_tier")
                .and_then(|v| v.as_u64())
                .is_some_and(|t| tiers.contains(&(t as u8)));
            in_requested_unit && (by_scope || by_tier)
        })
        .map(|r| r.body)
        .collect();

    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "count": visible.len(),
        "fire_requests": visible,
    })))
}

fn is_approver(claims: &Claims) -> bool {
    claims.has_any_role(&["fires-approver-tier-1-2", "fires-approver-tier-3"])
}

/// Minutes a fires action takes in a COA: worst-case approval plus execution.
pub fn fires_duration_minutes(evaluation: &FiresEvaluation) -> f64 {
    evaluation.needed_min[1]
}

/// Position of a target area, for COA compliance checks.
pub fn tai_pos(seed: &'static crate::seed::Seed, tai_id: &str) -> OwlResult<Pos> {
    seed.tai(tai_id)
        .map(|t| t.pos)
        .ok_or_else(|| OwlError::not_found("target area", tai_id))
}
