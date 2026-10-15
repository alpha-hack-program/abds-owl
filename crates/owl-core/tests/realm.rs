//! The realm and the code must agree.
//!
//! `authz::expand_composites` models what Keycloak does with the composite
//! roles in `keycloak/realm-export.json`. If the realm changes and the model
//! does not, every authorization test in this repository keeps passing while
//! the deployed system behaves differently. These tests close that gap.

use std::collections::BTreeSet;

use owl_core::ServerId;
use owl_core::authz::{demo_claims, expand_composites};

const REALM: &str = include_str!("../../../keycloak/realm-export.json");

fn realm() -> serde_json::Value {
    serde_json::from_str(REALM).expect("the realm export is valid JSON")
}

/// Composites of one realm role, as Keycloak would expand them (one level,
/// which is all this realm uses).
fn realm_composites(realm: &serde_json::Value, name: &str) -> BTreeSet<String> {
    let role = realm["roles"]["realm"]
        .as_array()
        .expect("realm roles")
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("the realm has no role {name}"));
    let mut out: BTreeSet<String> = [name.to_string()].into();
    if let Some(list) = role["composites"]["realm"].as_array() {
        out.extend(list.iter().filter_map(|v| v.as_str().map(String::from)));
    }
    out
}

#[test]
fn the_realm_does_not_collide_with_the_upstream_demo() {
    // OWL and alpha-hack-program/openshell-demos' keycloak-oidc demo are
    // routinely run against the same cluster and the same Keycloak. The
    // build prompt suggested keeping upstream's realm name so its scripts
    // keep working, but OWL has its own scripts and none of them need it --
    // while sharing a realm would be a hard collision. Both define clients
    // `openshell-cli` and `openshell-gateway`, and importing one realm over
    // the other destroys the first.
    let realm = realm();
    assert_ne!(
        realm["realm"], "openshell",
        "sharing the `openshell` realm would overwrite the banking demo"
    );
    assert_eq!(realm["realm"], "owl");
}

#[test]
fn no_username_collides_with_the_upstream_demo() {
    // Separate realms already make this safe technically -- a realm is its
    // own user namespace. The names are still kept distinct so that
    // `alice` means exactly one person on a cluster running both demos,
    // which matters when an operator is reading a Keycloak console or an
    // audit trail mid-demo. OWL takes D-E-F-G of the alphabet; the banking
    // demo has A-B-C.
    const UPSTREAM: [&str; 3] = ["alice", "bob", "charlie"];
    let realm = realm();
    for user in realm["users"].as_array().expect("users") {
        let username = user["username"].as_str().expect("a username");
        assert!(
            !UPSTREAM.contains(&username),
            "{username} is also a user in the keycloak-oidc demo"
        );
    }
}

#[test]
fn every_composite_matches_the_model_in_authz() {
    let realm = realm();
    for name in ["owl-sentinel", "staff", "commander"] {
        assert_eq!(
            realm_composites(&realm, name),
            expand_composites(&[name]),
            "the realm and authz::expand_composites disagree about {name}"
        );
    }
}

#[test]
fn every_role_the_code_requires_exists_in_the_realm() {
    let realm = realm();
    let defined: BTreeSet<&str> = realm["roles"]["realm"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();

    for server in ServerId::ALL {
        assert!(
            defined.contains(server.envoy_role().as_str()),
            "the realm has no {} role",
            server.envoy_role()
        );
        for tool in server.tools() {
            for role in tool.roles.roles() {
                assert!(
                    defined.contains(role),
                    "{}.{} requires {role}, which the realm does not define",
                    server.name(),
                    tool.name
                );
            }
        }
    }
}

#[test]
fn each_demo_identity_holds_exactly_what_the_realm_grants_it() {
    let realm = realm();
    let users = realm["users"].as_array().expect("users");

    for (username, identity) in [
        ("amaya", "amaya"),
        ("bruno", "bruno"),
        ("celia", "celia"),
        ("diego", "diego"),
    ] {
        let user = users
            .iter()
            .find(|u| u["username"] == username)
            .unwrap_or_else(|| panic!("the realm has no user {username}"));

        let granted: Vec<&str> = user["realmRoles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            // Keycloak's own role, not one of ours.
            .filter(|r| *r != "offline_access")
            .collect();

        let from_realm = expand_composites(&granted);
        let from_code = demo_claims(identity).expect("a demo identity").roles;
        assert_eq!(
            from_realm, from_code,
            "{username}'s roles differ between the realm and authz::demo_claims"
        );
    }
}

#[test]
fn the_sentinel_client_gets_the_alert_only_composite() {
    let realm = realm();
    let client = realm["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-sentinel-tf1")
        .expect("the sentinel client");

    assert_eq!(
        client["serviceAccountsRealmRoles"],
        serde_json::json!(["owl-sentinel"])
    );
    assert_eq!(client["serviceAccountsEnabled"], true);
    // No interactive flow: this identity is a workload, not a person.
    assert_eq!(client["standardFlowEnabled"], false);
    assert_eq!(client["directAccessGrantsEnabled"], false);
    assert_eq!(
        demo_claims("sentinel").unwrap().roles,
        expand_composites(&["owl-sentinel"])
    );
}

#[test]
fn the_sentinel_client_carries_no_secret() {
    // The whole point of the SPIFFE path. The fallback realm fragment is a
    // separate file, applied only when SENTINEL_AUTH=client-secret.
    let realm = realm();
    let client = realm["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-sentinel-tf1")
        .unwrap();
    assert!(client.get("secret").is_none(), "{client:#}");

    // Keycloak did not add a SPIFFE client authenticator. It added
    // FEDERATED client authentication -- a client assertion signed by a
    // registered identity provider -- and SPIFFE is one flavour of it.
    // An earlier pass guessed `client-jwt-spiffe`, which exists nowhere
    // upstream. See "The Keycloak side" in docs/SPIFFE.md.
    assert_eq!(client["clientAuthenticatorType"], "federated-jwt");

    // A JWT-SVID has no `iss`. The `sub` carries the trust domain AND the
    // path, and that is what Keycloak matches the client on -- which is
    // why the Keycloak client id may differ from the SPIFFE path.
    assert_eq!(client["attributes"]["jwt.credential.issuer"], "spiffe");
    // The namespace is a PLACEHOLDER, not `owl`. scripts/01 substitutes it.
    // It was hardcoded here, which is invisible while OPENSHELL_NAMESPACE is
    // `owl` and silently fatal otherwise: SPIRE issues the supervisor an SVID
    // for the real namespace, Keycloak compares it against this string, they
    // differ, and the client assertion is rejected with nothing anywhere
    // naming the namespace. Cost a day on the 0.1.4 blue/green.
    assert_eq!(
        client["attributes"]["jwt.credential.sub"],
        "spiffe://esp.owl/ns/<namespace>/sandbox/sentinel-tf1"
    );
}

#[test]
fn the_spiffe_identity_provider_exists_and_agrees_with_the_client() {
    // Without the identity provider the client assertion has no key to be
    // verified against, and Keycloak rejects every one of them. The realm
    // imports perfectly either way, so nothing says so.
    let realm = realm();
    let idp = realm["identityProviders"]
        .as_array()
        .expect("the realm declares identityProviders")
        .iter()
        .find(|p| p["providerId"] == "spiffe")
        .expect("a SPIFFE identity provider");

    let client = realm["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-sentinel-tf1")
        .unwrap();

    // The client names the provider by ALIAS. A mismatch here is a client
    // that can never authenticate, reported as an unknown issuer.
    assert_eq!(client["attributes"]["jwt.credential.issuer"], idp["alias"]);

    // The IdP's trustDomain carries the scheme; SPIRE's own trust_domain
    // is the bare form. Both strings live in this repo and they are not
    // interchangeable.
    let domain = idp["config"]["trustDomain"].as_str().unwrap();
    assert!(
        domain.starts_with("spiffe://"),
        "trustDomain must carry the scheme, got {domain}"
    );
    let sub = client["attributes"]["jwt.credential.sub"].as_str().unwrap();
    assert!(
        sub.starts_with(&format!("{domain}/")),
        "the client's sub {sub} is not inside the trust domain {domain}"
    );

    // Keycloak reads SPIRE's federation BUNDLE endpoint, not the OIDC
    // Discovery Provider's JWKS. The two look alike and are not
    // interchangeable; pointing at the wrong one fails as a key mismatch.
    let endpoint = idp["config"]["bundleEndpoint"].as_str().unwrap();
    assert!(
        !endpoint.contains("oidc-discovery"),
        "bundleEndpoint points at the OIDC discovery provider: {endpoint}"
    );
}

#[test]
fn the_fallback_client_grants_exactly_the_same_roles() {
    // Both authentication paths must produce tokens with the same roles and
    // claims; only how the client proves who it is differs.
    const FALLBACK: &str = include_str!("../../../keycloak/realm-sentinel-client-secret.json");
    let fallback: serde_json::Value = serde_json::from_str(FALLBACK).expect("valid JSON");
    let client = &fallback["clients"][0];

    assert_eq!(client["clientId"], "owl-sentinel-tf1");
    assert_eq!(
        client["serviceAccountsRealmRoles"],
        serde_json::json!(["owl-sentinel"])
    );
    assert_eq!(client["clientAuthenticatorType"], "client-secret");

    let claims_of = |c: &serde_json::Value| -> BTreeSet<String> {
        c["protocolMappers"]
            .as_array()
            .map(|m| {
                m.iter()
                    .filter_map(|m| {
                        Some(format!(
                            "{}={}",
                            m["config"]["claim.name"].as_str()?,
                            m["config"]["claim.value"].as_str()?
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let primary = realm();
    let primary_client = primary["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-sentinel-tf1")
        .unwrap();
    assert_eq!(claims_of(client), claims_of(primary_client));
}

#[test]
fn humans_carry_the_unit_nation_and_compartment_attributes_the_tools_read() {
    let realm = realm();
    let user = |name: &str| -> serde_json::Value {
        realm["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["username"] == name)
            .unwrap()
            .clone()
    };

    assert_eq!(user("amaya")["attributes"]["unit"], serde_json::json!(["TF-1"]));
    assert_eq!(
        user("amaya")["attributes"]["compartments"],
        serde_json::json!(["HUMINT-RESTRICTED"])
    );
    // Bruno is in the same unit and is not cleared for the compartment. That
    // asymmetry is the scene.
    assert_eq!(user("bruno")["attributes"]["unit"], serde_json::json!(["TF-1"]));
    assert!(user("bruno")["attributes"].get("compartments").is_none());
    assert_eq!(user("celia")["attributes"]["unit"], serde_json::json!(["DIV-1"]));
    // diego holds no unit at all.
    assert!(user("diego")["attributes"].get("unit").is_none());
}

#[test]
fn a_client_scope_projects_the_three_owl_claims() {
    let realm = realm();
    let scope = realm["clientScopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "owl-claims")
        .expect("the owl-claims scope");
    let claims: BTreeSet<&str> = scope["protocolMappers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["config"]["claim.name"].as_str())
        .collect();
    assert_eq!(
        claims,
        BTreeSet::from(["unit", "nation", "compartments"])
    );
    assert_eq!(realm["defaultDefaultClientScopes"], serde_json::json!(["owl-claims"]));
}

#[test]
fn no_identity_both_reads_sources_and_acts_alone() {
    // The permission matrix in docs/scene1-design.md, as an assertion: the
    // "sees" column and the "acts" column never overlap.
    for name in ["sentinel", "amaya", "bruno", "celia", "diego"] {
        let claims = demo_claims(name).expect("a demo identity");
        let sees_sources = claims.has_role("j2-source-access");
        let acts = claims.has_any_role(&[
            "order-signer",
            "fire-requester",
            "fires-approver-tier-1-2",
            "fires-approver-tier-3",
        ]);
        assert!(
            !(sees_sources && acts),
            "{name} both reads compartmented sources and acts on them"
        );
    }
}

#[test]
fn drafting_and_issuing_are_always_separate_roles() {
    for name in ["amaya", "bruno", "celia", "sentinel", "diego"] {
        let c = demo_claims(name).unwrap();
        // Evaluating a target is not requesting fires on it.
        if c.has_role("fire-requester") {
            assert!(
                c.has_role("fires-evaluator"),
                "{name} can request fires without being able to evaluate them"
            );
        }
        // Celia holds both `fire-requester` (through `commander`) and
        // tier-1-2 approval, exactly as the design specifies. The realm
        // cannot stop her approving her own request -- that is a property of
        // a pair of records, not of a role -- so `approve_fire_request`
        // enforces it instead. See the test below.
    }
}

#[tokio::test]
async fn an_approver_cannot_decide_their_own_request() {
    use owl_core::ServerId::Fires;
    use owl_core::testing::{engine_at, err, ok, text, who};
    use serde_json::json;

    // Celia is a division commander: `commander` gives her `fire-requester`,
    // and `fires-approver-tier-1-2` lets her approve what Bruno asks for. Those
    // two together would let her ask and answer in one step.
    let celia = who("celia");
    assert!(celia.has_role("fire-requester") && celia.has_role("fires-approver-tier-1-2"));

    let e = engine_at("05:33Z").await;
    let hers = ok(
        &e,
        Fires,
        "request_fire_support",
        json!({ "tai_id": "TAI-2", "effect": "attrit", "rationale": "Attrit in open ground." }),
        &celia,
    )
    .await;
    err(
        &e,
        Fires,
        "approve_fire_request",
        json!({ "request_id": text(&hers, "/request_id") }),
        &celia,
        owl_core::ErrorCode::ForbiddenRole,
    )
    .await;

    // The same request from Bruno is hers to approve.
    let bobs = ok(
        &e,
        Fires,
        "request_fire_support",
        json!({ "tai_id": "TAI-2", "effect": "attrit", "rationale": "Attrit in open ground." }),
        &who("bruno"),
    )
    .await;
    let approved = ok(
        &e,
        Fires,
        "approve_fire_request",
        json!({ "request_id": text(&bobs, "/request_id") }),
        &celia,
    )
    .await;
    assert_eq!(approved["status"], "APPROVED");
}

#[test]
fn platform_roles_confer_no_operational_authority() {
    // openshell-admin runs the gateway and reads the audit trail. It must
    // not be a back door into the scene: a platform administrator should not
    // be able to see a track, draft a plan or touch the fires chain.
    let admin = demo_claims("openshell-admin").expect("the platform admin");
    for server in ServerId::ALL {
        assert!(
            !admin.has_role(&server.envoy_role()),
            "openshell-admin can reach {}",
            server.name()
        );
    }
    assert!(!admin.has_any_role(&[
        "staff",
        "commander",
        "alert-writer",
        "j2-source-access",
        "order-signer",
        "fire-requester",
        "fires-approver-tier-1-2",
        "fires-approver-tier-3",
    ]));

    // And openshell-user is platform access only: holding it says nothing
    // about what you may do once you are inside a sandbox.
    let realm = realm();
    let role = realm["roles"]["realm"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "openshell-user")
        .expect("the realm defines openshell-user");
    assert_eq!(role["composite"], false, "openshell-user must grant nothing else");
}

#[test]
fn only_the_two_sandbox_identities_can_reach_openshell() {
    // Celia and diego decide from the console, which authenticates them
    // directly against Keycloak and never touches the OpenShell gateway.
    // Neither needs a sandbox, so neither gets platform access.
    for (name, expected) in [
        ("amaya", true),
        ("bruno", true),
        ("celia", false),
        ("diego", false),
    ] {
        assert_eq!(
            demo_claims(name).unwrap().has_role("openshell-user"),
            expected,
            "{name}"
        );
    }
}

// ---------------------------------------------------------------------
// The SPIFFE identity is written out in three places that cannot see each
// other: the realm export, the registration script, and the provider
// profile. Every one of them has to say the same thing, and a mismatch
// does not fail loudly -- SPIRE issues an SVID nobody asked for, or
// Keycloak rejects an assertion for an issuer it does not know, and
// neither names the real cause. See docs/SPIFFE.md.

const REGISTER_SH: &str = include_str!("../../../scripts/07-register-spire-entries.sh");
const DEPLOY_KEYCLOAK_SH: &str = include_str!("../../../scripts/01-deploy-keycloak.sh");
const SPIFFE_PROFILE: &str = include_str!("../../../providers/sentinel-spiffe-profile.yaml");

/// The SPIFFE ID the realm expects the assertion's `sub` to carry.
fn realm_spiffe_sub() -> String {
    realm()["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-sentinel-tf1")
        .unwrap()["attributes"]["jwt.credential.sub"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn the_registration_script_builds_the_spiffe_id_the_realm_expects() {
    // scripts/07 composes the ID from environment variables; this checks
    // the SHAPE it composes, against the realm's literal string, using the
    // documented defaults (esp.owl, owl).
    assert!(
        REGISTER_SH.contains(
            r#"SPIFFE_ID="spiffe://${TRUST_DOMAIN}/ns/${OPENSHELL_NAMESPACE}/sandbox/sentinel-tf1""#
        ),
        "scripts/07 no longer composes the SPIFFE ID the way this test \
         assumes; check it against the realm's jwt.credential.sub"
    );
    assert_eq!(
        realm_spiffe_sub(),
        "spiffe://esp.owl/ns/<namespace>/sandbox/sentinel-tf1",
        "the realm and scripts/07 disagree about SENTINEL's SPIFFE ID"
    );

    // And the placeholder has to be SUBSTITUTED, or the two agree only on
    // paper. This is the half that was missing: the realm said `/ns/owl/`,
    // scripts/07 composed `/ns/${OPENSHELL_NAMESPACE}/`, and because the
    // namespace happened to be `owl` everywhere it had ever run, nothing
    // noticed until a second environment went up in `owl-v4`.
    assert!(
        DEPLOY_KEYCLOAK_SH.contains(r#"s|/ns/<namespace>/|/ns/${OPENSHELL_NAMESPACE}/|g"#),
        "scripts/01 no longer substitutes the namespace into the realm's \
         jwt.credential.sub, so SENTINEL's SPIFFE subject is pinned to \
         whatever literal the export carries"
    );
}

#[test]
fn the_registration_script_attests_the_supervisor_and_not_the_agent() {
    // Verified on sandbox341: a sandbox is two pods, and the one that
    // fetches the SVID is the supervisor. Attesting the agent pod would
    // hand the credential to the process the whole design keeps it from.
    assert!(
        REGISTER_SH.contains("openshell.ai/component=supervisor"),
        "scripts/07 must select the supervisor pod"
    );
    assert!(
        REGISTER_SH.contains("boundary-pair"),
        "scripts/07 finds the supervisor through the agent pod's boundary-pair label"
    );
    // ns + sa identify "some OWL sandbox" and nothing more -- every pod in
    // the namespace shares the service account. The entry must be narrower.
    assert!(
        !REGISTER_SH.contains(r#"-selector "k8s:sa:"#),
        "scripts/07 must not register on service account alone"
    );
}

#[test]
fn the_registration_script_carries_the_controller_managers_class_name() {
    // A ClusterSPIFFEID without the controller's className is ignored in
    // silence: it logs "validate create" and never reconciles, which looks
    // exactly like a selector that matched no pod. That cost an hour.
    assert!(
        REGISTER_SH.contains("className: ${SPIRE_CLASS}"),
        "the ClusterSPIFFEID must carry className or it is silently ignored"
    );
    assert!(
        REGISTER_SH.contains("SPIRE_CLASS_NAME:-${SPIRE_NAMESPACE}-spire"),
        "the class name is derived from namespace and release"
    );
}

#[test]
fn the_assertion_lifetime_is_capped() {
    // Neither SPIFFE nor Kubernetes service accounts support replay
    // protection at the token endpoint, so upstream's guidance is a
    // ten-minute ceiling on the assertion.
    assert!(
        REGISTER_SH.contains("jwtTtl: 10m"),
        "the JWT-SVID TTL must be capped; it is a bearer credential"
    );
}

#[test]
fn the_provider_profile_asks_for_the_assertion_keycloak_accepts() {
    // Both strings are upstream's, from
    // keycloak-playground/federated-client-authentication/spiffe: the
    // client_assertion_type the token endpoint matches on, and an SVID
    // audience equal to the realm URL, which is what its fetch-jwt-svid.sh
    // asks SPIRE to mint.
    assert!(
        SPIFFE_PROFILE
            .contains("client_assertion_type: urn:ietf:params:oauth:client-assertion-type:jwt-spiffe"),
        "the profile must use the SPIFFE client assertion type, not jwt-bearer"
    );
    assert!(
        SPIFFE_PROFILE
            .contains(r#"jwt_svid_audience: "https://<keycloak-host>/realms/<realm>""#),
        "jwt_svid_audience must be the realm URL"
    );
    // An SVID minted for one audience and presented to another is refused,
    // and the message names neither.
    let aud = SPIFFE_PROFILE
        .lines()
        .find(|l| l.trim_start().starts_with("audience:"))
        .expect("the profile sets an audience");
    let svid_aud = SPIFFE_PROFILE
        .lines()
        .find(|l| l.trim_start().starts_with("jwt_svid_audience:"))
        .expect("the profile sets jwt_svid_audience");
    assert_eq!(
        aud.split_once(':').unwrap().1.trim(),
        svid_aud.split_once(':').unwrap().1.trim(),
        "audience and jwt_svid_audience must match"
    );
}

#[test]
fn the_fallback_and_the_spiffe_client_are_the_same_client() {
    // SENTINEL_AUTH switches between them by OVERWRITING the client in
    // Keycloak. Different client ids would leave two clients, one of them
    // stale, and the roles would silently come from whichever the provider
    // profile happened to name.
    const FALLBACK: &str = include_str!("../../../keycloak/realm-sentinel-client-secret.json");
    let fallback: serde_json::Value = serde_json::from_str(FALLBACK).unwrap();
    assert_eq!(fallback["clients"][0]["clientId"], "owl-sentinel-tf1");
    assert!(
        realm_spiffe_sub().ends_with("/sandbox/sentinel-tf1"),
        "the SPIFFE path and the fallback must describe the same sandbox"
    );
}

#[test]
fn the_desktop_app_has_its_own_public_client_with_pkce() {
    // RFC 8252: a native app cannot hold a secret, so it is a public
    // client authenticating with PKCE and a loopback redirect.
    //
    // Its own client, NOT a second redirect on owl-console, for two
    // reasons. A loopback redirect on the browser client would relax
    // the redirect policy for Celia and Diego, who have no desktop app
    // and no reason to pay for one. And `azp` is on every audit row, so
    // a separate client is what lets the trail say whether a call came
    // from a desktop or a browser.
    let realm = realm();
    let app = realm["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-app")
        .expect("the realm declares an owl-app client");

    assert_eq!(app["publicClient"], true, "a laptop cannot keep a secret");
    assert_eq!(app["attributes"]["pkce.code.challenge.method"], "S256");
    assert_eq!(app["serviceAccountsEnabled"], false);
    assert_eq!(app["directAccessGrantsEnabled"], false, "no password grant");

    // Loopback only, and a FIXED port. Keycloak would accept
    // `http://127.0.0.1*`, which matches any port and any path suffix on
    // the loopback interface -- a wider door than this needs.
    let uris: Vec<&str> = app["redirectUris"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap())
        .collect();
    assert!(!uris.is_empty());
    for u in &uris {
        assert!(
            u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:"),
            "redirect {u} is not a loopback address"
        );
        assert!(!u.contains('*'), "redirect {u} is a wildcard");
    }

    // It must carry the same claims the console does, or tokens reach
    // the MCP servers without unit, nation or compartments and every
    // tool refuses on data it cannot scope.
    let scopes: Vec<&str> = app["defaultClientScopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    // Only `owl-claims` is asserted. The export deliberately lists a
    // minimal set -- `roles`, `web-origins`, `acr` and `basic` are
    // Keycloak's own built-ins and it adds them itself. A realm import
    // carrying a `clientScopes` array REPLACES those built-ins, which is
    // the trap `realm_sanitize` and `keycloak_apply_client_scopes` in
    // scripts/lib-owl.sh exist to avoid; asserting them here would push
    // the file back towards that shape.
    assert!(scopes.contains(&"owl-claims"), "got {scopes:?}");

    // Same list as the console, whatever that list is: both carry a
    // person's identity to the same servers, and a desktop token that
    // resolved differently would be a second thing to reason about.
    let console = realm["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["clientId"] == "owl-console")
        .expect("owl-console");
    assert_eq!(app["defaultClientScopes"], console["defaultClientScopes"]);
}

#[test]
fn no_client_description_would_be_rejected_unsanitised() {
    // Keycloak stores a client description in a varchar(255) and a
    // longer one fails the whole import with an opaque 500 --
    // "value too long for type character varying(255)" appears only in
    // the server log. `realm_sanitize` in scripts/lib-owl.sh trims the
    // one offender; this test is here so a NEW client is not added
    // relying on that, because the sanitiser is a transport fix and the
    // file should be importable as written wherever it can be.
    const SANITISED: &[&str] = &["owl-sentinel-tf1"];
    for c in realm()["clients"].as_array().unwrap() {
        let id = c["clientId"].as_str().unwrap();
        if SANITISED.contains(&id) {
            continue;
        }
        let len = c["description"].as_str().unwrap_or_default().chars().count();
        assert!(len <= 255, "{id}'s description is {len} chars; Keycloak takes 255");
    }
}
