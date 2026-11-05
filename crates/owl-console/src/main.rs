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
pub const ALERTS_HTML: &str = include_str!("../static/alerts.html");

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
    /// Base URLs of the six MCP servers, by short name -- all six the
    /// same shared Gateway URL when OWL_MCP_GATEWAY_URL is set, otherwise
    /// one in-cluster Service per server.
    pub servers: Arc<std::collections::BTreeMap<String, String>>,
    /// Set iff `servers` points at the shared Gateway rather than direct
    /// Services -- proxy::call needs this to know whether to translate a
    /// tool name into the gateway's `mcp_<server>_<tool>` form before
    /// calling it. See ServerId::gateway_tool_name.
    pub mcp_gateway: bool,
    /// Fusion's SSE feed, which the map subscribes to. Always the direct
    /// Service, even in gateway mode: /events is fusion's own bespoke
    /// endpoint, not an MCP tool, and the gateway has no route for it.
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
    // fusion's direct URL is needed for /events regardless of gateway
    // mode, so resolve it before the servers map can be overwritten.
    let fusion_direct_url = url_for(owl_core::ServerId::Fusion.name());

    let gateway_url = std::env::var("OWL_MCP_GATEWAY_URL").ok().filter(|s| !s.is_empty());
    let mcp_gateway = gateway_url.is_some();
    let servers: std::collections::BTreeMap<String, String> = match &gateway_url {
        Some(gw) => owl_core::ServerId::ALL
            .iter()
            .map(|s| (s.name().to_string(), gw.clone()))
            .collect(),
        None => owl_core::ServerId::ALL
            .iter()
            .map(|s| (s.name().to_string(), url_for(s.name())))
            .collect(),
    };

    let console = Console {
        oidc: Arc::new(oidc::Oidc::from_env()?),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?,
        stream_http: reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(30))
            .build()?,
        events_url: format!("{fusion_direct_url}/events"),
        agents_url: resolve_agents_url(&namespace, |k| std::env::var(k).ok()),
        servers: Arc::new(servers),
        mcp_gateway,
    };

    let app = Router::new()
        .route("/", get(index))
        .route("/alerts", get(alerts_page))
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

async fn alerts_page() -> Html<&'static str> {
    Html(ALERTS_HTML)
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

    /// The alert-lifecycle page reads three real tools, not a mock feed.
    /// A rename here with none in the markup is a page that calls nothing
    /// and renders an empty timeline with no error.
    ///
    /// The server names are checked against `ServerId::name()` itself, not
    /// hardcoded strings: this page shipped once calling `j3-ops`/`fires`
    /// instead of `mcp-j3-ops`/`mcp-fires`, and `/api/call/{server}/{tool}`
    /// answered 200 with `{"error":"no server called j3-ops"}` rather than
    /// a 404 a human would notice faster -- a plain string literal here
    /// would not have caught that, and would not catch the id being
    /// renamed again either.
    #[test]
    fn the_alerts_page_calls_the_three_tools_its_timeline_is_built_from() {
        let needles = [
            format!("call('{}', 'list_alerts'", owl_core::ServerId::J3Ops.name()),
            format!("call('{}', 'list_coas'", owl_core::ServerId::J3Ops.name()),
            format!("call('{}', 'list_fire_requests'", owl_core::ServerId::Fires.name()),
            "/api/me".to_string(),
        ];
        for needle in &needles {
            assert!(ALERTS_HTML.contains(needle.as_str()), "alerts.html lost its call to {needle}");
        }
    }

    /// The two pages link to each other. Neither route renames the other
    /// without this failing, which a bare `grep` at review time would not
    /// catch once the pages are two different files.
    #[test]
    fn the_console_and_the_alerts_page_link_to_each_other() {
        assert!(INDEX_HTML.contains(r#"href="/alerts""#), "the console lost its link to /alerts");
        assert!(ALERTS_HTML.contains(r#"href="/""#), "the alerts page lost its link back to the console");
    }

    /// The left column was deliberately cut down to id + severity; the full
    /// summary moved to a native tooltip rather than being dropped outright.
    /// A future edit that deletes the tooltip too would silently take the
    /// alert's description out of the page entirely.
    #[test]
    fn the_alert_description_survives_as_a_tooltip_not_inline_text() {
        assert!(
            ALERTS_HTML.contains("info.title = description"),
            "the alert row stopped setting a tooltip for its description"
        );
        assert!(
            !ALERTS_HTML.contains("alert-title"),
            "the old always-visible description block is back, undoing the column reduction"
        );
    }

    /// `COA selected` has no backend record (the commander decides in
    /// conversation, not through a tool call) -- it must stay out of the
    /// stage list rather than silently reappearing as a stage nothing ever
    /// populates.
    #[test]
    fn the_alerts_page_does_not_claim_a_coa_selected_stage() {
        assert!(!ALERTS_HTML.contains("coaSelected"));
        assert!(ALERTS_HTML.contains("has no backend record"));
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
        assert!(INDEX_HTML.contains(r#"<div id="out">Sign in to begin.</div>"#));
        assert!(INDEX_HTML.contains("const BOOT_PROMPT = 'Sign in to begin.';"));
    }

    /// `playwright/console-action.js` drives this page headlessly and
    /// `scripts/demo-console.sh` reads what it prints. Those selectors are
    /// in another directory, so nothing over there notices a rename here:
    /// an unattended run just reports "DISABLED" or times out.
    #[test]
    fn the_headless_harness_still_finds_every_control_it_clicks() {
        for id in ["btnSign", "btnFire", "btnApprove", "out", "coas", "whoami", "loginBtn"] {
            assert!(
                INDEX_HTML.contains(&format!("id=\"{id}\"")),
                "console-action.js clicks or reads #{id}"
            );
        }
        // Matched by text, not by id.
        assert!(INDEX_HTML.contains(">Evaluate the courses of action<"));
    }

    /// The decision used to be welded to TAI-2. It is now whatever the
    /// operation graphics carry, evaluated side by side, and the scene's
    /// own point — TAI-1 refused on timing — has to be visible as a result
    /// with its numbers rather than asserted in a caption.
    #[test]
    fn the_target_area_is_chosen_rather_than_compiled_in() {
        assert!(INDEX_HTML.contains("async function compareTargetAreas()"));
        // Every TAI the server reports, not a list kept in the page.
        assert!(INDEX_HTML.contains("graphics?.target_areas_of_interest"));
        // ... and the combination, which is what was actually asked for.
        assert!(INDEX_HTML.contains("function chooseOption(id)"));
        // The refusal is rendered from the evaluation the error carries.
        assert!(INDEX_HTML.contains("r.payload?.error?.details"));
        // The request carries whatever was chosen. One literal survives --
        // DEFAULT_TAI, for the headless harness that clicks the button
        // without comparing anything first -- and it is the only one.
        assert!(INDEX_HTML.contains("tai_id: tai, effect: FIRES_EFFECT,"));
        assert_eq!(
            INDEX_HTML.matches("'TAI-2'").count(),
            1,
            "a target area is being named somewhere other than DEFAULT_TAI"
        );
    }

    /// No commander reads a payload. A result is a headline, named facts
    /// and a verdict; the payload sits behind a disclosure that starts
    /// closed. Losing either half loses the audience: the raw view is the
    /// provenance story, the rendered one is the whole point of the page.
    #[test]
    fn results_are_rendered_and_the_evidence_is_one_click_away() {
        assert!(INDEX_HTML.contains("<summary>show the evidence</summary>"));
        // Closed by default: no `open` attribute on the disclosure.
        assert!(!INDEX_HTML.contains("<details class=\"evidence\" open"));
        assert!(INDEX_HTML.contains("function refusalHeadline(err)"));
        assert!(INDEX_HTML.contains("function provenance(tool, payload, when)"));
        // Nothing may print a payload at a human as its primary form.
        assert!(
            !INDEX_HTML.contains("out.textContent = JSON.stringify"),
            "the payload dump is back"
        );
    }

    /// `PowerRange` has no constructor that drops the uncertainty and the
    /// page must not either: 0.80 alone hides that the same evidence
    /// allows 0.88.
    #[test]
    fn a_range_is_printed_as_a_range() {
        assert!(INDEX_HTML.contains("`${n2(r.nominal)} [${n2(r.range[0])}, ${n2(r.range[1])}]`"));
        // A pair with no nominal behind it is never given one.
        assert!(INDEX_HTML.contains("const fmtBand ="));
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
