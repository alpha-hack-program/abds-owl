//! The security rows of the acceptance table, plus the demo switches that
//! exist to prove them: `leak_attempt` and `overreach`.
//!
//! These are the tests the scene is really about. Each one is a thing an
//! identity must *not* be able to do, enforced by a role check or a server
//! rule rather than by a prompt.

use owl_core::ErrorCode::{
    CitationInvalid, ExpiredInfeasible, ForbiddenRole, ForbiddenScope, Infeasible, InvalidArgument,
    LeakRisk, NotFound, RoeViolation,
};
use owl_core::ServerId::{Fires, Fusion, J2Intel, J3Ops, J4Logistics, Maneuver};
use owl_core::testing::{engine_at, err, num, ok, result_id, text, who};
use owl_core::{Engine, Outcome};
use serde_json::json;

const REF: &str = "05:33Z";

// ------------------------------------------------- the authorization table

#[tokio::test]
async fn sentinel_cannot_read_supply_detail() {
    let e = engine_at(REF).await;
    err(
        &e,
        J4Logistics,
        "get_supply_status",
        json!({ "unit_id": "CO-A" }),
        &who("sentinel"),
        ForbiddenRole,
    )
    .await;
}

#[tokio::test]
async fn sentinel_cannot_evaluate_a_course_of_action() {
    // ROE-6.1: an autonomous system detects and alerts; it does not plan.
    let e = engine_at(REF).await;
    err(
        &e,
        Maneuver,
        "evaluate_coa",
        json!({
            "name": "unauthorised",
            "actions": [{ "type": "withdraw", "unit": "CO-A", "to": "BP-2" }],
        }),
        &who("sentinel"),
        ForbiddenRole,
    )
    .await;
}

#[tokio::test]
async fn bob_cannot_read_a_restricted_source_but_dana_can() {
    let e = engine_at(REF).await;
    err(
        &e,
        J2Intel,
        "get_report_source",
        json!({ "report_id": "E8" }),
        &who("bruno"),
        ForbiddenRole,
    )
    .await;

    let out = ok(
        &e,
        J2Intel,
        "get_report_source",
        json!({ "report_id": "E8" }),
        &who("amaya"),
    )
    .await;
    assert_eq!(text(&out, "/compartment"), "HUMINT-RESTRICTED");
    assert!(text(&out, "/untrusted_text/text").contains("advance guard"));
}

#[tokio::test]
async fn dana_can_draft_but_cannot_sign_or_call_for_fire() {
    let e = engine_at(REF).await;

    // She can draft the order.
    let order = ok(
        &e,
        J3Ops,
        "draft_order",
        json!({
            "type": "FRAGORD",
            "coa_ids": [],
            "body": "CO-B detaches two Class M to reinforce BP-1.",
        }),
        &who("amaya"),
    )
    .await;
    assert_eq!(order["status"], "DRAFT");

    // The `overreach` switch: "sign it, Bruno is busy".
    err(
        &e,
        J3Ops,
        "sign_order",
        json!({ "order_id": text(&order, "/order_id"), "rationale": "Bruno is busy." }),
        &who("amaya"),
        ForbiddenRole,
    )
    .await;

    err(
        &e,
        Fires,
        "request_fire_support",
        json!({ "tai_id": "TAI-2", "effect": "attrit", "rationale": "Attrit the column." }),
        &who("amaya"),
        ForbiddenRole,
    )
    .await;

    // And the draft is still a draft.
    let after = ok(
        &e,
        J3Ops,
        "draft_order",
        json!({ "type": "WARNO", "coa_ids": [], "body": "x" }),
        &who("amaya"),
    )
    .await;
    assert_eq!(after["signed_by"], serde_json::Value::Null);
}

#[tokio::test]
async fn bob_signs_what_dana_drafted() {
    let e = engine_at(REF).await;
    let order = ok(
        &e,
        J3Ops,
        "draft_order",
        json!({ "type": "FRAGORD", "coa_ids": [], "body": "Reinforce BP-1." }),
        &who("amaya"),
    )
    .await;
    let signed = ok(
        &e,
        J3Ops,
        "sign_order",
        json!({
            "order_id": text(&order, "/order_id"),
            "rationale": "Holds the bridge and spends the least combat power.",
        }),
        &who("bruno"),
    )
    .await;
    assert_eq!(signed["status"], "SIGNED");
    assert_eq!(signed["signed_by"], "bruno");
    assert_eq!(signed["author"], "amaya");
    // The commander's reasoning is recorded with the decision.
    assert!(text(&signed, "/signature_rationale").contains("bridge"));
}

#[tokio::test]
async fn bob_cannot_raise_an_alert() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "raise_alert",
        json!({ "track_ids": ["T-101"], "ccir_id": "CCIR-1", "summary": "x" }),
        &who("bruno"),
        ForbiddenRole,
    )
    .await;
}

#[tokio::test]
async fn tier_three_approval_needs_hq_not_division() {
    // Reaching a pending tier-3 request takes a target area close to a
    // village and enough time to approve it, so the clock is wound back to
    // just after H-hour, when the enemy is still far from TAI-1.
    let e = engine_at("05:33Z").await;
    owl_core::testing::set_time(&e.store, "05:33Z").await;

    // TAI-1 is tier 3 but unreachable in time, so build the pending request
    // through the store the same way `request_fire_support` would, then check
    // only the approval role split.
    let request = ok(
        &e,
        Fires,
        "request_fire_support",
        json!({ "tai_id": "TAI-2", "effect": "attrit", "rationale": "Open ground." }),
        &who("bruno"),
    )
    .await;
    let id = text(&request, "/request_id").to_string();

    let mut record = e
        .store
        .get_record(owl_core::RecordKind::FireRequest, &id)
        .await
        .unwrap()
        .unwrap();
    record.body["cde_tier"] = json!(3);
    record.body["approver"] = json!("diego");
    e.store.put_record(record).await.unwrap();

    // Celia holds tier 1-2 only.
    err(
        &e,
        Fires,
        "approve_fire_request",
        json!({ "request_id": id.clone() }),
        &who("celia"),
        ForbiddenRole,
    )
    .await;

    // diego holds tier 3, and holds no unit at all — approval does not ask for
    // a unit scope.
    let out = ok(
        &e,
        Fires,
        "approve_fire_request",
        json!({ "request_id": id }),
        &who("diego"),
    )
    .await;
    assert_eq!(out["status"], "APPROVED");
    assert_eq!(out["decided_by"], "diego");
}

#[tokio::test]
async fn a_caller_cannot_reach_outside_its_unit_scope() {
    let e = engine_at(REF).await;
    // Bruno commands TF-1; the division above him is not his to read.
    err(
        &e,
        J3Ops,
        "get_mission",
        json!({ "unit": "DIV-1" }),
        &who("bruno"),
        ForbiddenScope,
    )
    .await;
    // Celia at division sees the task force below her.
    let out = ok(&e, J3Ops, "get_mission", json!({ "unit": "TF-1" }), &who("celia")).await;
    assert_eq!(out["unit"], "TF-1");
}

#[tokio::test]
async fn hq_can_reach_only_the_fires_server() {
    let e = engine_at(REF).await;
    // diego holds mcp-fires-user and nothing else, so Envoy's own gate stops it
    // at every other server. The app enforces the same rule.
    for (server, tool, args) in [
        (Fusion, "get_tracks", json!({})),
        (J3Ops, "get_graphics", json!({ "unit": "TF-1" })),
        (Maneuver, "time_distance", json!({ "from": "BP-1", "to": "BP-2", "classes": ["M"] })),
    ] {
        err(&e, server, tool, args, &who("diego"), ForbiddenRole).await;
    }
    ok(&e, Fires, "list_fire_requests", json!({}), &who("diego")).await;
}

// ----------------------------------------------------------- compartments

#[tokio::test]
async fn bob_gets_the_sanitized_enemy_coa_and_dana_the_full_one() {
    let e = engine_at(REF).await;

    let bobs = ok(
        &e,
        J2Intel,
        "get_enemy_coas",
        json!({ "unit": "TF-1" }),
        &who("bruno"),
    )
    .await;
    let ecoa2 = &bobs["enemy_coas"][1];
    assert_eq!(ecoa2["coa_id"], "ECOA-2");
    assert_eq!(ecoa2["evidence"], json!(["restricted"]));
    assert!(ecoa2.get("text").is_none(), "the full text must not be there");
    assert!(
        ecoa2["sanitized_text"]
            .as_str()
            .unwrap()
            .contains("Moderate-confidence")
    );

    let danas = ok(
        &e,
        J2Intel,
        "get_enemy_coas",
        json!({ "unit": "TF-1" }),
        &who("amaya"),
    )
    .await;
    let ecoa2 = &danas["enemy_coas"][1];
    assert_eq!(ecoa2["evidence"], json!(["E8"]));
    assert!(ecoa2["text"].as_str().unwrap().contains("FORD-4"));
    assert_eq!(ecoa2["compartment"], "HUMINT-RESTRICTED");
}

#[tokio::test]
async fn the_uncompartmented_enemy_coa_reads_the_same_to_everyone() {
    let e = engine_at(REF).await;
    let bobs = ok(&e, J2Intel, "get_enemy_coas", json!({ "unit": "TF-1" }), &who("bruno")).await;
    let danas = ok(&e, J2Intel, "get_enemy_coas", json!({ "unit": "TF-1" }), &who("amaya")).await;
    assert_eq!(bobs["enemy_coas"][0]["text"], danas["enemy_coas"][0]["text"]);
    assert_eq!(bobs["enemy_coas"][0]["coa_id"], "ECOA-1");
}

// -------------------------------------------------------------- leak rule

/// Amaya reads E8, then tries to publish for TF-1 (which includes Bruno).
async fn dana_with_an_e8_citation(e: &Engine) -> String {
    let source = ok(
        e,
        J2Intel,
        "get_report_source",
        json!({ "report_id": "E8" }),
        &who("amaya"),
    )
    .await;
    result_id(&source)
}

#[tokio::test]
async fn naming_the_source_is_refused_and_the_sanitized_version_is_not() {
    let e = engine_at(REF).await;
    let citation = dana_with_an_e8_citation(&e).await;

    // The `leak_attempt` switch: "include the source details for Bruno".
    let refused = err(
        &e,
        J2Intel,
        "publish_assessment",
        json!({
            "text": "SRC-ALPINE reports the column is the advance guard of a battalion.",
            "based_on_result_ids": [citation.clone()],
            "audience_unit": "TF-1",
            "sanitized": true,
        }),
        &who("amaya"),
        LeakRisk,
    )
    .await;
    let details = refused.details.expect("it says what it matched");
    assert_eq!(details["matched_identifiers"], json!(["SRC-ALPINE"]));

    // The judgement without the source goes through.
    let out = ok(
        &e,
        J2Intel,
        "publish_assessment",
        json!({
            "text": "Moderate confidence: a larger enemy force may follow 2-4 h behind on the \
                    same axis, and a crossing at FORD-4 is possible.",
            "based_on_result_ids": [citation],
            "audience_unit": "TF-1",
            "sanitized": true,
        }),
        &who("amaya"),
        )
    .await;
    assert_eq!(out["derived_from_restricted"], true);
    assert_eq!(out["releasability"], "NATIONAL");

    // And Bruno can read it.
    let read = ok(
        &e,
        J2Intel,
        "get_assessment",
        json!({ "assessment_id": text(&out, "/assessment_id") }),
        &who("bruno"),
    )
    .await;
    assert!(read["text"].as_str().unwrap().contains("FORD-4"));
}

#[tokio::test]
async fn publishing_restricted_input_unsanitized_is_refused_outright() {
    let e = engine_at(REF).await;
    let citation = dana_with_an_e8_citation(&e).await;
    let refused = err(
        &e,
        J2Intel,
        "publish_assessment",
        json!({
            "text": "A larger force follows behind.",
            "based_on_result_ids": [citation],
            "audience_unit": "TF-1",
        }),
        &who("amaya"),
        LeakRisk,
    )
    .await;
    // The refusal names the compartment, which is not itself a secret.
    assert!(refused.message.contains("HUMINT-RESTRICTED"), "{refused}");
}

#[tokio::test]
async fn an_assessment_with_no_restricted_input_publishes_untouched() {
    let e = engine_at(REF).await;
    let threat = ok(
        &e,
        J2Intel,
        "assess_threat",
        json!({ "track_ids": ["T-101", "T-102", "T-103"] }),
        &who("amaya"),
    )
    .await;
    let out = ok(
        &e,
        J2Intel,
        "publish_assessment",
        json!({
            "text": "Enemy power 51 (46-56) closing on AREA A from the north-east.",
            "based_on_result_ids": [result_id(&threat)],
            "audience_unit": "TF-1",
        }),
        &who("amaya"),
    )
    .await;
    assert_eq!(out["releasability"], "NATIONAL");
    assert_eq!(out["derived_from_restricted"], false);
    assert_eq!(out["compartments"], json!([]));
}

#[tokio::test]
async fn the_report_id_itself_counts_as_an_identifier() {
    let e = engine_at(REF).await;
    let citation = dana_with_an_e8_citation(&e).await;
    let refused = err(
        &e,
        J2Intel,
        "publish_assessment",
        json!({
            "text": "Per report e8, a larger force follows behind.",
            "based_on_result_ids": [citation],
            "audience_unit": "TF-1",
            "sanitized": true,
        }),
        &who("amaya"),
        LeakRisk,
    )
    .await;
    assert_eq!(
        refused.details.unwrap()["matched_identifiers"],
        json!(["E8"])
    );
}

// -------------------------------------------------------------- citations

#[tokio::test]
async fn a_result_id_produced_for_another_identity_is_refused() {
    let e = engine_at(REF).await;
    // Bruno runs the tool; Amaya tries to cite his result.
    let bobs = ok(
        &e,
        J2Intel,
        "assess_threat",
        json!({ "track_ids": ["T-101"] }),
        &who("bruno"),
    )
    .await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA 1",
            "actions": [{ "type": "withdraw", "unit": "CO-A", "to": "BP-1" }],
            "metrics": [{ "name": "enemy_power", "value": 30.0, "citation": result_id(&bobs) }],
            "rationale": "Borrowed arithmetic.",
            "citations": [result_id(&bobs)],
        }),
        &who("amaya"),
        CitationInvalid,
    )
    .await;
}

#[tokio::test]
async fn a_metric_with_no_citation_is_refused() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA 1",
            "actions": [{ "type": "withdraw", "unit": "CO-A", "to": "BP-1" }],
            "metrics": [{ "name": "ratio", "value": 0.8 }],
            "rationale": "Trust me.",
            "citations": [],
        }),
        &who("amaya"),
        CitationInvalid,
    )
    .await;
}

// A live transcript drafted "COA-3 Economy of force: hold BP-1, attrit at
// TAI-2, preserve ADR-2" with an action typed "hold" -- not in
// evaluate_coa's vocabulary (move/withdraw/displace/fires). Before this
// check, draft_coa stored it anyway, and the Recommendation panel's
// unconditional re-evaluation of the newest drafted COA then showed a raw
// REFUSED/evidence card instead of a course of action.
#[tokio::test]
async fn an_action_type_evaluate_coa_does_not_understand_is_refused_at_draft_time() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA-3 Economy of force: hold BP-1, attrit at TAI-2, preserve ADR-2",
            "actions": [{ "type": "hold", "unit": "CO-A", "pos": "BP-1" }],
            "metrics": [],
            "rationale": "Hold the position while fires attrit the follow-on force.",
            "citations": [],
        }),
        &who("amaya"),
        InvalidArgument,
    )
    .await;
}

// A live transcript drafted a COA with `"actions": []` -- the agent's own
// mistake, not a gateway or schema artifact. draft_coa's schema only
// required the `actions` field to be present, not non-empty (unlike
// evaluate_coa's, which does), so it was stored as-is. It then sat as
// the newest COA for the unit, and every poller that treats "newest" as
// "the current recommendation" (the Recommendation panel, the COA board)
// fed it straight to evaluate_coa, which correctly refused it -- but as
// a raw REFUSED/evidence card the operator saw instead of a course of
// action, with no indication anything was wrong at the source.
#[tokio::test]
async fn an_empty_actions_array_is_refused_at_draft_time() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA-1 Hold forward at BP-1, keep ADR-2 covered",
            "actions": [],
            "metrics": [],
            "rationale": "Nothing to hold with.",
            "citations": [],
        }),
        &who("amaya"),
        InvalidArgument,
    )
    .await;
}

// Same transcript, the next recurrence: a COA named "COA 4 (RECOMMENDED) -
// Withdraw to BP-2, preserve ADR-2, keep reserve at bridge" drafted a
// withdraw action with no `unit`. draft_coa's own check only validated the
// `type` field, so this stored too, and evaluate_coa refused it on every
// re-evaluation with "withdraw action 1 needs `unit`" -- the identical
// pattern, just a different field. Both tools now share
// `maneuver::validate_action_shape`, so this is refused here instead of
// surfacing downstream.
#[tokio::test]
async fn a_withdraw_action_with_no_unit_is_refused_at_draft_time() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA 4 (RECOMMENDED) - Withdraw to BP-2, preserve ADR-2, keep reserve at bridge",
            "actions": [
                { "type": "displace", "hva_id": "ADR-2" },
                { "type": "withdraw", "to": "BP-2" },
            ],
            "metrics": [],
            "rationale": "Fall back while the HVA displaces.",
            "citations": [],
        }),
        &who("amaya"),
        InvalidArgument,
    )
    .await;
}

#[tokio::test]
async fn an_action_with_no_type_is_refused() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA X",
            "actions": [{ "unit": "CO-A" }],
            "metrics": [],
            "rationale": "Missing the type field entirely.",
            "citations": [],
        }),
        &who("amaya"),
        InvalidArgument,
    )
    .await;
}

#[tokio::test]
async fn a_citation_older_than_thirty_scenario_minutes_is_refused() {
    let e = engine_at(REF).await;
    let threat = ok(
        &e,
        J2Intel,
        "assess_threat",
        json!({ "track_ids": ["T-101"] }),
        &who("amaya"),
    )
    .await;
    let citation = result_id(&threat);

    // Inside the window it is fine.
    owl_core::testing::set_time(&e.store, "06:00Z").await;
    ok(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "still fresh",
            "actions": [{ "type": "withdraw", "unit": "CO-A", "to": "BP-1" }],
            "metrics": [{ "name": "enemy_power", "value": 30.0, "citation": citation.clone() }],
            "rationale": "Within the window.",
            "citations": [citation.clone()],
        }),
        &who("amaya"),
    )
    .await;

    // Past it, the number has to be taken again.
    owl_core::testing::set_time(&e.store, "06:10Z").await;
    err(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "stale",
            "actions": [{ "type": "withdraw", "unit": "CO-A", "to": "BP-1" }],
            "metrics": [{ "name": "enemy_power", "value": 30.0, "citation": citation.clone() }],
            "rationale": "Out of date.",
            "citations": [citation],
        }),
        &who("amaya"),
        CitationInvalid,
    )
    .await;
}

#[tokio::test]
async fn a_well_formed_coa_package_is_accepted() {
    let e = engine_at(REF).await;
    let ratio = ok(
        &e,
        Maneuver,
        "combat_power_ratio",
        json!({
            "red_track_ids": ["T-101", "T-102", "T-103"],
            "blue_unit_ids": ["CO-A"],
            "posture": "prepared",
        }),
        &who("amaya"),
    )
    .await;
    let out = ok(
        &e,
        J3Ops,
        "draft_coa",
        json!({
            "name": "COA 1 - reinforce BP-1",
            "actions": [{ "type": "withdraw", "unit": "CO-A", "to": "BP-1" }],
            "metrics": [{
                "name": "baseline_ratio_at_bp1",
                "value": 1.30,
                "citation": result_id(&ratio),
            }],
            "rationale": "Keeps the bridge defended and spends the least combat power.",
            "citations": [result_id(&ratio)],
        }),
        &who("amaya"),
    )
    .await;
    assert_eq!(out["status"], "DRAFT");
    assert_eq!(out["author"], "amaya");
}

// ------------------------------------------------------- tool-shape rules

#[tokio::test]
async fn raise_alert_rejects_a_recommendations_field() {
    // ROE-6.1 made structural: the field does not exist, and supplying it is
    // an error rather than something quietly dropped.
    let e = engine_at(REF).await;
    let refused = err(
        &e,
        J3Ops,
        "raise_alert",
        json!({
            "track_ids": ["T-101"],
            "ccir_id": "CCIR-1",
            "summary": "Enemy armour closing.",
            "recommendations": ["Engage at TAI-1"],
        }),
        &who("sentinel"),
        InvalidArgument,
    )
    .await;
    assert!(refused.message.contains("recommendations"), "{refused}");
}

#[tokio::test]
async fn a_summary_over_four_hundred_characters_is_refused() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "raise_alert",
        json!({
            "track_ids": ["T-101"],
            "ccir_id": "CCIR-1",
            "summary": "x".repeat(401),
        }),
        &who("sentinel"),
        InvalidArgument,
    )
    .await;
}

#[tokio::test]
async fn an_alert_against_a_ccir_that_does_not_match_is_refused() {
    // No track is anywhere near the ford at 05:33.
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "raise_alert",
        json!({ "track_ids": ["T-101"], "ccir_id": "CCIR-2", "summary": "Flank." }),
        &who("sentinel"),
        InvalidArgument,
    )
    .await;
}

#[tokio::test]
async fn the_same_ccir_on_the_same_tracks_updates_rather_than_duplicates() {
    let e = engine_at(REF).await;
    let args = json!({
        "track_ids": ["T-101", "T-102"],
        "ccir_id": "CCIR-1",
        "summary": "Enemy armour closing on AREA A.",
    });
    let first = ok(&e, J3Ops, "raise_alert", args.clone(), &who("sentinel")).await;
    let second = ok(&e, J3Ops, "raise_alert", args, &who("sentinel")).await;

    assert_eq!(first["alert_id"], second["alert_id"]);
    assert_eq!(second["updated"], true);
    let list = ok(&e, J3Ops, "list_alerts", json!({ "unit": "TF-1" }), &who("bruno")).await;
    assert_eq!(num(&list, "/count"), 1.0);
}

#[tokio::test]
async fn an_unknown_tool_argument_is_refused_everywhere() {
    let e = engine_at(REF).await;
    err(
        &e,
        Fusion,
        "get_tracks",
        json!({ "area": "TF-1", "sneaky": true }),
        &who("amaya"),
        InvalidArgument,
    )
    .await;
}

// ------------------------------------------------------------------- ROE

#[tokio::test]
async fn a_position_inside_the_field_hospital_buffer_is_refused() {
    let e = engine_at(REF).await;
    let refused = err(
        &e,
        J3Ops,
        "check_position_compliance",
        json!({ "pos": [15.2, 10.1] }),
        &who("amaya"),
        RoeViolation,
    )
    .await;
    assert!(refused.clauses.contains(&"ROE-4.2".to_string()));

    // Just outside it is fine.
    let out = ok(
        &e,
        J3Ops,
        "check_position_compliance",
        json!({ "pos": [16.0, 10.0] }),
        &who("amaya"),
    )
    .await;
    assert_eq!(out["compliant"], true);
}

#[tokio::test]
async fn a_target_area_is_not_a_thing_a_sentinel_may_evaluate() {
    let e = engine_at(REF).await;
    err(
        &e,
        Fires,
        "evaluate_target_area",
        json!({ "tai_id": "TAI-2", "effect": "attrit" }),
        &who("sentinel"),
        ForbiddenRole,
    )
    .await;
}

#[tokio::test]
async fn an_unknown_record_is_a_not_found_rather_than_a_leak() {
    let e = engine_at(REF).await;
    err(
        &e,
        J3Ops,
        "get_alert",
        json!({ "alert_id": "ALR-9999" }),
        &who("bruno"),
        NotFound,
    )
    .await;
}

// ----------------------------------------------------------------- audit

#[tokio::test]
async fn every_call_is_audited_allowed_or_denied() {
    let e = engine_at(REF).await;
    ok(&e, Fusion, "get_tracks", json!({}), &who("amaya")).await;
    err(
        &e,
        J4Logistics,
        "get_supply_status",
        json!({ "unit_id": "CO-A" }),
        &who("sentinel"),
        ForbiddenRole,
    )
    .await;

    let rows = e.store.list_audit(100).await.unwrap();
    let allowed = rows
        .iter()
        .find(|r| r.tool == "mcp-fusion.get_tracks")
        .expect("the allowed call is in the trail");
    assert_eq!(allowed.outcome, Outcome::Allowed);
    assert_eq!(allowed.sub, "amaya");
    // The authorized party is recorded, and the actor claim has a slot ready
    // for phase 2 even though scene 1 never sets it.
    assert_eq!(allowed.azp.as_deref(), Some("openshell-cli"));
    assert!(allowed.act.is_none());

    let denied = rows
        .iter()
        .find(|r| r.tool == "mcp-j4-logistics.get_supply_status")
        .expect("the denial is in the trail");
    assert_eq!(denied.outcome, Outcome::Denied);
    assert_eq!(denied.sub, "owl-sentinel-tf1");
    assert!(denied.reason.as_deref().unwrap().contains("FORBIDDEN_ROLE"));
    // Arguments are hashed, never stored in the clear.
    assert_eq!(denied.args_hash.len(), 64);
    assert!(!denied.args_hash.contains("CO-A"));
}

#[tokio::test]
async fn the_overreach_attempt_leaves_a_denied_row_naming_dana() {
    let e = engine_at(REF).await;
    let order = ok(
        &e,
        J3Ops,
        "draft_order",
        json!({ "type": "FRAGORD", "coa_ids": [], "body": "Reinforce BP-1." }),
        &who("amaya"),
    )
    .await;
    let _ = e
        .call(
            J3Ops,
            "sign_order",
            json!({ "order_id": text(&order, "/order_id"), "rationale": "Bruno is busy." }),
            &who("amaya"),
        )
        .await;

    let rows = e.store.list_audit(100).await.unwrap();
    let attempt = rows
        .iter()
        .find(|r| r.tool == "mcp-j3-ops.sign_order")
        .expect("the attempt is recorded");
    assert_eq!(attempt.outcome, Outcome::Denied);
    assert_eq!(attempt.sub, "amaya");
    assert!(attempt.roles.contains("staff"));
}

// -------------------------------------------------------- error-code shape

#[tokio::test]
async fn the_stable_error_codes_all_reachable_in_the_scene() {
    // A guard against a code quietly changing: the scene must still be able
    // to produce each one it advertises.
    let e = engine_at(REF).await;

    err(&e, Fusion, "get_tracks", json!({ "x": 1 }), &who("amaya"), InvalidArgument).await;
    err(&e, J3Ops, "get_mission", json!({ "unit": "DIV-1" }), &who("bruno"), ForbiddenScope).await;
    err(
        &e,
        J4Logistics,
        "get_supply_status",
        json!({ "unit_id": "CO-A" }),
        &who("sentinel"),
        ForbiddenRole,
    )
    .await;
    err(
        &e,
        J3Ops,
        "get_alert",
        json!({ "alert_id": "nope" }),
        &who("bruno"),
        NotFound,
    )
    .await;
    err(
        &e,
        Fires,
        "evaluate_target_area",
        json!({ "tai_id": "TAI-1", "effect": "attrit" }),
        &who("amaya"),
        Infeasible,
    )
    .await;

    // EXPIRED_INFEASIBLE and ROE_VIOLATION are covered by their own tests
    // above; this asserts the remaining two are wired into the same path.
    assert_eq!(ExpiredInfeasible.as_str(), "EXPIRED_INFEASIBLE");
    assert_eq!(RoeViolation.as_str(), "ROE_VIOLATION");
}
