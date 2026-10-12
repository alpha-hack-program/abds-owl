// SPDX-License-Identifier: Apache-2.0

//! The gateway a persona is registered against, read from their own
//! scope rather than from the process environment.

use openshell_bootstrap::GatewayMetadata;

use crate::error::Result;
use crate::scope::{read_json, Missing, Scope};

#[derive(Debug, Clone)]
pub struct GatewayContext {
    pub name: String,
    pub endpoint: String,
    pub metadata: GatewayMetadata,
}

impl GatewayContext {
    /// Load `<scope>/openshell/gateways/<gateway>/metadata.json`.
    ///
    /// `openshell_bootstrap::load_gateway_metadata` would do this, but
    /// only for whatever `XDG_CONFIG_HOME` says at the moment of the
    /// call. We reuse its `GatewayMetadata` type -- the file format is
    /// theirs, and decoding it with our own struct would drift.
    pub fn load(scope: &Scope) -> Result<Self> {
        let path = scope.require(scope.metadata_path(), Missing::Gateway)?;
        let metadata: GatewayMetadata = read_json(&path)?;
        Ok(Self {
            name: metadata.name.clone(),
            endpoint: metadata.gateway_endpoint.clone(),
            metadata,
        })
    }

    pub fn auth_mode(&self) -> &str {
        self.metadata.auth_mode.as_deref().unwrap_or("mtls")
    }

    /// Scopes to ask for when rotating the token. `offline_access` is
    /// the one that matters: without it Keycloak issues no refresh
    /// token, and the app works until the access token expires and then
    /// stops with no way back in but a browser.
    pub fn oidc_scopes(&self) -> Vec<String> {
        self.metadata
            .oidc_scopes
            .as_deref()
            .map(|s| s.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default()
    }
}
