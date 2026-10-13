// SPDX-License-Identifier: Apache-2.0

//! `GET /api/agents`: which agents are still sending a heartbeat.
//!
//! The one thing in this router fetched from the laptop rather than
//! from inside the sandbox, because it is the one thing with a Route.
//! The session auditor pushes `agent_turn_heartbeat` to Thanos, the
//! audit dashboard aggregates it per sandbox, and this reduces that
//! graph to the question the panel asks.
//!
//! The dashboard is optional (`scripts/09`). When it is not there this
//! is a 503 carrying a reason, and the page prints the reason instead
//! of showing nothing.
//!
//! The shape below is `owl-console`'s `summarize_agents`, which the
//! page is built around. It is reimplemented rather than imported for
//! the reason in `apps/Cargo.toml`; the tests pin the two halves
//! together where it matters.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::App;

/// Where the audit dashboard is, from the laptop.
///
/// In-cluster the console uses a Service DNS name, which resolves to
/// nothing out here. The Route is `owl-audit-dashboard-<ns>.<apps
/// domain>`, and `CLUSTER_APPS_DOMAIN` is already in `.env` because
/// every other script needs it. With neither that nor an explicit URL
/// there is no honest guess to make, so this is `None` and the panel
/// says so.
pub fn resolve_agents_url(namespace: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    let value = |key: &str| get(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let base = match value("OWL_AUDIT_DASHBOARD_URL") {
        Some(url) => url.trim_end_matches('/').to_string(),
        None => format!(
            "https://owl-audit-dashboard-{namespace}.{}",
            value("CLUSTER_APPS_DOMAIN")?
        ),
    };
    Some(format!("{base}/api/graph"))
}

pub async fn agents(State(app): State<App>) -> Response {
    let Some(url) = app.agents_url.clone() else {
        return unavailable(
            None,
            "nothing says where the audit dashboard is. Set CLUSTER_APPS_DOMAIN (it is in .env) \
             or OWL_AUDIT_DASHBOARD_URL."
                .to_string(),
        );
    };
    let reason = |r: String| unavailable(Some(url.clone()), r);
    match app.http.get(&url).send().await {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(graph) => axum::Json(summarize(&graph, unix_now())).into_response(),
            Err(e) => reason(format!("the dashboard sent something unexpected: {e}")),
        },
        Ok(r) => reason(format!("the dashboard answered {}", r.status())),
        Err(e) => reason(e.to_string()),
    }
}

fn unavailable(source: Option<String>, reason: String) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "error": "no agent heartbeats",
            "reason": reason,
            "source": source,
        })),
    )
        .into_response()
}

fn unix_now() -> i64 {
    i64::try_from(owl_app_core::unix_now()).unwrap_or(i64::MAX)
}

/// An age a human reads at a glance. `117659s ago` is true and useless:
/// it was a day and a half, and the panel read as if the sandbox were
/// merely a little behind.
fn humanize_age(seconds: i64) -> String {
    match seconds {
        s if s < 0 => "in the future".to_string(),
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h {}m", s / 3600, (s % 3600) / 60),
        s => format!("{}d {}h", s / 86_400, (s % 86_400) / 3600),
    }
}

/// Who is alive, how long since their last beat, and how risky the
/// auditor thinks they are.
///
/// The dashboard's own `generated_at_unix` wins over this machine's
/// clock, because it is the clock `last_seen_unix` was measured on --
/// and a laptop's clock is a good deal further from the cluster's than
/// a pod's is.
///
/// Two counts travel with the list because the list alone misleads: a
/// row means "this sandbox reported a turn at some point", not "this
/// sandbox exists". Only a `scripts/09` sandbox carries the auditor,
/// and the dashboard never drops one once seen.
fn summarize(graph: &Value, fallback_now: i64) -> Value {
    let stale_after = graph["heartbeat_stale_secs"].as_i64().unwrap_or(90);
    let now = graph["generated_at_unix"].as_i64().unwrap_or(fallback_now);
    let mut agents: Vec<Value> = graph["sandboxes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|s| {
            let last_seen = s["last_seen_unix"].as_i64().unwrap_or(0);
            let seconds_ago = (now - last_seen).max(0);
            // last_seen 0 is "there is a node for this sandbox but no
            // beat behind it". Aging that against the epoch prints
            // "20440d", which looks like a parsing bug, not an absence.
            let never = last_seen <= 0;
            json!({
                "workspace": s["workspace"],
                "sandbox": s["sandbox"],
                "agent": s["agent"],
                "last_seen_unix": last_seen,
                "seconds_ago": seconds_ago,
                "age_text": if never { "never".to_string() } else { humanize_age(seconds_ago) },
                "alive": !never && seconds_ago <= stale_after,
                "risk_level": s["risk_level"],
                "risk_score": s["risk_score"],
                "mcp_servers": s["mcp_servers"],
            })
        })
        .collect();
    agents.sort_by(|a, b| a["sandbox"].as_str().cmp(&b["sandbox"].as_str()));
    let live = agents.iter().filter(|a| a["alive"] == true).count();
    let newest = agents
        .iter()
        .filter_map(|a| a["last_seen_unix"].as_i64())
        .filter(|&t| t > 0)
        .max();
    json!({
        "agents": agents,
        "live": live,
        "reporting": agents.len(),
        "newest_seen_unix": newest,
        "newest_age_text": newest.map(|t| humanize_age((now - t).max(0))),
        "stale_after_s": stale_after,
        "as_of_unix": now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn the_route_is_built_from_the_apps_domain() {
        assert_eq!(
            resolve_agents_url("owl", env(&[("CLUSTER_APPS_DOMAIN", "apps.example.com")])).unwrap(),
            "https://owl-audit-dashboard-owl.apps.example.com/api/graph"
        );
    }

    #[test]
    fn an_explicit_url_wins_and_keeps_one_slash() {
        let url = resolve_agents_url(
            "owl",
            env(&[
                ("CLUSTER_APPS_DOMAIN", "apps.example.com"),
                ("OWL_AUDIT_DASHBOARD_URL", "https://dash.example/ "),
            ]),
        );
        assert_eq!(url.unwrap(), "https://dash.example/api/graph");
    }

    /// The console falls back to a `svc.cluster.local` name. Out here
    /// that resolves to nothing, and a panel reporting "connection
    /// refused" against an address that could never have worked sends
    /// someone debugging DNS. Say what is missing instead.
    #[test]
    fn with_no_domain_there_is_no_guess() {
        assert!(resolve_agents_url("owl", |_| None).is_none());
        assert!(resolve_agents_url("owl", env(&[("CLUSTER_APPS_DOMAIN", " ")])).is_none());
    }

    fn graph() -> Value {
        json!({
            "generated_at_unix": 1_000_000,
            "heartbeat_stale_secs": 90,
            "sandboxes": [
                { "workspace": "bruno", "sandbox": "bruno-tf1", "agent": "claude",
                  "last_seen_unix": 999_980, "risk_score": 0.0, "risk_level": "none" },
                { "workspace": "amaya", "sandbox": "amaya-tf1", "agent": "claude",
                  "last_seen_unix": 999_000, "risk_score": 2.0, "risk_level": "high" },
            ],
        })
    }

    #[test]
    fn a_recent_heartbeat_is_alive_and_an_old_one_is_not() {
        let out = summarize(&graph(), 0);
        let agents = out["agents"].as_array().unwrap();
        assert_eq!(agents[0]["sandbox"], "amaya-tf1");
        assert_eq!(agents[0]["alive"], false);
        assert_eq!(agents[1]["seconds_ago"], 20);
        assert_eq!(agents[1]["alive"], true);
        assert_eq!(out["live"], 1);
        assert_eq!(out["reporting"], 2);
    }

    /// The laptop's clock is not the cluster's, and this is the one
    /// place in the app where the difference would show.
    #[test]
    fn the_dashboards_own_clock_ages_a_heartbeat_not_this_laptops() {
        let out = summarize(&graph(), 2_000_000);
        assert_eq!(out["as_of_unix"], 1_000_000);
        assert_eq!(out["agents"][1]["seconds_ago"], 20);
    }

    #[test]
    fn an_age_is_printed_in_the_unit_a_human_would_use() {
        assert_eq!(humanize_age(59), "59s");
        assert_eq!(humanize_age(3_600), "1h 0m");
        assert_eq!(humanize_age(117_659), "1d 8h");
    }

    #[test]
    fn a_sandbox_that_has_never_beaten_says_so() {
        let out = summarize(
            &json!({ "generated_at_unix": 1_000_000,
                     "sandboxes": [{ "workspace": "amaya", "sandbox": "amaya-tf1" }] }),
            0,
        );
        assert_eq!(out["agents"][0]["age_text"], "never");
        assert_eq!(out["agents"][0]["alive"], false);
        assert!(out["newest_age_text"].is_null());
    }

    #[test]
    fn an_empty_dashboard_is_an_empty_list_not_an_error() {
        let out = summarize(&json!({}), 1_234);
        assert_eq!(out["agents"].as_array().unwrap().len(), 0);
        assert_eq!(out["as_of_unix"], 1_234);
        assert_eq!(out["stale_after_s"], 90);
    }

    /// Every field the page reads off this. The panel is rendered in
    /// `index.html`, which is in another crate: a rename here shows up
    /// over there as a column of `undefined`.
    #[test]
    fn the_page_finds_every_field_this_sends() {
        const PAGE: &str = include_str!("../../../crates/owl-console/static/index.html");
        for field in [
            "a.age_text",
            "a.alive",
            "a.workspace",
            "a.sandbox",
            "a.agent",
            "a.risk_level",
            "a.risk_score",
            "r.payload.live",
            "r.payload.stale_after_s",
            "r.payload.newest_age_text",
        ] {
            assert!(PAGE.contains(field), "the page no longer reads {field}");
        }
    }
}
