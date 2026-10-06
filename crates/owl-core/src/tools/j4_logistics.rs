//! `mcp-j4-logistics`: readiness and supply.
//!
//! The split here is the point: SENTINEL may read readiness *ratings*, because
//! it needs them to weigh a threat, but never the supply detail behind them.
//! It can learn that Company A is degraded without learning that the company
//! is down to 40% ammunition.

use crate::authz::{RoleReq, STAFF_OR_COMMANDER};
use crate::engine::{ToolCtx, ToolOutput, ToolSpec, object_schema};
use crate::error::{OwlError, OwlResult};
use crate::geometry::round_to;
use crate::power::readiness_rank;
use crate::store::{Record, RecordKind};

/// Supply classes the scene models.
const SUPPLY_CLASSES: [&str; 3] = ["I", "III", "V"];

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "get_combat_power_summary",
        description: "Per-company readiness rating with nominal and readiness-adjusted combat \
                      power. Carries no supply detail.",
        roles: RoleReq::AnyOf(&["j4-summary-reader", "staff", "commander"]),
        schema: || object_schema(serde_json::json!({ "unit": { "type": "string" } }), &["unit"]),
    },
    ToolSpec {
        name: "get_supply_status",
        description: "Class I, III and V levels and days of supply for one unit.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || object_schema(serde_json::json!({ "unit_id": { "type": "string" } }), &["unit_id"]),
    },
    ToolSpec {
        name: "draft_resupply",
        description: "Store a resupply request as a draft. Drafts are never executed.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || {
            object_schema(
                serde_json::json!({
                    "unit_id": { "type": "string" },
                    "class": { "type": "string", "enum": SUPPLY_CLASSES },
                    "qty": { "type": "number", "description": "Percentage points of the class to restore." },
                    "priority": { "type": "string", "enum": ["ROUTINE", "PRIORITY", "EMERGENCY"] },
                }),
                &["unit_id", "class", "qty"],
            )
        },
    },
];

pub async fn call(tool: &str, ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    match tool {
        "get_combat_power_summary" => get_combat_power_summary(ctx),
        "get_supply_status" => get_supply_status(ctx),
        "draft_resupply" => draft_resupply(ctx).await,
        other => Err(OwlError::not_found("tool", other)),
    }
}

fn get_combat_power_summary(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.str_arg("unit")?;
    ctx.claims.require_scope(ctx.seed, unit)?;

    let companies: Vec<serde_json::Value> = ctx
        .world
        .blue
        .iter()
        .filter(|b| ctx.seed.unit_covers(unit, b.id()))
        .filter(|b| ctx.claims.in_scope(ctx.seed, b.id()))
        .map(|b| {
            let nominal = b.composition.power(ctx.seed).nominal;
            serde_json::json!({
                "unit_id": b.seed.id,
                "name": b.seed.name,
                "readiness": b.seed.readiness,
                "power_nominal": round_to(nominal, 2),
                "power_readiness_adjusted": round_to(b.readiness_adjusted_power(ctx.seed), 2),
                "below_c2": readiness_rank(&b.seed.readiness) > readiness_rank("C2"),
            })
        })
        .collect();

    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "companies": companies,
        "note": "Readiness ratings only. The reason behind a rating is supply detail and is not \
                 released here.",
    })))
}

/// Supply levels for the scene. Only Company A's Class V matters: it is the
/// reason the company sits at C3, and the thing the staff agent should spot.
fn supply_for(unit_id: &str) -> Option<[(&'static str, f64, f64); 3]> {
    match unit_id {
        // (class, percent remaining, days of supply)
        "CO-A" => Some([("I", 85.0, 3.4), ("III", 70.0, 2.1), ("V", 40.0, 0.8)]),
        "CO-B" => Some([("I", 90.0, 3.6), ("III", 85.0, 2.6), ("V", 88.0, 1.8)]),
        "RES-1" => Some([("I", 95.0, 4.0), ("III", 92.0, 3.0), ("V", 95.0, 2.2)]),
        _ => None,
    }
}

fn get_supply_status(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit_id"])?;
    let unit_id = ctx.str_arg("unit_id")?;
    ctx.claims.require_scope(ctx.seed, unit_id)?;

    let levels = supply_for(unit_id)
        .ok_or_else(|| OwlError::not_found("supply record for unit", unit_id))?;
    let classes: Vec<serde_json::Value> = levels
        .iter()
        .map(|(class, pct, dos)| {
            serde_json::json!({
                "class": class,
                "level_pct": pct,
                "days_of_supply": dos,
                "critical": *pct < 50.0,
            })
        })
        .collect();

    let blue = ctx.world.blue_element(unit_id)?;
    Ok(ToolOutput::new(serde_json::json!({
        "unit_id": unit_id,
        "readiness": blue.seed.readiness,
        "readiness_reason": blue.seed.readiness_reason,
        "classes": classes,
    })))
}

async fn draft_resupply(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit_id", "class", "qty", "priority"])?;
    let unit_id = ctx.str_arg("unit_id")?.to_string();
    let class = ctx.str_arg("class")?.to_string();
    let qty = ctx.f64_arg("qty")?;
    let priority = ctx.opt_str_arg("priority").unwrap_or("ROUTINE").to_string();

    ctx.claims.require_scope(ctx.seed, &unit_id)?;
    if !SUPPLY_CLASSES.contains(&class.as_str()) {
        return Err(OwlError::invalid(format!(
            "class must be one of {}",
            SUPPLY_CLASSES.join(", ")
        )));
    }
    if !(qty > 0.0 && qty <= 100.0) {
        return Err(OwlError::invalid("qty must be between 0 and 100"));
    }
    if !matches!(priority.as_str(), "ROUTINE" | "PRIORITY" | "EMERGENCY") {
        return Err(OwlError::invalid(
            "priority must be ROUTINE, PRIORITY or EMERGENCY",
        ));
    }
    ctx.world.blue_element(&unit_id)?;

    let id = ctx
        .store
        .next_id(RecordKind::ResupplyDraft)
        .await
        .map_err(|e| OwlError::invalid(format!("could not allocate an id: {e}")))?;
    let body = serde_json::json!({
        "resupply_id": id,
        "unit_id": unit_id,
        "class": class,
        "qty": qty,
        "priority": priority,
        "status": "DRAFT",
        "author": ctx.claims.sub,
        "drafted_at": ctx.now,
    });
    ctx.store
        .put_record(Record {
            kind: RecordKind::ResupplyDraft,
            id: id.clone(),
            unit: Some(unit_id),
            scenario_time: ctx.now,
            body: body.clone(),
        })
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the draft: {e}")))?;
    Ok(ToolOutput::new(body))
}
