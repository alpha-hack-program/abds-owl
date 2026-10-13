// SPDX-License-Identifier: Apache-2.0

//! `GET /api/me`: who this window is acting as, and what that identity
//! may reach.
//!
//! The page greys controls out from this. The server is what actually
//! refuses -- every capability below mirrors a `RoleReq` in `owl-core`
//! and decides nothing -- but a button offered to someone who holds no
//! role for it is an offer of a refusal, and the console's whole
//! demonstration is that different people see different screens.

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use owl_app_core::SandboxPhase;
use serde_json::{json, Value};

use crate::App;

/// What a Keycloak access token says about its bearer.
///
/// `owl-core::Claims` is the same thing, read the same way, and this
/// workspace deliberately does not depend on `owl-core` -- see
/// `apps/Cargo.toml`. The signature is not checked here either: the
/// gateway and Envoy already did, and this is display and greying out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Claims {
    /// `preferred_username` when the realm projects it, otherwise the
    /// Keycloak UUID. The page prints this, and a UUID in the header
    /// tells a commander nothing.
    pub sub: String,
    pub unit: Option<String>,
    pub nation: Option<String>,
    pub compartments: Vec<String>,
    pub roles: Vec<String>,
}

impl Claims {
    pub fn decode_unverified(token: &str) -> Option<Self> {
        use base64::Engine as _;
        let payload = token.trim().trim_start_matches("Bearer ").trim().split('.').nth(1)?;
        // URL-safe and unpadded: a JWT strips its '=', and the padded
        // alphabet rejects that outright.
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        let strings = |key: &str| -> Vec<String> {
            v.get(key)
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default()
        };
        let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            sub: text("preferred_username").or_else(|| text("sub"))?,
            unit: text("unit"),
            nation: text("nation"),
            compartments: strings("compartments"),
            roles: v
                .get("realm_access")
                .and_then(|r| r.get("roles"))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default(),
        })
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|r| r == role)
    }

    pub fn has_any_role(&self, roles: &[&str]) -> bool {
        roles.iter().any(|r| self.has_role(r))
    }
}

/// What this identity may reach, in the page's own terms.
///
/// The first block is `owl-console`'s `capabilities()`, key for key:
/// the page reads these names and nothing here may rename one. The
/// second block is the app's, and is the point of the app -- the
/// console advertises none of them, so the same page grows an agent
/// panel and an assessment panel only when it is this router that
/// served it.
///
/// `can_run_agent` is not a role. It is "there is a sandbox and it is
/// up", because running an agent is something the *app* can do and the
/// console cannot, whoever is signed in.
pub fn capabilities(claims: &Claims, can_run_agent: bool) -> Value {
    json!({
        // --- the console's set, mirrored ---
        "sign_order": claims.has_role("order-signer"),
        "request_fire_support": claims.has_role("fire-requester"),
        "approve_tier_1_2": claims.has_role("fires-approver-tier-1-2"),
        "approve_tier_3": claims.has_role("fires-approver-tier-3"),
        "draft": claims.has_role("coa-drafter"),
        "evaluate_fires": claims.has_any_role(&["fires-evaluator", "fire-requester"]),
        "plan": claims.has_any_role(&["staff", "commander", "maneuver-calc"]),
        "list_fire_requests": claims.has_any_role(&[
            "staff",
            "commander",
            "fires-approver-tier-1-2",
            "fires-approver-tier-3",
        ]),

        // --- the app's own, which the console does not serve ---
        "run_agent": can_run_agent,
        // mcp-j2-intel.assess_threat
        "assess_threat": claims.has_any_role(&["j2-track-reader", "staff", "commander"]),
        // mcp-j2-intel.publish_assessment
        "publish_assessment": claims.has_role("assessment-publisher"),
        // mcp-j2-intel.get_report_source. The compartmented half of the
        // J2 picture: Amaya holds it and Bruno does not, and that
        // difference is what makes the releasability refusal on publish
        // a demonstration rather than a bug.
        "read_sources": claims.has_role("j2-source-access"),
    })
}

pub async fn me(State(app): State<App>) -> Response {
    let token = match app.bearer().await {
        Ok(token) => token,
        Err(e) => return not_signed_in(&app, &e.to_string()),
    };
    let Some(claims) = Claims::decode_unverified(&token) else {
        return not_signed_in(&app, "the stored login is not a readable JWT");
    };

    // Asked live rather than assumed from the persona table: a sandbox
    // that was deleted, or is still Pending, is the difference between
    // an agent panel that works and one that hangs with no explanation.
    let sandbox = app
        .client
        .sandboxes(app.persona.workspace)
        .await
        .ok()
        .and_then(|list| list.into_iter().find(|s| s.name == app.persona.sandbox));
    let phase = sandbox.as_ref().map(|s| format!("{:?}", s.phase));
    let ready = sandbox
        .as_ref()
        .is_some_and(|s| s.phase == SandboxPhase::Ready);

    axum::Json(json!({
        "sub": claims.sub,
        "unit": claims.unit,
        "nation": claims.nation,
        "compartments": claims.compartments,
        "roles": claims.roles,
        "can": capabilities(&claims, ready),
        "system": SYSTEM_NAME,
        "tagline": TAGLINE,
        // Present only here. The appended panels use it to tell "served
        // by the app" from "served by the console", and to label the
        // sandbox they are about to drive.
        "app": {
            "persona": app.persona.name,
            "role": app.persona.role,
            "workspace": app.persona.workspace,
            "sandbox": app.persona.sandbox,
            "sandbox_phase": phase,
            "gateway": app.gateway.name,
            "harness": format!("{:?}", app.agent.harness),
        },
    }))
    .into_response()
}

/// There is no login flow to send anybody to: the app uses the session
/// already on disk. So the fix is a command, and it is in the body.
fn not_signed_in(app: &App, detail: &str) -> Response {
    (
        axum::http::StatusCode::UNAUTHORIZED,
        axum::Json(json!({
            "error": format!("{} is not signed in: {detail}", app.persona.name),
            "fix": "scripts/headless-login.sh",
        })),
    )
        .into_response()
}

/// The console reads these from `owl_core`. Two strings, pinned by the
/// test below against the crate that owns them.
const SYSTEM_NAME: &str = "ABDS OWL";
const TAGLINE: &str = "Decision advantage at the speed of the battlespace.";

#[cfg(test)]
mod tests {
    use super::*;

    /// `owl-console/src/proxy.rs` is the contract this mirrors, and it
    /// is in another workspace, so nothing over there would notice a
    /// drift here. Reading its source is cheap and catches the two
    /// failures that matter: a capability key the page no longer looks
    /// at, and a role name that has been renamed in the realm.
    const CONSOLE_PROXY: &str = include_str!("../../../crates/owl-console/src/proxy.rs");
    const CONSOLE_PAGE: &str = include_str!("../../../crates/owl-console/static/index.html");

    fn claims(roles: &[&str], unit: Option<&str>) -> Claims {
        Claims {
            sub: "amaya".into(),
            unit: unit.map(str::to_string),
            nation: Some("ESP".into()),
            compartments: vec![],
            roles: roles.iter().map(|r| r.to_string()).collect(),
        }
    }

    #[test]
    fn every_capability_the_console_serves_is_served_here_too() {
        let can = capabilities(&claims(&[], None), false);
        for key in [
            "sign_order",
            "request_fire_support",
            "approve_tier_1_2",
            "approve_tier_3",
            "draft",
            "evaluate_fires",
            "plan",
            "list_fire_requests",
        ] {
            assert!(
                CONSOLE_PROXY.contains(&format!("\"{key}\"")),
                "{key} is not a capability owl-console serves -- the page will not read it"
            );
            assert!(can.get(key).is_some(), "the app stopped serving {key}");
        }
    }

    #[test]
    fn every_role_this_greys_on_is_one_the_console_greys_on() {
        for role in [
            "order-signer",
            "fire-requester",
            "fires-approver-tier-1-2",
            "fires-approver-tier-3",
            "coa-drafter",
            "fires-evaluator",
            "staff",
            "commander",
            "maneuver-calc",
        ] {
            assert!(
                CONSOLE_PROXY.contains(&format!("\"{role}\"")),
                "{role} is not a role owl-console knows about"
            );
        }
    }

    /// The two the console does NOT have. If one of these ever shows up
    /// over there, the panels should move into the page rather than
    /// staying appended to it.
    #[test]
    fn the_apps_own_capabilities_are_the_apps_own() {
        for key in ["run_agent", "assess_threat", "publish_assessment", "read_sources"] {
            assert!(
                !CONSOLE_PROXY.contains(&format!("\"{key}\"")),
                "{key} is now a console capability too"
            );
        }
    }

    /// Amaya is the identity this app was built for. Her screen is the
    /// requirement, so it is the test.
    #[test]
    fn amaya_sees_the_whole_staff_picture_and_none_of_the_commands() {
        let amaya = claims(
            &[
                "staff",
                "coa-drafter",
                "order-drafter",
                "fires-evaluator",
                "assessment-publisher",
                "j2-source-access",
                "mcp-fusion-user",
            ],
            Some("TF-1"),
        );
        let can = capabilities(&amaya, true);
        // Sees and plans.
        assert_eq!(can["plan"], true);
        assert_eq!(can["evaluate_fires"], true);
        assert_eq!(can["list_fire_requests"], true);
        assert_eq!(can["draft"], true);
        // Runs her agent and publishes an assessment -- the app's own.
        assert_eq!(can["run_agent"], true);
        assert_eq!(can["assess_threat"], true);
        assert_eq!(can["publish_assessment"], true);
        assert_eq!(can["read_sources"], true);
        // She drafts; Bruno signs. order-drafter is not order-signer.
        assert_eq!(can["sign_order"], false);
        assert_eq!(can["request_fire_support"], false);
        assert_eq!(can["approve_tier_1_2"], false);
    }

    /// No sandbox, no agent panel -- whatever the roles say. This is the
    /// one capability that is about the app rather than the realm.
    #[test]
    fn a_sandbox_that_is_not_ready_takes_the_agent_panel_away() {
        let can = capabilities(&claims(&["staff"], Some("TF-1")), false);
        assert_eq!(can["run_agent"], false);
        assert_eq!(can["plan"], true, "the rest of the screen is unaffected");
    }

    #[test]
    fn a_username_is_preferred_over_the_uuid_the_way_owl_core_does_it() {
        let token = jwt(
            r#"{"sub":"84dd6b00-uuid","preferred_username":"amaya","unit":"TF-1",
                "nation":"ESP","compartments":["HUMINT-RESTRICTED"],
                "realm_access":{"roles":["staff","assessment-publisher"]}}"#,
        );
        let c = Claims::decode_unverified(&token).unwrap();
        assert_eq!(c.sub, "amaya");
        assert_eq!(c.unit.as_deref(), Some("TF-1"));
        assert_eq!(c.compartments, ["HUMINT-RESTRICTED"]);
        assert!(c.has_role("assessment-publisher"));

        // owl-core's Claims makes the same choice, for the same reason.
        const AUTHZ: &str = include_str!("../../../crates/owl-core/src/authz.rs");
        assert!(AUTHZ.contains("payload.preferred_username.unwrap_or(payload.sub)"));
    }

    #[test]
    fn a_bearer_prefix_and_a_broken_token_are_both_handled() {
        let token = jwt(r#"{"sub":"x"}"#);
        assert!(Claims::decode_unverified(&format!("Bearer {token}")).is_some());
        assert!(Claims::decode_unverified("not-a-jwt").is_none());
        assert!(Claims::decode_unverified("").is_none());
    }

    /// The page prints these two in its header, from `/api/me`.
    #[test]
    fn the_banner_strings_are_the_ones_the_page_shows() {
        assert!(CONSOLE_PAGE.contains(TAGLINE));
        assert!(CONSOLE_PAGE.contains(SYSTEM_NAME));
        const CORE: &str = include_str!("../../../crates/owl-core/src/lib.rs");
        assert!(CORE.contains(&format!("SYSTEM_NAME: &str = \"{SYSTEM_NAME}\"")));
        assert!(CORE.contains(&format!("TAGLINE: &str = \"{TAGLINE}\"")));
    }

    /// A token shaped like Keycloak's, signed with nothing: this code
    /// verifies no signature, and a test that needed a real key would
    /// be testing Keycloak.
    fn jwt(claims: &str) -> String {
        use base64::Engine as _;
        let b64 = |s: &str| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s.as_bytes())
        };
        format!("{}.{}.{}", b64(r#"{"alg":"none"}"#), b64(claims), "sig")
    }
}
