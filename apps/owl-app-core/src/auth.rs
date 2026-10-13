// SPDX-License-Identifier: Apache-2.0

//! OIDC on top of the login `openshell gateway login` (or
//! `scripts/headless-login.sh`) already left on disk.
//!
//! The app never runs a browser flow. It rotates an already-issued
//! refresh token, writing the result back to the same
//! `oidc_token.json` the CLI reads, so a long demo does not end with
//! the operator's own terminal logged out behind the app's back.
//!
//! OIDC only: the SDK's transport does not speak mTLS at all, so an
//! mTLS gateway is refused with a message that says so rather than
//! failing at connect with `transport error`.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use openshell_bootstrap::oidc_token::OidcTokenBundle;
use openshell_sdk::{oidc, AuthConfig, Refresh, RefreshError, RefreshedToken};

use crate::error::{OwlAppError, Result};
use crate::gateway::GatewayContext;
use crate::scope::{read_json, Missing, Scope};

/// Read a persona's stored login.
pub fn load_token(scope: &Scope) -> Result<OidcTokenBundle> {
    let path = scope.require(scope.oidc_token_path(), Missing::Login)?;
    read_json(&path)
}

/// How close to expiry a token has to be before it is rotated rather
/// than used.
///
/// Keycloak issues these for ten minutes here. A call that leaves at
/// T-5s arrives after the token has died, and the symptom -- a 401 from
/// Envoy with no body -- reads like a missing role. Sixty seconds
/// covers a gateway round trip, an exec cold start and the MCP
/// handshake's three requests.
const REFRESH_SKEW_S: u64 = 60;

/// A usable access token for `scope`, rotated first if it is about to
/// expire.
///
/// The SDK rotates its *own* copy, inside the client, for its own gRPC
/// calls. Nothing hands that copy out -- and the router needs the raw
/// token, because the MCP servers behind Envoy want a bearer header and
/// the sandbox is the only thing on this network that can reach them.
/// So this reads the same file the SDK's refresher writes back to, and
/// rotates it by the same path when it is stale. The two never fight:
/// both go through `store_token`, both keep the newest refresh token,
/// and a redundant rotation costs one round trip.
///
/// `now_unix` is a parameter rather than a clock read so the "still
/// fresh, use it" branch is testable without a Keycloak.
pub async fn access_token(scope: &Scope, gateway: &GatewayContext, now_unix: u64) -> Result<String> {
    let bundle = load_token(scope)?;
    let fresh_until = bundle.expires_at.unwrap_or(0);
    if fresh_until > now_unix.saturating_add(REFRESH_SKEW_S) {
        return Ok(bundle.access_token);
    }
    let rotated = rotate(
        scope.persona.name,
        &scope.oidc_token_path(),
        gateway.oidc_scopes(),
    )
    .await
    .map_err(|reason| OwlAppError::TokenRotation {
        persona: scope.persona.name.to_string(),
        reason,
    })?;
    Ok(rotated.access_token)
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// Build the SDK's auth config for this persona, wired for live token
/// rotation against their own token file.
pub fn resolve_auth(scope: &Scope, gateway: &GatewayContext) -> Result<AuthConfig> {
    if gateway.auth_mode() != "oidc" {
        return Err(OwlAppError::UnsupportedAuthMode {
            gateway: gateway.name.clone(),
            mode: gateway.auth_mode().to_string(),
        });
    }
    let bundle = load_token(scope)?;
    if bundle.refresh_token.is_none() {
        return Err(OwlAppError::NoRefreshToken {
            persona: scope.persona.name.to_string(),
        });
    }
    let refresher: Arc<dyn Refresh> = Arc::new(ScopedRefresher {
        persona: scope.persona.name.to_string(),
        token_path: scope.oidc_token_path(),
        scopes: gateway.oidc_scopes(),
    });
    Ok(AuthConfig::Oidc {
        token: bundle.access_token,
        expires_at: bundle.expires_at,
        refresh: Some(refresher),
    })
}

/// The SDK's [`Refresh`] contract, keyed by a file path instead of by a
/// gateway name.
///
/// `openshell_bootstrap::oidc_token::{load,store}_oidc_token` do exactly
/// this, but resolve the path from `XDG_CONFIG_HOME` at call time --
/// which in a process holding four personas at once would rotate
/// whichever one the environment happened to name, and write someone
/// else's token over it.
struct ScopedRefresher {
    persona: String,
    token_path: PathBuf,
    scopes: Vec<String>,
}

#[async_trait]
impl Refresh for ScopedRefresher {
    async fn refresh(&self) -> std::result::Result<RefreshedToken, RefreshError> {
        // Transient, not Terminal: Keycloak behind a route that is
        // briefly rolling is the common case, and a terminal error here
        // takes the whole app down mid-scene.
        let updated = rotate(&self.persona, &self.token_path, self.scopes.clone())
            .await
            .map_err(RefreshError::Transient)?;

        Ok(match updated.expires_at {
            Some(expires_at) => {
                RefreshedToken::new(updated.access_token).with_expires_at(expires_at)
            }
            None => RefreshedToken::new(updated.access_token),
        })
    }
}

/// Exchange the stored refresh token for a new bundle and write it back.
///
/// One implementation for two callers -- the SDK's [`Refresh`] hook and
/// [`access_token`] -- because they must write the same file the same
/// way. An earlier split would have had the router's rotation drop the
/// refresh token Keycloak had just rotated, logging the persona out of
/// their own terminal.
async fn rotate(
    persona: &str,
    token_path: &PathBuf,
    scopes: Vec<String>,
) -> std::result::Result<OidcTokenBundle, String> {
    let bundle: OidcTokenBundle = read_json(token_path)
        .map_err(|e| format!("cannot read {persona}'s stored login: {e}"))?;
    let refresh_token = bundle.refresh_token.clone().ok_or_else(|| {
        format!("{persona}'s stored login has no refresh token; run scripts/headless-login.sh")
    })?;

    let input =
        oidc::RefreshTokenInput::new(refresh_token.clone(), &bundle.issuer, &bundle.client_id)
            .with_scopes(scopes);
    let output = oidc::refresh_token(&input)
        .await
        .map_err(|e| e.to_string())?;

    let updated = OidcTokenBundle {
        access_token: output.access_token,
        // Keycloak rotates refresh tokens; keeping the old one when the
        // response omits it is the documented behaviour, and dropping
        // it would log the persona out at the next refresh.
        refresh_token: output.refresh_token.or(Some(refresh_token)),
        expires_at: output.expires_at,
        issuer: bundle.issuer,
        client_id: bundle.client_id,
    };
    // Best effort: a failed write costs one extra round trip next time,
    // which is not a reason to fail this refresh.
    let _ = store_token(token_path, &updated);
    Ok(updated)
}

/// Write a token bundle back, owner-readable only.
///
/// The CLI writes this file 0600 and so must we: it holds a refresh
/// token that is good for the whole offline_access lifetime, and a
/// mode-644 copy of it in a demo directory is a credential left on the
/// floor.
pub fn store_token(path: &PathBuf, bundle: &OidcTokenBundle) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(bundle).map_err(|source| OwlAppError::ParseFile {
        path: path.clone(),
        source,
    })?;
    std::fs::write(path, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle() -> OidcTokenBundle {
        OidcTokenBundle {
            access_token: "a".into(),
            refresh_token: Some("r".into()),
            expires_at: Some(42),
            issuer: "https://keycloak.example/realms/owl".into(),
            client_id: "openshell-cli".into(),
        }
    }

    /// A token with room left is handed back untouched. The rotating
    /// branch needs a Keycloak and is proven by the live run, not here;
    /// what a unit test can hold still is that a usable token is not
    /// thrown away -- an over-eager skew would mint a new token for
    /// every tool call the page makes.
    #[tokio::test]
    async fn a_token_with_time_left_is_used_as_it_stands() {
        let dir = tempfile::tempdir().unwrap();
        let scope = crate::Scope::resolve("amaya", |k| {
            (k == "OWL_PERSONA_ROOT").then(|| dir.path().display().to_string())
        })
        .unwrap();
        let mut bundle = bundle();
        bundle.expires_at = Some(10_000);
        store_token(&scope.oidc_token_path(), &bundle).unwrap();

        let gateway = GatewayContext {
            name: "owl".into(),
            endpoint: "https://gateway.example".into(),
            metadata: Default::default(),
        };
        // 10_000 - 60 is the last second that still counts as fresh.
        let token = access_token(&scope, &gateway, 9_000).await.unwrap();
        assert_eq!(token, "a");
    }

    #[test]
    fn a_stored_token_is_owner_only_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gateways/owl/oidc_token.json");
        store_token(&path, &bundle()).unwrap();

        let back: OidcTokenBundle = read_json(&path).unwrap();
        assert_eq!(back.refresh_token.as_deref(), Some("r"));
        assert_eq!(back.client_id, "openshell-cli");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "a refresh token must not be world-readable");
        }
    }
}
