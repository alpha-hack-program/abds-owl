//! Reading the openshell CLI's own files — gateway registration, OIDC
//! bundle, PEM material — leniently.
//!
//! Lenient is the point. These files belong to the openshell CLI, whose
//! chart this repo pins by version. A field appearing, moving or changing
//! type between versions must degrade to "unknown" in one row of
//! `owl-env status`, never to a hard failure that makes the command
//! useless exactly when something is already wrong.
//!
//! Nothing here returns key material. The private key is checked for its
//! PEM header and its file mode and is never parsed.

use std::path::Path;

use base64::Engine as _;
use serde_json::Value;

/// `gateways/<name>/metadata.json` — which cluster this registration is
/// against.
pub struct GatewayMetadata {
    pub endpoint: Option<String>,
    /// `oidc` for OWL; an mTLS-only gateway reports something else.
    pub auth_mode: Option<String>,
}

impl GatewayMetadata {
    pub fn read(path: &Path) -> Result<GatewayMetadata, String> {
        let value = read_json(path)?;
        Ok(GatewayMetadata {
            endpoint: string_field(&value, &["gateway_endpoint", "endpoint", "url"]),
            auth_mode: string_field(&value, &["auth_mode", "authMode"]),
        })
    }
}

/// `gateways/<name>/oidc_token.json` — what `openshell gateway login`
/// writes and `parrot` rotates in place.
pub struct OidcBundle {
    pub issuer: Option<String>,
    pub client_id: Option<String>,
    pub has_refresh_token: bool,
    /// Access-token expiry as a unix timestamp, from the bundle's own
    /// field when present, else from the JWT's `exp`.
    pub expires_at: Option<i64>,
    /// When the refresh token dies, if it is a JWT with an `exp`. This is
    /// what decides whether a login is merely expired (the CLI renews it)
    /// or stale (only a new login helps). Keycloak's SSO idle timeout is
    /// short, so a bundle opened the next day usually has a dead one.
    pub refresh_expires_at: Option<i64>,
    /// Who the access token actually belongs to.
    ///
    /// The most useful single fact in the report: an `oc-bruno` tree
    /// holding amaya's token passes every file-existence check and then
    /// fails downstream with "not a member of this workspace", which
    /// points nowhere near the cause.
    pub subject: Option<String>,
}

impl OidcBundle {
    pub fn read(path: &Path) -> Result<OidcBundle, String> {
        let value = read_json(path)?;
        let claims = string_field(&value, &["access_token", "accessToken"])
            .as_deref()
            .and_then(jwt_claims);

        let expires_at = value
            .get("expires_at")
            .or_else(|| value.get("expiresAt"))
            .and_then(as_unix_timestamp)
            .or_else(|| {
                claims
                    .as_ref()
                    .and_then(|c| c.get("exp"))
                    .and_then(as_unix_timestamp)
            });

        let refresh_expires_at = string_field(&value, &["refresh_token", "refreshToken"])
            .as_deref()
            .and_then(jwt_claims)
            .and_then(|c| c.get("exp").and_then(as_unix_timestamp));

        Ok(OidcBundle {
            issuer: string_field(&value, &["issuer", "iss"]),
            client_id: string_field(&value, &["client_id", "clientId"]),
            has_refresh_token: string_field(&value, &["refresh_token", "refreshToken"]).is_some(),
            expires_at,
            refresh_expires_at,
            subject: claims
                .as_ref()
                .and_then(|c| string_field(c, &["preferred_username", "email", "name", "sub"])),
        })
    }
}

/// Count the `-----BEGIN CERTIFICATE-----` blocks in a PEM file.
///
/// Deliberately a count and not a parse: `owl-env` would need an X.509
/// crate to read `notAfter`, and an expiry it cannot show is a smaller
/// loss than a parser in a tool that copies private keys. "0 certificates"
/// still catches the empty or truncated bundle, which is the failure that
/// actually happens.
pub fn count_certificates(path: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read: {e}"))?;
    Ok(text.matches("-----BEGIN CERTIFICATE-----").count())
}

/// True if the file looks like a PEM private key. A shape check only — key
/// material is never parsed and never printed.
pub fn looks_like_private_key(path: &Path) -> Result<bool, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read: {e}"))?;
    Ok(text.contains("PRIVATE KEY-----"))
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("not valid JSON: {e}"))
}

/// First of `keys` present as a non-empty string.
fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|k| value.get(*k))
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty())
        .map(str::to_string)
}

/// Accept a unix timestamp as a JSON number or as an RFC3339 string — both
/// shapes occur in these files, and guessing wrong would silently report
/// every token as "expiry unknown".
fn as_unix_timestamp(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(f) = value.as_f64() {
        return Some(f as i64);
    }
    let text = value.as_str()?;
    if let Ok(n) = text.parse::<i64>() {
        return Some(n);
    }
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.timestamp())
}

/// Decode a JWT's claims *without verifying it*. Verification needs the
/// issuer's JWKS and a network call; everything read here is advisory
/// display, and the gateway is the only party whose opinion of the
/// signature matters.
fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timestamps_parse_from_either_shape() {
        assert_eq!(as_unix_timestamp(&json!(1_760_000_000)), Some(1_760_000_000));
        assert_eq!(as_unix_timestamp(&json!("1760000000")), Some(1_760_000_000));
        assert_eq!(
            as_unix_timestamp(&json!("2026-10-08T12:00:00Z")),
            Some(1_791_460_800)
        );
        assert_eq!(as_unix_timestamp(&json!(null)), None);
    }

    #[test]
    fn a_jwt_payload_decodes_without_verification() {
        // {"preferred_username":"amaya","exp":1760000000}
        let token = "ignored.eyJwcmVmZXJyZWRfdXNlcm5hbWUiOiJhbWF5YSIsImV4cCI6MTc2MDAwMDAwMH0.sig";
        let claims = jwt_claims(token).expect("claims decode");
        assert_eq!(claims["preferred_username"], "amaya");
        assert_eq!(as_unix_timestamp(&claims["exp"]), Some(1_760_000_000));
    }

    #[test]
    fn a_token_that_is_not_a_jwt_yields_no_claims_rather_than_failing() {
        assert!(jwt_claims("opaque-token").is_none());
        assert!(jwt_claims("a.!!!not-base64!!!.c").is_none());
    }

    #[test]
    fn missing_and_empty_fields_read_as_absent() {
        let value = json!({ "issuer": "", "client_id": "openshell-cli" });
        assert_eq!(string_field(&value, &["issuer"]), None);
        assert_eq!(
            string_field(&value, &["client_id"]).as_deref(),
            Some("openshell-cli")
        );
    }

    #[test]
    fn certificates_are_counted_without_parsing_them() {
        let dir = std::env::temp_dir().join(format!("owl-env-pem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle = dir.join("ca.crt");
        std::fs::write(
            &bundle,
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n\
             -----BEGIN CERTIFICATE-----\nBBBB\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert_eq!(count_certificates(&bundle).unwrap(), 2);

        // An empty bundle is the failure that actually happens, and it
        // must read as zero rather than as an error.
        let empty = dir.join("empty.crt");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(count_certificates(&empty).unwrap(), 0);
        assert!(count_certificates(&dir.join("absent.crt")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
