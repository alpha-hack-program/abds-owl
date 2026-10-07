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
    /// Base URLs of the six MCP servers, by short name.
    pub servers: Arc<std::collections::BTreeMap<String, String>>,
    /// Fusion's SSE feed, which the map subscribes to.
    pub events_url: String,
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
        events_url: format!("{}/events", servers["mcp-fusion"]),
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
