// SPDX-License-Identifier: Apache-2.0

//! Who the app thinks it is, read from the access token it is about to
//! use.
//!
//! Display only, and not a security boundary: the signature is not
//! checked here. The gateway and every MCP server check it for real --
//! this exists so the operator can see, before acting, whose authority
//! the next command carries. "Confirm the identity before acting"
//! is the first line of `persona.sh whoami` for the same reason: a
//! stale login looks identical until it does the wrong thing under
//! someone else's name.

use base64::Engine as _;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub display_name: Option<String>,
    pub username: Option<String>,
    pub subject: Option<String>,
    /// Realm roles, so a UI can show that Bruno holds `order-signer`
    /// and Amaya does not.
    pub roles: Vec<String>,
}

impl Identity {
    pub fn unknown() -> Self {
        Self::default()
    }

    /// What to put in the title bar.
    pub fn label(&self) -> String {
        self.display_name
            .clone()
            .or_else(|| self.username.clone())
            .or_else(|| self.subject.clone())
            .unwrap_or_else(|| "unknown".to_string())
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|r| r == role)
    }
}

/// Decode the claims of an OIDC access token. Returns an empty identity
/// rather than an error for anything unparseable: failing to greet
/// someone is not a reason to refuse to connect.
pub fn identity_from_access_token(token: &str) -> Identity {
    let Some(claims) = decode_jwt_claims(token) else {
        return Identity::unknown();
    };
    Identity {
        display_name: claims.get("name").and_then(Value::as_str).map(str::to_string),
        username: claims
            .get("preferred_username")
            .and_then(Value::as_str)
            .map(str::to_string),
        subject: claims.get("sub").and_then(Value::as_str).map(str::to_string),
        roles: claims
            .get("realm_access")
            .and_then(|r| r.get("roles"))
            .and_then(Value::as_array)
            .map(|roles| {
                roles
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn decode_jwt_claims(token: &str) -> Option<serde_json::Map<String, Value>> {
    let payload = token.split('.').nth(1)?;
    // URL-safe, unpadded: a JWT's base64url has its '=' stripped, and
    // the padded alphabet rejects it outright.
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .as_object()
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token shaped like Keycloak's, signed with nothing -- this code
    /// does not verify signatures, and a test that needed a real key
    /// would be testing Keycloak.
    fn token(claims: &str) -> String {
        let b64 =
            |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s.as_bytes());
        format!("{}.{}.{}", b64(r#"{"alg":"none"}"#), b64(claims), "sig")
    }

    #[test]
    fn reads_name_and_realm_roles() {
        let id = identity_from_access_token(&token(
            r#"{"name":"Bruno Sala","preferred_username":"bruno","sub":"abc",
                "realm_access":{"roles":["order-signer","owl-commander"]}}"#,
        ));
        assert_eq!(id.label(), "Bruno Sala");
        assert_eq!(id.username.as_deref(), Some("bruno"));
        assert!(id.has_role("order-signer"));
        assert!(!id.has_role("mcp-fires-user"));
    }

    #[test]
    fn garbage_is_an_unknown_identity_not_a_failure() {
        assert_eq!(identity_from_access_token("not-a-jwt"), Identity::unknown());
        assert_eq!(identity_from_access_token("").label(), "unknown");
    }
}
