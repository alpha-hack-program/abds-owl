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
pub mod transcript;

use std::sync::Arc;

use axum::Router;
use axum::response::{Html, Redirect};
use axum::routing::{get, post};
use owl_app_core::{AgentSettings, GatewayContext, OwlClient, Persona, Scope};

/// The port the window loads and the one the page's relative URLs
/// resolve against.
///
/// RESERVED, not the default. The default is an ephemeral port.
///
/// This was the fixed default, and that was wrong. The justification
/// was the realm's public `owl-app` client, which registers
/// `http://127.0.0.1:8765/callback` -- but the app does no browser
/// login at all (see [`mcp`], "which token"), so the one reason to pin
/// it applies to no code path that exists.
///
/// Meanwhile it broke something the core went to trouble to allow.
/// `owl_app_core`'s `Scope` carries each persona's XDG scope as a value
/// precisely because "one process is several people at once"; a fixed
/// port then made two windows impossible, and
///
/// ```text
/// cannot bind 127.0.0.1:8765: Address already in use
/// ```
///
/// is what an operator got for trying to watch Amaya draft while Bruno
/// signs -- which is the demo, not a convenience.
///
/// Kept as a constant so the number survives for the day a browser flow
/// lands and the redirect has to match. Set `OWL_APP_BIND` to use it.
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
    /// The shared MCP Gateway's base URL (no `/mcp` suffix), e.g.
    /// `https://owl-mcp.<apps-domain>`, if the environment names one.
    /// `None` keeps `mcp::call` on the direct per-server Services, same
    /// as before this existed -- see `mcp::mcp_url`. Never used for
    /// `mcp::events`: fusion's own `/events` feed is not an MCP tool and
    /// the gateway has no route for it, gateway mode or not.
    pub mcp_gateway_url: Option<String>,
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
    let mcp_gateway_url = get("OWL_MCP_GATEWAY_URL")
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty());

    Ok(App::new(Inner {
        persona: scope.persona,
        agents_url: agents::resolve_agents_url(&namespace, &get),
        scope,
        gateway,
        client,
        namespace,
        mcp_gateway_url,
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
        // Port 0: the OS picks a free one. Callers must report
        // `listener.local_addr()`, never this string -- it still says
        // ":0" after binding, and a window opened on it is blank.
        .unwrap_or_else(|| "127.0.0.1:0".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_bind_is_loopback_and_ephemeral() {
        // Ephemeral by default, so two personas can have a window each.
        assert_eq!(resolve_bind_address(|_| None), "127.0.0.1:0");
    }

    #[test]
    fn an_empty_override_is_not_an_address() {
        // `export OWL_APP_BIND=` in a shell leaves it set and empty.
        // Taking that literally binds nothing and the window is blank.
        assert_eq!(
            resolve_bind_address(|k| (k == "OWL_APP_BIND").then(|| "  ".to_string())),
            "127.0.0.1:0"
        );
    }

    #[test]
    fn two_windows_get_two_ports() {
        // The reason the default changed. A fixed port made the second
        // window die with "Address already in use", and two windows at
        // once -- Amaya drafting while Bruno signs -- is the demo.
        let a = resolve_bind_address(|_| None);
        assert!(a.ends_with(":0"), "{a}");
        assert_eq!(a, resolve_bind_address(|_| None));
    }

    #[test]
    fn the_reserved_port_is_still_reachable_on_purpose() {
        // Kept for the day a browser login lands: the realm's public
        // owl-app client registers http://127.0.0.1:8765/callback and
        // the redirect would have to match. Until then it is opt-in.
        assert_eq!(DEFAULT_PORT, 8765);
        assert_eq!(
            resolve_bind_address(|k| {
                (k == "OWL_APP_BIND").then(|| format!("127.0.0.1:{DEFAULT_PORT}"))
            }),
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
