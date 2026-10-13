// SPDX-License-Identifier: Apache-2.0

//! The desktop app's local router.
//!
//! An axum router inside the app's own process, bound to loopback,
//! serving the contract `owl-console`'s page already speaks: `/api/me`,
//! `/api/events`, `/api/agents`, `/api/call/{server}/{tool}`. Every
//! call that page makes is relative, so it resolves against whoever
//! served it and the page works unchanged in a window.
//!
//! WHY A ROUTER RATHER THAN TAURI COMMANDS
//!
//! The page is 1300 lines of proven UI. Reaching it through
//! `window.__TAURI__.invoke` would mean rewriting every one of its
//! fetches and then maintaining two copies of the result -- the exact
//! drift the console's own tests exist to prevent. The shell stays
//! thin: it opens a window on `http://127.0.0.1:8765` and does nothing
//! else.
//!
//! WHY LOOPBACK
//!
//! This router answers with the operator's authority and asks for no
//! credential of its own: anything that can reach the port can sign in
//! her name. `127.0.0.1` keeps it off the LAN. See
//! [`resolve_bind_address`].
//!
//! HOW IT REACHES THE MCP SERVERS -- the thing that shaped this crate
//!
//! It does not, directly. The six `mcp-*` Services are `ClusterIP` and
//! carry no Route: from a laptop there is no address to call at all.
//! Confirmed on the live cluster -- `oc get route -n owl` lists
//! `openshell`, `owl-console` and `owl-audit-dashboard`, and nothing
//! else. So every MCP call is made from **inside the operator's own
//! sandbox**, over the one transport the app already owns and the demo
//! already blesses: a streamed `exec`. See [`mcp`].
//!
//! The audit dashboard is the exception, because it has a Route: that
//! one is fetched straight from the laptop. See [`agents`].

pub mod agent;
pub mod agents;
pub mod mcp;
pub mod me;
pub mod page;
pub mod sandbox;

use std::sync::Arc;

use axum::Router;
use axum::response::{Html, Redirect};
use axum::routing::{get, post};
use owl_app_core::{AgentSettings, GatewayContext, OwlClient, Persona, Scope};

/// The port the window loads and the one the page's relative URLs
/// resolve against.
///
/// Fixed rather than ephemeral for two reasons. An operator debugging a
/// blank window needs an address they can curl without reading a log
/// line first; and the realm's public `owl-app` client registers
/// `http://127.0.0.1:8765/callback` as its redirect, so if a browser
/// login is ever needed the port is already the right one. It is not
/// needed today -- see [`mcp`], "which token".
pub const DEFAULT_PORT: u16 = 8765;

/// Everything a request handler needs. Cheap to clone -- one `Arc`.
#[derive(Clone)]
pub struct App(Arc<Inner>);

pub struct Inner {
    /// Who this window is. One persona per process: the scope is a
    /// value, so several could coexist, but a window has one title bar
    /// and one operator behind it.
    pub persona: &'static Persona,
    pub scope: Scope,
    pub gateway: GatewayContext,
    pub client: OwlClient,
    /// The namespace the MCP Services live in, as seen from inside the
    /// sandbox.
    pub namespace: String,
    /// `https://.../api/graph`, or `None` when nothing told us where
    /// the audit dashboard is. `None` is a reason the panel can print,
    /// not a crash.
    pub agents_url: Option<String>,
    /// For the audit dashboard only. Everything else goes through the
    /// sandbox.
    pub http: reqwest::Client,
    /// Base URL, model and auditor settings for the STAFF agent, the
    /// same ones `scripts/persona.sh <p> agent` passes.
    pub agent: AgentSettings,
    /// Serialises token rotation. See [`Inner::bearer`].
    rotating: tokio::sync::Mutex<()>,
}

impl Inner {
    /// A usable bearer token for this persona, one rotation at a time.
    ///
    /// The page makes several calls at once -- boot alone fires four,
    /// and three timers poll behind them -- so without this lock two of
    /// them can decide the token is stale in the same instant and
    /// present the same refresh token to Keycloak twice. With "revoke
    /// refresh token" on, the realm treats the second as replay and
    /// logs the persona out of their own terminal as well as the app.
    /// The lock costs nothing: the second caller finds the file already
    /// rotated and does no round trip at all.
    pub async fn bearer(&self) -> owl_app_core::Result<String> {
        let _one_at_a_time = self.rotating.lock().await;
        owl_app_core::access_token(&self.scope, &self.gateway, owl_app_core::unix_now()).await
    }
}

impl App {
    pub fn new(inner: Inner) -> Self {
        Self(Arc::new(inner))
    }

    pub fn inner(&self) -> &Inner {
        &self.0
    }
}

impl std::ops::Deref for App {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

/// Connect as `persona` and build the state the router runs on.
///
/// The environment lookup is injected, not read here, for the rule in
/// AGENTS.md: no test may read or write process environment, and this
/// is the function a test would most like to call.
pub async fn connect(persona: &str, get: impl Fn(&str) -> Option<String>) -> anyhow::Result<App> {
    let scope = Scope::resolve(persona, &get)?;
    let gateway = GatewayContext::load(&scope)?;
    let client = OwlClient::connect(scope.clone()).await?;
    let namespace = get("OPENSHELL_NAMESPACE")
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "owl".to_string());

    Ok(App::new(Inner {
        persona: scope.persona,
        agents_url: agents::resolve_agents_url(&namespace, &get),
        scope,
        gateway,
        client,
        namespace,
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()?,
        agent: AgentSettings::resolve(&get),
        rotating: tokio::sync::Mutex::new(()),
    }))
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/healthz", get(|| async { "ok" }))
        // The page's header carries both, and neither means anything
        // here: the app is already signed in, as whoever ran it, with
        // the session `scripts/headless-login.sh` left on disk. Sending
        // them back to the page is less confusing than a 404 and more
        // honest than pretending to log somebody out of a file.
        .route("/login", get(|| async { Redirect::to("/") }))
        .route("/logout", get(|| async { Redirect::to("/") }))
        .route("/api/me", get(me::me))
        .route("/api/events", get(mcp::events))
        .route("/api/agents", get(agents::agents))
        .route("/api/call/{server}/{tool}", post(mcp::call))
        // The one route the console has no equivalent for, and the
        // reason the app exists. See `agent`.
        .route("/api/agent/stream", get(agent::stream))
        .with_state(app)
}

async fn index() -> Html<String> {
    Html(page::page())
}

/// Loopback unless somebody insists otherwise, and a loud comment about
/// why.
///
/// This router answers every request with the operator's own token and
/// authenticates nobody. On `0.0.0.0` that is an unauthenticated
/// `sign_order` endpoint on the conference wifi. `OWL_APP_BIND` exists
/// for a developer testing from a VM and for nothing else.
pub fn resolve_bind_address(get: impl Fn(&str) -> Option<String>) -> String {
    get("OWL_APP_BIND")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| format!("127.0.0.1:{DEFAULT_PORT}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_bind_is_loopback() {
        assert_eq!(resolve_bind_address(|_| None), "127.0.0.1:8765");
    }

    #[test]
    fn an_empty_override_is_not_an_address() {
        // `export OWL_APP_BIND=` in a shell leaves it set and empty.
        // Taking that literally binds nothing and the window is blank.
        assert_eq!(
            resolve_bind_address(|k| (k == "OWL_APP_BIND").then(|| "  ".to_string())),
            "127.0.0.1:8765"
        );
    }

    #[test]
    fn an_override_is_honoured() {
        assert_eq!(
            resolve_bind_address(|k| (k == "OWL_APP_BIND").then(|| "0.0.0.0:9000".to_string())),
            "0.0.0.0:9000"
        );
    }
}
