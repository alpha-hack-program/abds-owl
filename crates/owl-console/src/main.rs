//! The ops console.
//!
//! One page: the map, the alert banner with its severity basis, a countdown
//! to the latest decision time, the COA package with its citations, and the
//! three buttons that commit a commander to something.
//!
//! The console holds no authority of its own. It logs a human in against
//! Keycloak and forwards that human's token to the MCP servers; signing an
//! order from here is the same call, with the same role check, as signing it
//! from a terminal. Function over styling throughout.

mod oidc;
mod proxy;

use std::sync::Arc;

use axum::Router;
use axum::response::Html;
use axum::routing::{get, post};
use owl_core::init_tracing;

pub const INDEX_HTML: &str = include_str!("../static/index.html");

#[derive(Clone)]
pub struct Console {
    pub oidc: Arc<oidc::Oidc>,
    pub http: reqwest::Client,
    /// A second client for the SSE relay, with NO total request timeout.
    ///
    /// `Client::timeout` covers reading the body too, and an SSE body never
    /// ends: the relay was being cut every 30 seconds and the map froze for
    /// the three seconds it took to reconnect. A read timeout is the right
    /// shape of limit here — fusion sends a frame a second, so silence means
    /// a dead link, which is what the DDIL switch is meant to look like.
    pub stream_http: reqwest::Client,
    /// Base URLs of the six MCP servers, by short name.
    pub servers: Arc<std::collections::BTreeMap<String, String>>,
    /// Fusion's SSE feed, which the map subscribes to.
    pub events_url: String,
    /// The audit dashboard's graph endpoint: which agents are still beating.
    pub agents_url: String,
}

/// Where agent heartbeats come from.
///
/// The session auditor pushes them to Thanos and the audit dashboard already
/// aggregates them, so the console reads that aggregate rather than learning
/// to speak PromQL. Taking a lookup rather than reading the environment keeps
/// this testable; `OWL_AUDIT_DASHBOARD_URL` overrides the in-cluster Service.
pub fn resolve_agents_url(namespace: &str, get: impl Fn(&str) -> Option<String>) -> String {
    let base = get("OWL_AUDIT_DASHBOARD_URL")
        .map(|raw| raw.trim().trim_end_matches('/').to_string())
        .filter(|raw| !raw.is_empty())
        .unwrap_or_else(|| {
            format!("http://owl-audit-dashboard.{namespace}.svc.cluster.local:8080")
        });
    format!("{base}/api/graph")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("owl-console");

    let namespace = std::env::var("OWL_NAMESPACE").unwrap_or_else(|_| "owl".to_string());
    let url_for = |short: &str| -> String {
        let env_key = format!("OWL_{}_URL", short.to_uppercase().replace('-', "_"));
        std::env::var(env_key)
            .unwrap_or_else(|_| format!("http://{short}.{namespace}.svc.cluster.local:8000"))
    };
    let servers: std::collections::BTreeMap<String, String> = owl_core::ServerId::ALL
        .iter()
        .map(|s| (s.name().to_string(), url_for(s.name())))
        .collect();

    let console = Console {
        oidc: Arc::new(oidc::Oidc::from_env()?),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?,
        stream_http: reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(30))
            .build()?,
        events_url: format!("{}/events", servers["mcp-fusion"]),
        agents_url: resolve_agents_url(&namespace, |k| std::env::var(k).ok()),
        servers: Arc::new(servers),
    };

    let app = Router::new()
        .route("/", get(index))
        .route("/healthz", get(|| async { "ok" }))
        .route("/login", get(oidc::login))
        .route("/callback", get(oidc::callback))
        .route("/logout", get(oidc::logout))
        .route("/api/me", get(proxy::me))
        .route("/api/events", get(proxy::events))
        .route("/api/agents", get(proxy::agents))
        .route("/api/call/{server}/{tool}", post(proxy::call))
        .with_state(console);

    let addr = std::env::var("BIND_ADDRESS").unwrap_or_else(|_| "0.0.0.0:8070".to_string());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "ops console listening");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No test may read the process environment, so the lookup is injected.
    #[test]
    fn the_agents_url_defaults_to_the_in_cluster_dashboard() {
        assert_eq!(
            resolve_agents_url("owl", |_| None),
            "http://owl-audit-dashboard.owl.svc.cluster.local:8080/api/graph"
        );
    }

    #[test]
    fn a_configured_dashboard_wins_and_keeps_one_slash() {
        let url = resolve_agents_url("owl", |k| {
            (k == "OWL_AUDIT_DASHBOARD_URL").then(|| "https://dash.example/ ".to_string())
        });
        assert_eq!(url, "https://dash.example/api/graph");
    }

    /// The page polls these; a rename here with none in the HTML is a map
    /// that stops moving and says nothing.
    #[test]
    fn the_page_subscribes_to_the_feed_and_polls_the_heartbeats() {
        assert!(INDEX_HTML.contains("/api/events"));
        assert!(INDEX_HTML.contains("/api/agents"));
    }

    /// Boot must not overwrite a result the human already asked for, and it
    /// decides that by comparing the box against the prompt the markup
    /// starts with. Two copies of one string, so they are pinned together.
    #[test]
    fn the_boot_prompt_in_the_markup_is_the_one_the_script_compares_with() {
        assert!(INDEX_HTML.contains(">Sign in to begin.</pre>"));
        assert!(INDEX_HTML.contains("const BOOT_PROMPT = 'Sign in to begin.';"));
    }

    /// The map takes the screen's height and the page does not scroll; the
    /// map is moved and magnified by shifting its viewBox. Nothing else
    /// here would notice a page that started scrolling again or a map that
    /// could no longer be dragged.
    #[test]
    fn the_map_fills_the_viewport_and_can_be_panned_and_zoomed() {
        assert!(INDEX_HTML.contains("display: flex; flex-direction: column; overflow: hidden;"));
        assert!(INDEX_HTML.contains("initMapControls();"));
        for hook in ["wheel", "pointerdown", "pointermove", "keydown"] {
            assert!(
                INDEX_HTML.contains(&format!("addEventListener('{hook}'")),
                "the map lost its {hook} handler"
            );
        }
        assert!(INDEX_HTML.contains("function resetView()"));
    }

    /// Glyph sizes are divided by the zoom; world quantities are not. Lose
    /// that and zooming in magnifies two overlapping labels by exactly as
    /// much as it separates them, which is the whole reason to zoom.
    #[test]
    fn glyphs_scale_with_the_zoom_and_kilometres_do_not() {
        assert!(INDEX_HTML.contains("const px = n => n * (view.w / VIEW);"));
        // The server's own uncertainty formula, drawn in kilometres.
        assert!(INDEX_HTML.contains("const unc = (t.speed_kmh ?? 0) * (age / 60);"));
        assert!(INDEX_HTML.contains("Math.max(px(3), x(unc))"));
    }

    /// Four sandboxes were running, one appeared in the panel, and the
    /// panel looked broken. It was right: only a `scripts/09` sandbox
    /// carries the auditor. The caveat is what makes that readable.
    #[test]
    fn the_heartbeat_panel_says_what_it_is_a_list_of() {
        assert!(INDEX_HTML.contains("const AGENTS_SCOPE_NOTE ="));
        assert!(INDEX_HTML.contains("scripts/09 carries the session auditor"));
        // An age a human reads, computed server-side by humanize_age.
        assert!(INDEX_HTML.contains("a.age_text"));
    }
}
