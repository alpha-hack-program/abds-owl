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
        let bundle: OidcTokenBundle = read_json(&self.token_path).map_err(|e| {
            RefreshError::Terminal(format!(
                "cannot read {}'s stored login: {e}",
                self.persona
            ))
        })?;
        let refresh_token = bundle.refresh_token.clone().ok_or_else(|| {
            RefreshError::Terminal(format!(
                "{}'s stored login has no refresh token; run scripts/headless-login.sh",
                self.persona
            ))
        })?;

        let input =
            oidc::RefreshTokenInput::new(refresh_token.clone(), &bundle.issuer, &bundle.client_id)
                .with_scopes(self.scopes.clone());
        let output = oidc::refresh_token(&input)
            .await
            // Transient, not Terminal: Keycloak behind a route that is
            // briefly rolling is the common case, and a terminal error
            // here takes the whole app down mid-scene.
            .map_err(|e| RefreshError::Transient(e.to_string()))?;

        let updated = OidcTokenBundle {
            access_token: output.access_token.clone(),
            // Keycloak rotates refresh tokens; keeping the old one when
            // the response omits it is the documented behaviour, and
            // dropping it would log the persona out at the next refresh.
            refresh_token: output.refresh_token.clone().or(Some(refresh_token)),
            expires_at: output.expires_at,
            issuer: bundle.issuer,
            client_id: bundle.client_id,
        };
        // Best effort: a failed write costs one extra round trip next
        // time, which is not a reason to fail this refresh.
        let _ = store_token(&self.token_path, &updated);

        Ok(match output.expires_at {
            Some(expires_at) => {
                RefreshedToken::new(output.access_token).with_expires_at(expires_at)
            }
            None => RefreshedToken::new(output.access_token),
        })
    }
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
