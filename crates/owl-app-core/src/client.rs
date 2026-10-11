// SPDX-License-Identifier: Apache-2.0

//! One connected identity: the gateway, who it says you are, and the
//! sandboxes you can see.

use openshell_sdk::{ClientConfig, ListOptions, OpenShellClient, SandboxRef, WorkspaceRef};

use crate::auth::resolve_auth;
use crate::error::Result;
use crate::gateway::GatewayContext;
use crate::identity::{identity_from_access_token, Identity};
use crate::scope::Scope;

pub struct OwlClient {
    pub scope: Scope,
    pub gateway: GatewayContext,
    pub identity: Identity,
    inner: OpenShellClient,
}

impl OwlClient {
    /// Connect as the persona this scope names.
    ///
    /// Several of these can be alive in one process, which is the point:
    /// the scene is Amaya and Bruno acting in parallel against one
    /// shared clock.
    pub async fn connect(scope: Scope) -> Result<Self> {
        let gateway = GatewayContext::load(&scope)?;
        let auth = resolve_auth(&scope, &gateway)?;
        let identity = match &auth {
            openshell_sdk::AuthConfig::Oidc { token, .. } => identity_from_access_token(token),
            _ => Identity::unknown(),
        };

        let mut config = ClientConfig::new(gateway.endpoint.clone());
        config.auth = Some(auth);
        config.ca_cert = scope.ca_cert();
        let inner = OpenShellClient::connect(config).await?;

        Ok(Self {
            scope,
            gateway,
            identity,
            inner,
        })
    }

    /// The SDK client, for RPCs this crate does not wrap.
    pub fn sdk(&self) -> &OpenShellClient {
        &self.inner
    }

    /// The workspaces this identity is a member of.
    ///
    /// For the scene this is the membership check in one call: amaya
    /// sees `amaya` and nothing else. If she ever sees `bruno`, the
    /// "one workspace per identity" rule has been broken and she can
    /// exec as the man who holds `order-signer`.
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceRef>> {
        Ok(self
            .inner
            .list_workspaces(ListOptions::default())
            .collect_all()
            .await?)
    }

    /// The sandboxes in one workspace.
    pub async fn sandboxes(&self, workspace: &str) -> Result<Vec<SandboxRef>> {
        Ok(self
            .inner
            .workspace(workspace)
            .list_sandboxes(ListOptions::default())
            .collect_all()
            .await?)
    }

    /// The sandboxes in this persona's own workspace -- the ones the
    /// app will actually drive.
    pub async fn own_sandboxes(&self) -> Result<Vec<SandboxRef>> {
        self.sandboxes(self.scope.persona.workspace).await
    }
}
