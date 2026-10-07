//! Identity, roles, unit scope and compartments.
//!
//! Envoy validates the bearer token's signature and checks the per-server
//! `mcp-<server>-user` role before anything reaches the app. The app re-reads
//! the same payload — without verifying it again, exactly as upstream does —
//! and enforces the per-tool role, the unit scope and the compartments.
//!
//! The app's own `mcp-<server>-user` check is deliberate duplication: it keeps
//! the rules testable without an Envoy in front, and a server that is somehow
//! reached directly still refuses.

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use crate::error::{ErrorCode, OwlError, OwlResult};
use crate::seed::Seed;

/// What a token says about its bearer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    /// Authorized party: the OAuth client the token was minted for. Logged on
    /// every call so an after-action review can tell the console apart from a
    /// sandbox.
    #[serde(default)]
    pub azp: Option<String>,
    /// RFC 8693 actor claim. Phase 2 will use it to tell a human's own session
    /// from an agent running under that human's identity; scene 1 only records
    /// it.
    #[serde(default)]
    pub act: Option<serde_json::Value>,
    #[serde(default)]
    pub roles: BTreeSet<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub nation: Option<String>,
    #[serde(default)]
    pub compartments: BTreeSet<String>,
}

/// The JWT payload shape Keycloak produces for this realm.
#[derive(Debug, Deserialize)]
struct TokenPayload {
    sub: String,
    #[serde(default)]
    azp: Option<String>,
    #[serde(default)]
    act: Option<serde_json::Value>,
    #[serde(default)]
    realm_access: Option<RealmAccess>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    nation: Option<String>,
    #[serde(default)]
    compartments: Option<Vec<String>>,
    #[serde(default)]
    preferred_username: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RealmAccess {
    #[serde(default)]
    roles: Vec<String>,
}

impl Claims {
    /// Decode a bearer token's payload. The signature is **not** checked here:
    /// Envoy already did that, and re-verifying would mean shipping JWKS
    /// fetching into six servers for no extra assurance.
    pub fn decode_unverified(token: &str) -> OwlResult<Self> {
        let payload_b64 = token
            .trim()
            .strip_prefix("Bearer ")
            .unwrap_or(token)
            .trim()
            .split('.')
            .nth(1)
            .ok_or_else(|| OwlError::invalid("bearer token is not a JWT"))?;
        let bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| OwlError::invalid("bearer token payload is not base64url"))?;
        let payload: TokenPayload = serde_json::from_slice(&bytes)
            .map_err(|e| OwlError::invalid(format!("bearer token payload is not valid: {e}")))?;

        Ok(Self {
            // `sub` is a Keycloak UUID; the readable username is what an audit
            // reader wants, so prefer it when the realm projects it.
            sub: payload.preferred_username.unwrap_or(payload.sub),
            azp: payload.azp,
            act: payload.act,
            roles: payload
                .realm_access
                .unwrap_or_default()
                .roles
                .into_iter()
                .collect(),
            unit: payload.unit,
            nation: payload.nation,
            compartments: payload.compartments.unwrap_or_default().into_iter().collect(),
        })
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.roles.contains(role)
    }

    pub fn has_any_role(&self, roles: &[&str]) -> bool {
        roles.iter().any(|r| self.has_role(r))
    }

    pub fn holds_compartment(&self, compartment: &str) -> bool {
        self.compartments.contains(compartment)
    }

    /// Can this caller see a record carrying `compartment`?
    pub fn cleared_for(&self, compartment: Option<&str>) -> bool {
        compartment.is_none_or(|c| self.holds_compartment(c))
    }

    /// Unit scope: the caller's own unit, or anything below it.
    ///
    /// An identity with no unit (`diego`) fails scope everywhere; fires approval
    /// is the one place that does not ask.
    pub fn in_scope(&self, seed: &Seed, resource_unit: &str) -> bool {
        self.unit
            .as_deref()
            .is_some_and(|u| seed.unit_covers(u, resource_unit))
    }

    pub fn require_scope(&self, seed: &Seed, resource_unit: &str) -> OwlResult<()> {
        if self.in_scope(seed, resource_unit) {
            Ok(())
        } else {
            Err(OwlError::forbidden_scope(resource_unit))
        }
    }

    pub fn require_any_role(&self, roles: &[&str]) -> OwlResult<()> {
        if roles.is_empty() || self.has_any_role(roles) {
            Ok(())
        } else {
            Err(OwlError::forbidden_role(roles))
        }
    }

    /// A compact, non-secret description for the audit trail.
    pub fn audit_roles(&self) -> String {
        self.roles.iter().cloned().collect::<Vec<_>>().join(",")
    }
}

/// Realm roles that stand for "a staff officer or a commander" — the audience
/// for every planning tool.
pub const STAFF_OR_COMMANDER: &[&str] = &["staff", "commander"];

/// The realm role Envoy gates each server on.
pub fn server_role(server: &str) -> String {
    format!("{server}-user")
}

/// What a tool demands beyond its server role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleReq {
    /// Any caller that got past the server's Envoy RBAC.
    ServerOnly,
    /// At least one of these realm roles.
    AnyOf(&'static [&'static str]),
}

impl RoleReq {
    pub fn roles(self) -> &'static [&'static str] {
        match self {
            Self::ServerOnly => &[],
            Self::AnyOf(r) => r,
        }
    }

    pub fn check(self, claims: &Claims) -> OwlResult<()> {
        match self {
            Self::ServerOnly => Ok(()),
            Self::AnyOf(roles) => claims.require_any_role(roles),
        }
    }
}

/// Mint an unsigned token carrying these claims.
///
/// Test helper and demo aid only: the signature segment is the literal string
/// `unverified`. Nothing in OWL checks a signature — Envoy does, and Envoy
/// will reject this. Never let one of these out of a test or a local run.
pub fn demo_token(claims: &Claims) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload = serde_json::json!({
        "sub": claims.sub,
        "preferred_username": claims.sub,
        "azp": claims.azp.clone().unwrap_or_else(|| "owl-demo".to_string()),
        "act": claims.act,
        "realm_access": { "roles": claims.roles.iter().collect::<Vec<_>>() },
        "unit": claims.unit,
        "nation": claims.nation,
        "compartments": claims.compartments.iter().collect::<Vec<_>>(),
    });
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).expect("claims serialise"));
    format!("{header}.{payload}.unverified")
}

/// Expand the realm's composite roles the way Keycloak would.
///
/// Keeps the test identities and `keycloak/realm-export.json` in step: if a
/// composite changes there it must change here, and the realm test will say so.
pub fn expand_composites(roles: &[&str]) -> BTreeSet<String> {
    const MCP_SERVERS: [&str; 6] = [
        "mcp-fusion",
        "mcp-j2-intel",
        "mcp-j3-ops",
        "mcp-j4-logistics",
        "mcp-maneuver",
        "mcp-fires",
    ];
    let mut out = BTreeSet::new();
    for role in roles {
        out.insert((*role).to_string());
        match *role {
            "owl-sentinel" => {
                out.extend([
                    "mcp-fusion-user",
                    "mcp-j2-intel-user",
                    "mcp-j3-ops-user",
                    "mcp-j4-logistics-user",
                    "mcp-maneuver-user",
                    "j2-track-reader",
                    "j4-summary-reader",
                    "maneuver-calc",
                    "alert-writer",
                ]
                .map(String::from));
            }
            "staff" => {
                out.extend(MCP_SERVERS.map(server_role));
                out.extend(
                    [
                        "j2-source-access",
                        "coa-drafter",
                        "order-drafter",
                        "fires-evaluator",
                        "assessment-publisher",
                    ]
                    .map(String::from),
                );
            }
            "commander" => {
                out.extend(MCP_SERVERS.map(server_role));
                out.extend(
                    [
                        "coa-drafter",
                        "order-drafter",
                        "order-signer",
                        "fires-evaluator",
                        "fire-requester",
                    ]
                    .map(String::from),
                );
            }
            _ => {}
        }
    }
    out
}

/// The six scene identities, exactly as the realm grants them.
pub fn demo_claims(who: &str) -> Option<Claims> {
    let (sub, azp, roles, unit, compartments): (_, _, &[&str], Option<&str>, &[&str]) = match who {
        "sentinel" | "owl-sentinel-tf1" => (
            "owl-sentinel-tf1",
            "owl-sentinel-tf1",
            &["owl-sentinel"],
            Some("TF-1"),
            &[],
        ),
        // `openshell-user` is a platform role: it lets a human reach the
        // OpenShell gateway and run a sandbox. It confers nothing
        // operational, and only the two identities that get a sandbox hold
        // it -- Celia and diego work from the console, which never touches
        // OpenShell.
        "amaya" => (
            "amaya",
            "openshell-cli",
            &["staff", "openshell-user"],
            Some("TF-1"),
            &["HUMINT-RESTRICTED"],
        ),
        "bruno" => (
            "bruno",
            "owl-console",
            &["commander", "openshell-user"],
            Some("TF-1"),
            &[],
        ),
        "celia" => (
            "celia",
            "owl-console",
            &["commander", "fires-approver-tier-1-2"],
            Some("DIV-1"),
            &[],
        ),
        "diego" => (
            "diego",
            "owl-console",
            &["mcp-fires-user", "fires-approver-tier-3"],
            None,
            &[],
        ),
        "openshell-admin" => ("openshell-admin", "openshell-cli", &["openshell-admin"], None, &[]),
        _ => return None,
    };
    Some(Claims {
        sub: sub.to_string(),
        azp: Some(azp.to_string()),
        act: None,
        roles: expand_composites(roles),
        unit: unit.map(String::from),
        nation: Some("ESP".to_string()),
        compartments: compartments.iter().map(|s| s.to_string()).collect(),
    })
}

/// Outcome recorded for a call, per section 6.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    #[serde(rename = "ALLOWED")]
    Allowed,
    #[serde(rename = "DENIED")]
    Denied,
    #[serde(rename = "ERROR")]
    Error,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "ALLOWED",
            Self::Denied => "DENIED",
            Self::Error => "ERROR",
        }
    }

    pub fn for_error(code: ErrorCode) -> Self {
        if code.is_denial() {
            Self::Denied
        } else {
            Self::Error
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::seed;

    #[test]
    fn a_demo_token_round_trips_through_the_decoder() {
        let amaya = demo_claims("amaya").unwrap();
        let decoded = Claims::decode_unverified(&demo_token(&amaya)).unwrap();
        assert_eq!(decoded.sub, "amaya");
        assert_eq!(decoded.unit.as_deref(), Some("TF-1"));
        assert!(decoded.holds_compartment("HUMINT-RESTRICTED"));
        assert!(decoded.has_role("j2-source-access"));
        assert_eq!(decoded.roles, amaya.roles);
    }

    #[test]
    fn the_bearer_prefix_is_accepted() {
        let t = demo_token(&demo_claims("bruno").unwrap());
        assert_eq!(
            Claims::decode_unverified(&format!("Bearer {t}")).unwrap().sub,
            "bruno"
        );
    }

    #[test]
    fn garbage_tokens_are_an_invalid_argument_not_a_panic() {
        for bad in ["", "not-a-jwt", "a.!!!.c", "a.e30.c"] {
            let e = Claims::decode_unverified(bad);
            if bad == "a.e30.c" {
                // `{}` parses as JSON but has no `sub`.
                assert!(e.is_err());
            } else {
                assert_eq!(e.unwrap_err().code, ErrorCode::InvalidArgument, "{bad}");
            }
        }
    }

    #[test]
    fn composites_match_the_permission_matrix() {
        let sentinel = demo_claims("sentinel").unwrap();
        assert!(sentinel.has_role("alert-writer"));
        assert!(sentinel.has_role("j2-track-reader"));
        // The sentinel may read the picture but never plan or see sources.
        assert!(!sentinel.has_any_role(STAFF_OR_COMMANDER));
        assert!(!sentinel.has_role("j2-source-access"));
        assert!(!sentinel.has_role("fire-requester"));

        let amaya = demo_claims("amaya").unwrap();
        assert!(amaya.has_role("j2-source-access"));
        assert!(amaya.has_role("assessment-publisher"));
        // Amaya drafts; she never issues.
        assert!(!amaya.has_role("order-signer"));
        assert!(!amaya.has_role("fire-requester"));

        let bruno = demo_claims("bruno").unwrap();
        assert!(bruno.has_role("order-signer") && bruno.has_role("fire-requester"));
        // Bruno acts but does not see sources.
        assert!(!bruno.has_role("j2-source-access"));
        assert!(!bruno.has_role("alert-writer"));
    }

    #[test]
    fn unit_scope_runs_downwards_only() {
        let s = seed();
        let bruno = demo_claims("bruno").unwrap();
        assert!(bruno.in_scope(s, "TF-1") && bruno.in_scope(s, "CO-A"));
        assert!(!bruno.in_scope(s, "DIV-1"));

        // Celia at division sees the task force below her.
        assert!(demo_claims("celia").unwrap().in_scope(s, "TF-1"));

        // diego holds no unit, so it is out of scope everywhere.
        let diego = demo_claims("diego").unwrap();
        assert!(!diego.in_scope(s, "TF-1") && !diego.in_scope(s, "DIV-1"));
    }

    #[test]
    fn clearance_gates_only_compartmented_records() {
        let bruno = demo_claims("bruno").unwrap();
        assert!(bruno.cleared_for(None));
        assert!(!bruno.cleared_for(Some("HUMINT-RESTRICTED")));
        assert!(demo_claims("amaya").unwrap().cleared_for(Some("HUMINT-RESTRICTED")));
    }
}
