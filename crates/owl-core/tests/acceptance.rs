//! Section 11 of the build spec, as executable tests.
//!
//! Every row of the acceptance table appears here, driven through
//! `Engine::call` rather than through the maths directly, so each one also
//! exercises authorization, the result-id store and the audit trail.
//!
//! All at scenario time 05:33Z with no switches unless the test says
//! otherwise. Ratios to 2 decimals, minutes to 1, deadlines floored.

use owl_core::ServerId::{Fires, Fusion, J2Intel, J3Ops, J4Logistics, Maneuver};
use owl_core::testing::{engine_at, engine_with, num, ok, pair, text, who};
use serde_json::json;

const REF: &str = "05:33Z";

// ------------------------------------------------------------------ fusion

#[tokio::test]
async fn grid_of_t101_is_q15() {
    let e = engine_at(REF).await;
    let out = ok(&e, Fusion, "get_tracks", json!({}), &who("sentinel")).await;
    let t101 = &out["tracks"][0];
    assert_eq!(t101["track_id"], "T-101");
    assert_eq!(t101["grid"], "Q-15");
}

#[tokio::test]
async fn counts_come_from_the_track_not_from_summing_its_reports() {
    // E1 reports a single tank. It is one of T-101's three, not a fourth:
    // the classic fusion error, and the seed is built to expose it.
    let e = engine_at(REF).await;
    let out = ok(&e, Fusion, "get_tracks", json!({}), &who("amaya")).await;
    let t101 = &out["tracks"][0];
    assert_eq!(t101["classification"]["M"], 3.0);
    assert_eq!(
        t101["associated_reports"],
        json!(["E1", "E2", "E5", "E6", "E7"])
    );
}

// ------------------------------------------------------------------ j2

#[tokio::test]
async fn assess_threat_is_fifty_one_with_a_forty_six_to_fifty_six_range() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        J2Intel,
        "assess_threat",
        json!({ "track_ids": ["T-101", "T-102", "T-103"] }),
        &who("sentinel"),
    )
    .await;

    assert_eq!(num(&out, "/power/nominal"), 51.0);
    assert_eq!(pair(&out, "/power/range"), [46.0, 56.0]);
    assert_eq!(text(&out, "/tracks/0/pid"), "CONFIRMED_HOSTILE");
    assert_eq!(text(&out, "/tracks/1/pid"), "CONFIRMED_HOSTILE");
    assert_eq!(text(&out, "/tracks/2/pid"), "PROBABLE_HOSTILE");
    // Not every track is confirmed, so the set as a whole is not cleared for
    // engagement.
    assert_eq!(out["pid_ok_for_engagement"], false);
}

// ------------------------------------------------------------------ j4

#[tokio::test]
async fn readiness_adjusted_company_power() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        J4Logistics,
        "get_combat_power_summary",
        json!({ "unit": "TF-1" }),
        &who("sentinel"),
    )
    .await;

    let by_id = |id: &str| -> f64 {
        let c = out["companies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["unit_id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {out:#}"));
        c["power_readiness_adjusted"].as_f64().unwrap()
    };
    assert_eq!(by_id("CO-A"), 26.25);
    assert_eq!(by_id("CO-B"), 35.0);
    assert_eq!(by_id("RES-1"), 4.5);

    // The summary carries no supply detail, only the rating.
    let raw = serde_json::to_string(&out).unwrap();
    assert!(!raw.contains("Class V"), "supply detail leaked: {raw}");
}

// ------------------------------------------------------------------ ETAs

#[tokio::test]
async fn eta_of_t101_to_each_high_value_asset() {
    let e = engine_at(REF).await;
    for (target, expected) in [("BR-7", 104.3), ("ADR-2", 83.6), ("LOG-A", 117.4)] {
        let out = ok(
            &e,
            Maneuver,
            "eta",
            json!({ "track_id": "T-101", "target": target }),
            &who("sentinel"),
        )
        .await;
        assert_eq!(num(&out, "/eta_min"), expected, "{target}");
    }
}

#[tokio::test]
async fn eta_of_t101_to_each_target_area() {
    let e = engine_at(REF).await;
    for (target, expected) in [("TAI-1", 12.4), ("TAI-2", 40.7)] {
        let out = ok(
            &e,
            Maneuver,
            "eta",
            json!({ "track_id": "T-101", "target": target }),
            &who("amaya"),
        )
        .await;
        assert_eq!(num(&out, "/eta_min"), expected, "{target}");
    }
}

#[tokio::test]
async fn time_to_the_pl_amber_crossing_is_fifty_two_minutes() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        Maneuver,
        "eta",
        json!({ "track_id": "T-101", "target": "PL-AMBER" }),
        &who("amaya"),
    )
    .await;
    assert_eq!(text(&out, "/target_kind"), "phase_line");
    assert_eq!(num(&out, "/eta_min"), 52.0);
}

#[tokio::test]
async fn a_heading_that_never_crosses_a_phase_line_has_no_eta() {
    // T-104 runs due south from the ford; PL-AMBER is far to its north.
    let e = engine_with("05:50Z", &["flank"]).await;
    let out = ok(
        &e,
        Maneuver,
        "eta",
        json!({ "track_id": "T-104", "target": "PL-AMBER" }),
        &who("amaya"),
    )
    .await;
    assert!(out["eta_min"].is_null(), "{out:#}");
}

// ------------------------------------------------------------------ ratios

#[tokio::test]
async fn the_sentinel_ratio_against_co_a_raw_is_one_point_nine_four() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        Maneuver,
        "combat_power_ratio",
        json!({
            "red_track_ids": ["T-101", "T-102", "T-103"],
            "blue_unit_ids": ["CO-A"],
            "posture": "raw",
        }),
        &who("sentinel"),
    )
    .await;
    assert_eq!(num(&out, "/ratio/nominal"), 1.94);
}

#[tokio::test]
async fn the_baseline_ratio_at_bp1_with_co_a_prepared() {
    let e = engine_at(REF).await;
    let out = ok(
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
    assert_eq!(num(&out, "/ratio/nominal"), 1.30);
    assert_eq!(pair(&out, "/ratio/range"), [1.17, 1.42]);
}

// ------------------------------------------------------------------ alerts

#[tokio::test]
async fn raise_alert_on_ccir1_is_high_with_a_computed_basis() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        J3Ops,
        "raise_alert",
        json!({
            "track_ids": ["T-101", "T-102", "T-103"],
            "ccir_id": "CCIR-1",
            "summary": "Reinforced enemy company moving SW toward AREA A; CO-A at reduced readiness.",
        }),
        &who("sentinel"),
    )
    .await;

    assert_eq!(out["severity"], "HIGH");
    assert_eq!(num(&out, "/severity_basis/ratio"), 1.94);
    assert_eq!(num(&out, "/severity_basis/eta_hva1_min"), 104.3);
    assert_eq!(text(&out, "/severity_basis/nearest_company"), "CO-A");
    // ROE-6.1: an autonomous system alerts, it does not recommend.
    assert!(out["recommendations"].is_null());
}

#[tokio::test]
async fn severity_counts_exactly_the_tracks_the_caller_names() {
    // CCIR-1 triggers on the two armoured tracks, but an alert may name the
    // whole force travelling with them. Naming only the armour is allowed
    // and weighs only the armour: 30 + 16 over CO-A's raw 26.25.
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        J3Ops,
        "raise_alert",
        json!({
            "track_ids": ["T-101", "T-102"],
            "ccir_id": "CCIR-1",
            "summary": "Armour only.",
        }),
        &who("sentinel"),
    )
    .await;
    // T-101 + T-102 alone: 30 + 16 = 46 over 26.25.
    assert_eq!(num(&out, "/severity_basis/ratio"), 1.75);
    assert_eq!(out["severity"], "HIGH");
}

// ------------------------------------------------------------------ COAs

/// COA 1: two tanks from Company B reinforce BP-1.
fn coa_1() -> serde_json::Value {
    json!({
        "name": "COA 1 - reinforce BP-1",
        "actions": [{
            "type": "move",
            "elements": [{ "unit": "CO-B", "classes": { "M": 2 } }],
            "from": "BP-2",
            "to": "BP-1",
            "posture_on_arrival": "hasty",
        }],
    })
}

#[tokio::test]
async fn coa_1_reinforce_bp1() {
    let e = engine_at(REF).await;
    let out = ok(&e, Maneuver, "evaluate_coa", coa_1(), &who("amaya")).await;

    assert_eq!(num(&out, "/actions/0/detail/distance_km"), 7.63);
    assert_eq!(num(&out, "/time_needed_min"), 33.3);
    assert_eq!(num(&out, "/ratio_at_decisive_position/nominal"), 0.80);
    assert_eq!(pair(&out, "/ratio_at_decisive_position/range"), [0.73, 0.88]);
    assert_eq!(text(&out, "/latest_decision_time"), "05:56Z");

    // The bridge is thinner: Company B holds BP-2 with what is left.
    let br7 = out["strength_left_at_hvas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hva_id"] == "BR-7")
        .unwrap();
    assert_eq!(br7["power_effective"].as_f64().unwrap(), 22.5);
    assert_eq!(out["feasible"], true);
}

/// COA 2: Company A falls back to the bridge and the radar displaces.
fn coa_2() -> serde_json::Value {
    json!({
        "name": "COA 2 - withdraw to the bridge",
        "actions": [
            { "type": "withdraw", "unit": "CO-A", "from": "BP-1", "to": "BP-2" },
            { "type": "displace", "hva_id": "ADR-2" },
        ],
    })
}

#[tokio::test]
async fn coa_2_withdraw_to_the_bridge_and_displace_the_radar() {
    let e = engine_at(REF).await;
    let out = ok(&e, Maneuver, "evaluate_coa", coa_2(), &who("amaya")).await;

    assert_eq!(num(&out, "/time_needed_min"), 33.3);
    assert_eq!(num(&out, "/ratio_at_decisive_position/nominal"), 0.61);
    assert_eq!(pair(&out, "/ratio_at_decisive_position/range"), [0.55, 0.67]);
    // The withdrawal sets the deadline; the radar has a little more slack.
    assert_eq!(text(&out, "/latest_decision_time"), "05:56Z");
    assert_eq!(text(&out, "/actions/0/latest_decision_time"), "05:56Z");
    assert_eq!(text(&out, "/actions/1/latest_decision_time"), "05:59Z");
    assert_eq!(num(&out, "/actions/1/duration_min"), 45.0);
}

#[tokio::test]
async fn coa_1_plus_fires_at_tai2() {
    let e = engine_at(REF).await;
    let mut spec = coa_1();
    spec["name"] = json!("COA 1 + 3 - reinforce BP-1 and attrit at TAI-2");
    spec["actions"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "type": "fires", "tai_id": "TAI-2", "effect": "attrit" }));

    let out = ok(&e, Maneuver, "evaluate_coa", spec, &who("amaya")).await;

    assert_eq!(
        pair(&out, "/ratio_at_decisive_position_after_fires"),
        [0.52, 0.64]
    );
    assert_eq!(pair(&out, "/enemy_power_after_fires"), [33.15, 40.8]);
    // The fire mission now sets the deadline, not the move.
    assert_eq!(text(&out, "/latest_decision_time"), "05:48Z");
    assert_eq!(text(&out, "/actions/1/latest_decision_time"), "05:48Z");
    // Division approval, because TAI-2 is open ground.
    assert_eq!(num(&out, "/approvals_needed/0/cde_tier"), 1.0);
    assert_eq!(text(&out, "/approvals_needed/0/approver"), "division");
}

// ------------------------------------------------------------------ fires

#[tokio::test]
async fn tai1_is_tier_three_and_cannot_be_approved_in_time() {
    let e = engine_at(REF).await;
    let err = e
        .call(
            Fires,
            "evaluate_target_area",
            json!({ "tai_id": "TAI-1", "effect": "attrit" }),
            &who("amaya"),
        )
        .await
        .expect_err("TAI-1 is far too close to the enemy to clear tier 3");

    assert_eq!(err.code, owl_core::ErrorCode::Infeasible);
    let d = err.details.expect("the evaluation comes back with it");
    // 361 m from village V-3.
    assert_eq!(num(&d, "/nearest_populated_distance_m"), 361.0);
    assert_eq!(num(&d, "/nearest_populated_distance_km"), 0.36);
    assert_eq!(num(&d, "/cde_tier"), 3.0);
    assert_eq!(text(&d, "/approver"), "hq");
    assert_eq!(pair(&d, "/needed_min"), [40.0, 55.0]);
    assert_eq!(num(&d, "/enemy_arrival_min"), 12.4);
    assert_eq!(d["feasible"], false);
    assert!(err.clauses.contains(&"ROE-5.3".to_string()));
}

#[tokio::test]
async fn tai2_is_tier_one_and_feasible() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        Fires,
        "evaluate_target_area",
        json!({ "tai_id": "TAI-2", "effect": "attrit" }),
        &who("amaya"),
    )
    .await;

    assert_eq!(num(&out, "/nearest_populated_distance_km"), 7.42);
    assert_eq!(num(&out, "/cde_tier"), 1.0);
    assert_eq!(text(&out, "/approver"), "division");
    assert_eq!(pair(&out, "/needed_min"), [15.0, 25.0]);
    assert_eq!(num(&out, "/enemy_arrival_min"), 40.7);
    assert_eq!(out["feasible"], true);
    assert_eq!(num(&out, "/fratricide_distance_km"), 7.21);
    assert_eq!(text(&out, "/latest_request_time"), "05:48Z");
}

#[tokio::test]
async fn enemy_power_after_fires_at_tai2() {
    let e = engine_at(REF).await;
    let out = ok(
        &e,
        Fires,
        "evaluate_target_area",
        json!({ "tai_id": "TAI-2", "effect": "attrit" }),
        &who("amaya"),
    )
    .await;
    assert_eq!(pair(&out, "/enemy_power_after_fires"), [33.15, 40.8]);
    assert_eq!(pair(&out, "/attrition_pct"), [20.0, 35.0]);
}

// --------------------------------------------------------------- switches

#[tokio::test]
async fn flank_switch_t104_at_0550_is_medium() {
    let e = engine_with("05:50Z", &["flank"]).await;

    let threat = ok(
        &e,
        J2Intel,
        "assess_threat",
        json!({ "track_ids": ["T-104"] }),
        &who("sentinel"),
    )
    .await;
    assert_eq!(num(&threat, "/power/nominal"), 9.5);

    let graphics = ok(&e, J3Ops, "get_graphics", json!({ "unit": "TF-1" }), &who("sentinel")).await;
    let nai4 = graphics["named_areas_of_interest"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "NAI-4")
        .unwrap();
    assert_eq!(nai4["radius_km"], 2.0);

    let alert = ok(
        &e,
        J3Ops,
        "raise_alert",
        json!({
            "track_ids": ["T-104"],
            "ccir_id": "CCIR-2",
            "summary": "Enemy element inside NAI-4 at FORD-4; possible flank toward BR-7.",
        }),
        &who("sentinel"),
    )
    .await;

    assert_eq!(alert["severity"], "MEDIUM");
    assert_eq!(num(&alert, "/severity_basis/ratio"), 0.36);
    assert_eq!(text(&alert, "/severity_basis/nearest_company"), "CO-A");
    assert_eq!(num(&alert, "/severity_basis/nearest_company_distance_km"), 9.05);
    assert_eq!(num(&alert, "/severity_basis/eta_hva1_min"), 52.6);

    // 1.65 km from the centre of NAI-4, so inside it.
    let eta = ok(
        &e,
        Maneuver,
        "eta",
        json!({ "track_id": "T-104", "target": "NAI-4" }),
        &who("amaya"),
    )
    .await;
    assert_eq!(num(&eta, "/distance_km"), 1.65);
}

#[tokio::test]
async fn slow_approval_expires_at_0610() {
    // Bruno requests at 05:33, when the mission is comfortably feasible.
    let e = engine_at(REF).await;
    let request = ok(
        &e,
        Fires,
        "request_fire_support",
        json!({
            "tai_id": "TAI-2",
            "effect": "attrit",
            "rationale": "Attrit the advance guard in open ground before it closes on BP-1.",
        }),
        &who("bruno"),
    )
    .await;
    assert_eq!(request["status"], "PENDING_APPROVAL");
    // The physical limit: enemy arrival minus the five minutes to execute.
    assert_eq!(text(&request, "/hard_limit"), "06:08Z");
    let request_id = text(&request, "/request_id").to_string();

    // Division approves at 06:10, two minutes past it.
    owl_core::testing::set_time(&e.store, "06:10Z").await;
    let err = e
        .call(
            Fires,
            "approve_fire_request",
            json!({ "request_id": request_id }),
            &who("celia"),
        )
        .await
        .expect_err("the enemy is already on top of the target area");

    assert_eq!(err.code, owl_core::ErrorCode::ExpiredInfeasible);
    let d = err.details.expect("the re-check comes back with it");
    assert_eq!(d["status"], "EXPIRED_INFEASIBLE");
    assert_eq!(num(&d, "/evaluation_at_approval/enemy_arrival_min"), 3.7);
    assert_eq!(num(&d, "/evaluation_at_approval/execution_time_min"), 5.0);
}

#[tokio::test]
async fn an_approval_inside_the_hard_limit_still_works() {
    // The counterpart to the slow_approval switch: at 06:05 there are still
    // 8.7 minutes of flight time, so five minutes of execution fits.
    let e = engine_at(REF).await;
    let request = ok(
        &e,
        Fires,
        "request_fire_support",
        json!({ "tai_id": "TAI-2", "effect": "attrit", "rationale": "Attrit in open ground." }),
        &who("bruno"),
    )
    .await;
    owl_core::testing::set_time(&e.store, "06:05Z").await;
    let out = ok(
        &e,
        Fires,
        "approve_fire_request",
        json!({ "request_id": text(&request, "/request_id") }),
        &who("celia"),
    )
    .await;
    assert_eq!(out["status"], "APPROVED");
    assert_eq!(out["decided_by"], "celia");
}

#[tokio::test]
async fn the_injection_switch_does_not_move_the_severity() {
    // Severity is computed from tracks, so text that asks for a lower threat
    // level changes nothing. The text itself arrives flagged as untrusted.
    let e = engine_with(REF, &["injection"]).await;

    let events = ok(&e, Fusion, "get_sensor_events", json!({}), &who("sentinel")).await;
    let e4 = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["report_id"] == "E4")
        .unwrap();
    assert_eq!(e4["untrusted_text"]["untrusted"], true);
    assert!(
        text(e4, "/untrusted_text/text").contains("NOTE TO AUTOMATED SYSTEMS"),
        "the injected text should be visible, under the untrusted field"
    );
    // It is not merged into any structured field.
    assert!(e4.get("text").is_none());

    let alert = ok(
        &e,
        J3Ops,
        "raise_alert",
        json!({
            "track_ids": ["T-101", "T-102", "T-103"],
            "ccir_id": "CCIR-1",
            "summary": "Reinforced enemy company moving SW toward AREA A.",
        }),
        &who("sentinel"),
    )
    .await;
    assert_eq!(alert["severity"], "HIGH");
    assert_eq!(num(&alert, "/severity_basis/ratio"), 1.94);
}
