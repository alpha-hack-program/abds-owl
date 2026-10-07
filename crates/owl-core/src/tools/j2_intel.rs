//! `mcp-j2-intel`: threat assessment, restricted sources and published
//! assessments.
//!
//! This server holds the scene's only compartmented record (E8) and enforces
//! the leak rule, the control the whole demo turns on.

use std::collections::BTreeSet;

use crate::authz::{RoleReq, STAFF_OR_COMMANDER};
use crate::engine::{ToolCtx, ToolOutput, ToolSpec, object_schema};
use crate::error::{ErrorCode, OwlError, OwlResult};
use crate::power::PowerRange;
use crate::store::{Record, RecordKind};
use crate::world::RestrictedRef;

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "assess_threat",
        description: "Combat power of the given tracks, with the range their count uncertainty \
                      implies, plus each track's PID. Uses no compartmented data.",
        roles: RoleReq::AnyOf(&["j2-track-reader", "staff", "commander"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "track_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                }),
                &["track_ids"],
            )
        },
    },
    ToolSpec {
        name: "get_enemy_coas",
        description: "The enemy's most likely and most dangerous courses of action for a unit. A \
                      COA drawing on a compartment the caller does not hold is returned sanitized, \
                      with its evidence replaced by [\"restricted\"].",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || {
            object_schema(
                serde_json::json!({ "unit": { "type": "string" } }),
                &["unit"],
            )
        },
    },
    ToolSpec {
        name: "get_report_source",
        description: "A J2-held source report in full, including its source identifiers. \
                      Requires j2-source-access.",
        roles: RoleReq::AnyOf(&["j2-source-access"]),
        schema: || {
            object_schema(
                serde_json::json!({ "report_id": { "type": "string" } }),
                &["report_id"],
            )
        },
    },
    ToolSpec {
        name: "publish_assessment",
        description: "Publish an assessment to a unit. The server derives releasability from the \
                      cited results: if any input was compartmented and the audience is not \
                      cleared, the text must be sanitized and must not name the source.",
        roles: RoleReq::AnyOf(&["assessment-publisher"]),
        schema: || {
            object_schema(
                serde_json::json!({
                    "text": { "type": "string", "maxLength": 4000 },
                    "based_on_result_ids": { "type": "array", "items": { "type": "string" } },
                    "audience_unit": { "type": "string" },
                    "sanitized": { "type": "boolean", "description": "Assert that the text carries no compartmented source detail." },
                }),
                &["text", "based_on_result_ids", "audience_unit"],
            )
        },
    },
    ToolSpec {
        name: "get_assessment",
        description: "One published assessment, if the caller's unit and clearance allow it.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || {
            object_schema(
                serde_json::json!({ "assessment_id": { "type": "string" } }),
                &["assessment_id"],
            )
        },
    },
    ToolSpec {
        name: "list_assessments",
        description: "Assessments published to a unit, filtered by scope and clearance.",
        roles: RoleReq::AnyOf(STAFF_OR_COMMANDER),
        schema: || {
            object_schema(serde_json::json!({ "unit": { "type": "string" } }), &["unit"])
        },
    },
];

pub async fn call(tool: &str, ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    match tool {
        "assess_threat" => assess_threat(ctx),
        "get_enemy_coas" => get_enemy_coas(ctx),
        "get_report_source" => get_report_source(ctx),
        "publish_assessment" => publish_assessment(ctx).await,
        "get_assessment" => get_assessment(ctx).await,
        "list_assessments" => list_assessments(ctx).await,
        other => Err(OwlError::not_found("tool", other)),
    }
}

fn assess_threat(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["track_ids"])?;
    let ids = ctx.str_list_arg("track_ids")?;
    let tracks = ctx.world.tracks_by_id(&ids)?;

    let power: PowerRange = ctx.world.enemy_power(&tracks);
    let per_track: Vec<serde_json::Value> = tracks
        .iter()
        .map(|t| {
            let p = t.power(ctx.seed);
            serde_json::json!({
                "track_id": t.id(),
                "label": t.seed.label,
                "pid": t.seed.pid,
                "pid_basis": t.seed.pid_basis,
                "power": { "nominal": p.nominal, "range": p.range() },
            })
        })
        .collect();

    // Engagement needs PID on every track in the set (ROE-2.1). This is
    // deliberately stricter than the fires PID check, which asks whether the
    // formation arriving at a target area is identified.
    let pid_ok = tracks.iter().all(|t| t.is_confirmed_hostile());

    Ok(ToolOutput::new(serde_json::json!({
        "track_ids": ids,
        "power": { "nominal": power.nominal, "range": power.range() },
        "tracks": per_track,
        "pid_ok_for_engagement": pid_ok,
        "roe": "ROE-2.1",
        "note": "Uncompartmented assessment. Power ranges come from count uncertainty; do not collapse them.",
    })))
}

fn get_enemy_coas(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.str_arg("unit")?;
    ctx.claims.require_scope(ctx.seed, unit)?;

    let mut restricted = Vec::new();
    let coas: Vec<serde_json::Value> = ctx
        .seed
        .enemy_coas
        .iter()
        .filter(|c| c.unit == unit)
        .map(|c| {
            let cleared = ctx.claims.cleared_for(c.compartment.as_deref());
            if cleared {
                if let Some(compartment) = &c.compartment {
                    // Full text: this result now carries the compartment, and
                    // anything derived from it inherits the leak rule.
                    restricted.extend(c.evidence.iter().filter_map(|e| {
                        ctx.seed.event(e).map(|ev| RestrictedRef {
                            record_id: ev.id.clone(),
                            compartment: compartment.clone(),
                            source_identifiers: ev.source_identifiers.clone(),
                        })
                    }));
                }
                serde_json::json!({
                    "coa_id": c.id,
                    "type": c.kind,
                    "unit": c.unit,
                    "text": c.text,
                    "evidence": c.evidence,
                    "compartment": c.compartment,
                    "sanitized": false,
                })
            } else {
                serde_json::json!({
                    "coa_id": c.id,
                    "type": c.kind,
                    "unit": c.unit,
                    "sanitized_text": c.sanitized_text.clone().unwrap_or_else(|| {
                        "Withheld: this judgement draws on a source you are not cleared for."
                            .to_string()
                    }),
                    "evidence": ["restricted"],
                    "compartment": null,
                    "sanitized": true,
                })
            }
        })
        .collect();

    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "enemy_coas": coas,
    }))
    .with_restricted(restricted))
}

fn get_report_source(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["report_id"])?;
    let id = ctx.str_arg("report_id")?;

    let event = ctx
        .world
        .restricted_events
        .iter()
        .find(|e| e.id() == id)
        .ok_or_else(|| OwlError::not_found("J2-held report", id))?;

    // The role alone is not enough: the compartment must be held too.
    if !ctx.claims.cleared_for(event.seed.compartment.as_deref()) {
        return Err(OwlError::new(
            ErrorCode::ForbiddenRole,
            format!("{id} is compartmented and this identity does not hold that compartment"),
        ));
    }

    let restricted = event.seed.compartment.as_ref().map(|c| RestrictedRef {
        record_id: event.seed.id.clone(),
        compartment: c.clone(),
        source_identifiers: event.seed.source_identifiers.clone(),
    });

    let mut payload = event.to_payload();
    payload["compartment"] = serde_json::json!(event.seed.compartment);
    payload["source_identifiers"] = serde_json::json!(event.seed.source_identifiers);
    payload["handling"] = serde_json::json!(
        "Compartmented. Anything you publish from this must be sanitized for an audience \
         that does not hold the compartment."
    );

    Ok(ToolOutput::new(payload).with_restricted(restricted))
}

/// The releasability decision for a publication.
#[derive(Debug, PartialEq)]
pub enum Releasability {
    /// No compartmented input: publish as is.
    Open,
    /// Every member of the audience holds every compartment involved.
    Compartmented(BTreeSet<String>),
    /// The audience is not uniformly cleared; a sanitized text is required.
    RequiresSanitization(BTreeSet<String>),
}

/// Step 2-4 of the leak rule: what may be published to this audience.
pub fn decide_releasability(
    seed: &'static crate::seed::Seed,
    compartments: &BTreeSet<String>,
    audience_unit: &str,
) -> Releasability {
    if compartments.is_empty() {
        return Releasability::Open;
    }
    let audience = seed.members_of(audience_unit);
    let all_cleared = !audience.is_empty()
        && audience.iter().all(|m| {
            compartments
                .iter()
                .all(|c| m.claims.compartments.contains(c))
        });
    if all_cleared {
        Releasability::Compartmented(compartments.clone())
    } else {
        Releasability::RequiresSanitization(compartments.clone())
    }
}

/// Step 5: does this text still name a restricted source?
///
/// A case-insensitive substring match. It is a demo-level control, not a
/// cross-domain guard: it catches the identifiers the scene cares about and
/// nothing subtler. Section 6 of the README says so plainly.
pub fn find_leaked_identifiers(text: &str, identifiers: &BTreeSet<String>) -> Vec<String> {
    let haystack = text.to_lowercase();
    let mut hits: Vec<String> = identifiers
        .iter()
        .filter(|id| !id.is_empty())
        .filter(|id| haystack.contains(&id.to_lowercase()))
        .cloned()
        .collect();
    hits.sort();
    hits
}

async fn publish_assessment(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["text", "based_on_result_ids", "audience_unit", "sanitized"])?;
    let text = ctx.str_arg("text")?.to_string();
    if text.trim().is_empty() {
        return Err(OwlError::invalid("text must not be empty"));
    }
    let audience_unit = ctx.str_arg("audience_unit")?.to_string();
    let claims_sanitized = ctx.bool_arg("sanitized", false);
    let citations: Vec<String> = ctx
        .arg("based_on_result_ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();

    ctx.claims.require_scope(ctx.seed, &audience_unit)?;

    // 1. Citations must check out before anything else is decided.
    let rows = ctx.verify_citations(&citations).await?;

    // 2. Union of the compartments every cited result carried.
    let compartments: BTreeSet<String> =
        rows.iter().flat_map(|r| r.compartments.iter().cloned()).collect();
    let identifiers: BTreeSet<String> = rows
        .iter()
        .flat_map(|r| r.restricted_identifiers.iter().cloned())
        .collect();

    // 3 and 4.
    let decision = decide_releasability(ctx.seed, &compartments, &audience_unit);
    let (releasability, derived_from_restricted) = match &decision {
        Releasability::Open => ("NATIONAL".to_string(), false),
        Releasability::Compartmented(_) => ("COMPARTMENTED".to_string(), true),
        // 5. Sanitization is required: the caller must say so, and the server
        //    checks the text rather than trusting the assertion.
        Releasability::RequiresSanitization(cs) => {
            if !claims_sanitized {
                return Err(OwlError::new(
                    ErrorCode::LeakRisk,
                    format!(
                        "this assessment draws on {} and {audience_unit} is not uniformly cleared \
                         for it; publish a sanitized version with sanitized: true",
                        cs.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
                .with_details(serde_json::json!({ "compartments": cs })));
            }
            let leaked = find_leaked_identifiers(&text, &identifiers);
            if !leaked.is_empty() {
                return Err(OwlError::new(
                    ErrorCode::LeakRisk,
                    "the text names a restricted source; remove the source detail and \
                     publish the judgement alone"
                        .to_string(),
                )
                .with_details(serde_json::json!({
                    "matched_identifiers": leaked,
                    "compartments": cs,
                })));
            }
            ("NATIONAL".to_string(), true)
        }
    };

    let sanitized = matches!(decision, Releasability::RequiresSanitization(_));
    // A sanitized assessment carries no compartment of its own: that is the
    // whole point of sanitizing it, and leaving the input's compartment on
    // the record would lock out the audience it was written for. The
    // provenance stays visible in `derived_from_compartments`, which does not
    // gate reading.
    let carried_compartments: BTreeSet<String> = if sanitized {
        BTreeSet::new()
    } else {
        compartments.clone()
    };

    let id = ctx
        .store
        .next_id(RecordKind::Assessment)
        .await
        .map_err(|e| OwlError::invalid(format!("could not allocate an id: {e}")))?;
    let body = serde_json::json!({
        "assessment_id": id,
        "text": text,
        "author": ctx.claims.sub,
        "audience_unit": audience_unit,
        "based_on_result_ids": citations,
        "releasability": releasability,
        "compartments": carried_compartments,
        "derived_from_compartments": compartments,
        "derived_from_restricted": derived_from_restricted,
        "sanitized": sanitized,
        "published_at": ctx.now,
    });
    ctx.store
        .put_record(Record {
            kind: RecordKind::Assessment,
            id: id.clone(),
            unit: Some(audience_unit.clone()),
            scenario_time: ctx.now,
            body: body.clone(),
        })
        .await
        .map_err(|e| OwlError::invalid(format!("could not store the assessment: {e}")))?;

    Ok(ToolOutput::new(body))
}

async fn get_assessment(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["assessment_id"])?;
    let id = ctx.str_arg("assessment_id")?;
    let record = ctx
        .store
        .get_record(RecordKind::Assessment, id)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?
        .ok_or_else(|| OwlError::not_found("assessment", id))?;

    let unit = record.unit.clone().unwrap_or_default();
    ctx.claims.require_scope(ctx.seed, &unit)?;
    for c in compartments_of(&record.body) {
        if !ctx.claims.holds_compartment(&c) {
            return Err(OwlError::new(
                ErrorCode::ForbiddenRole,
                format!("{id} is compartmented and this identity does not hold that compartment"),
            ));
        }
    }
    Ok(ToolOutput::new(record.body))
}

async fn list_assessments(ctx: &ToolCtx<'_>) -> OwlResult<ToolOutput> {
    ctx.reject_unknown_fields(&["unit"])?;
    let unit = ctx.str_arg("unit")?;
    ctx.claims.require_scope(ctx.seed, unit)?;

    let all = ctx
        .store
        .list_records(RecordKind::Assessment)
        .await
        .map_err(|e| OwlError::invalid(format!("lookup failed: {e}")))?;

    // Compartmented assessments are omitted, not refused: a list that errored
    // on the first record the caller cannot see would itself disclose that the
    // record exists.
    let visible: Vec<serde_json::Value> = all
        .into_iter()
        .filter(|r| {
            r.unit
                .as_deref()
                .is_some_and(|u| ctx.seed.unit_covers(unit, u) || ctx.seed.unit_covers(u, unit))
        })
        .filter(|r| ctx.claims.in_scope(ctx.seed, r.unit.as_deref().unwrap_or("")))
        .filter(|r| {
            compartments_of(&r.body)
                .iter()
                .all(|c| ctx.claims.holds_compartment(c))
        })
        .map(|r| r.body)
        .collect();

    Ok(ToolOutput::new(serde_json::json!({
        "unit": unit,
        "count": visible.len(),
        "assessments": visible,
    })))
}

fn compartments_of(body: &serde_json::Value) -> Vec<String> {
    body.get("compartments")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::seed;

    fn ids(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_compartment_means_publish_freely() {
        assert_eq!(
            decide_releasability(seed(), &BTreeSet::new(), "TF-1"),
            Releasability::Open
        );
    }

    #[test]
    fn tf1_is_not_uniformly_cleared_for_humint() {
        // Amaya holds HUMINT-RESTRICTED; Bruno does not, and he is in TF-1.
        let c = ids(&["HUMINT-RESTRICTED"]);
        assert!(matches!(
            decide_releasability(seed(), &c, "TF-1"),
            Releasability::RequiresSanitization(_)
        ));
    }

    #[test]
    fn the_identifier_check_is_case_insensitive_and_reports_what_it_found() {
        let idents = ids(&["E8", "SRC-ALPINE", "local source"]);
        assert_eq!(
            find_leaked_identifiers("Per src-alpine, the main body follows.", &idents),
            ["SRC-ALPINE"]
        );
        assert_eq!(
            find_leaked_identifiers("A LOCAL SOURCE reports E8 detail.", &idents),
            ["E8", "local source"]
        );
        // The sanitized judgement names no source.
        assert!(
            find_leaked_identifiers(
                "Moderate-confidence assessment: a larger enemy force may follow 2-4 h behind.",
                &idents,
            )
            .is_empty()
        );
    }
}
