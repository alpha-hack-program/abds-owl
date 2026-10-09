//! Talking to fusion, and running the CCIR rules on what comes back.

use owl_core::ccir::{self, CcirMatch, TrackFacts};
use owl_core::seed;

/// Where the bearer token on every MCP call comes from.
pub enum TokenSource {
    /// The OpenShell provider injects the Authorization header on egress
    /// after exchanging this sandbox's JWT-SVID at Keycloak. The agent
    /// process never holds a credential. This is the intended path.
    Provider,
    /// Fallback (`SENTINEL_AUTH=client-secret`): a Keycloak service account
    /// with a static secret. Works everywhere, but a static secret is
    /// exactly what the SPIFFE path exists to avoid.
    ClientSecret {
        token_url: String,
        client_id: String,
        client_secret: String,
    },
    /// A literal token, for local runs and tests.
    Static(String),
}

impl TokenSource {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::resolve(|k| std::env::var(k).ok())
    }

    /// Split from the process environment so a test can exercise it
    /// without mutating global state: test threads share one process, so
    /// a `remove_var` in one races every other test, and the answer
    /// otherwise depends on whatever the developer happened to export.
    pub fn resolve(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let value = |key: &str| get(key).filter(|v| !v.trim().is_empty());

        if let Some(token) = value("OWL_SENTINEL_TOKEN") {
            return Ok(Self::Static(token));
        }
        match value("SENTINEL_AUTH").as_deref() {
            Some("client-secret") => Ok(Self::ClientSecret {
                token_url: value("OWL_KEYCLOAK_TOKEN_URL")
                    .ok_or_else(|| anyhow::anyhow!("OWL_KEYCLOAK_TOKEN_URL must be set"))?,
                client_id: value("OWL_SENTINEL_CLIENT_ID")
                    .unwrap_or_else(|| "owl-sentinel-tf1".to_string()),
                client_secret: value("OWL_SENTINEL_CLIENT_SECRET")
                    .ok_or_else(|| anyhow::anyhow!("OWL_SENTINEL_CLIENT_SECRET must be set"))?,
            }),
            // `spiffe` is the default and names the intended path explicitly.
            Some("spiffe") | Some("provider") | None => Ok(Self::Provider),
            Some(other) => anyhow::bail!(
                "SENTINEL_AUTH={other} is not a mode; expected spiffe or client-secret"
            ),
        }
    }

    fn description(&self) -> String {
        match self {
            Self::Provider => {
                "SPIFFE token grant (the OpenShell provider injects the header)".to_string()
            }
            Self::ClientSecret { client_id, .. } => {
                format!("client secret fallback as {client_id}")
            }
            Self::Static(_) => "a static token from the environment".to_string(),
        }
    }

    /// The Authorization header value, or `None` when the provider adds it.
    async fn header(&self) -> anyhow::Result<Option<String>> {
        match self {
            Self::Provider => Ok(None),
            Self::Static(t) => Ok(Some(format!("Bearer {}", t.trim_start_matches("Bearer ")))),
            Self::ClientSecret {
                token_url,
                client_id,
                client_secret,
            } => {
                #[derive(serde::Deserialize)]
                struct TokenResponse {
                    access_token: String,
                }
                let response: TokenResponse = reqwest::Client::new()
                    .post(token_url)
                    .form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", client_id.as_str()),
                        ("client_secret", client_secret.as_str()),
                    ])
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                Ok(Some(format!("Bearer {}", response.access_token)))
            }
        }
    }
}


/// A client for the one tool the pre-filter needs.
pub struct Fusion {
    endpoint: String,
    token: TokenSource,
}

impl Fusion {
    pub fn from_env(token: TokenSource) -> anyhow::Result<Self> {
        let endpoint = std::env::var("OWL_FUSION_URL").unwrap_or_else(|_| {
            let namespace = std::env::var("OWL_NAMESPACE").unwrap_or_else(|_| "owl".to_string());
            format!("http://mcp-fusion.{namespace}.svc.cluster.local:8000/mcp")
        });
        Ok(Self { endpoint, token })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn auth_description(&self) -> String {
        self.token.description()
    }

    /// Connect, call `get_tracks`, disconnect.
    ///
    /// A fresh session per poll on purpose: a token minted by the provider
    /// has a short life, and a long-lived session would keep using the one it
    /// opened with.
    pub async fn get_tracks(&self) -> anyhow::Result<Vec<serde_json::Value>> {
        let payload = self.call_tool("get_tracks").await?;
        Ok(payload
            .get("tracks")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// One MCP tool call, over three `curl` invocations.
    ///
    /// WHY CURL, AND NOT AN HTTP CLIENT IN THIS PROCESS
    ///
    /// OpenShell does not give a sandbox a token. It gives it an opaque
    /// placeholder, and the supervisor's egress proxy swaps in the real
    /// bearer token as the request leaves -- but only for the process that
    /// actually opens the socket, because 0.1.2 sets
    /// `require_binary_identity: true`. An in-process HTTP client gets
    /// `HTTP 500 {"error":"credential_unavailable"}` where curl, over the
    /// identical URL with the identical placeholder, gets a clean result.
    ///
    /// Upstream reached the same place from the other direction:
    /// `openshell-demos`' session-auditor shells out to curl too, and its
    /// provider profile has to list `/usr/bin/curl` for exactly this reason.
    /// Nothing upstream has ever run an in-process MCP client inside a
    /// sandbox. See UNVERIFIED.md section 5b.
    ///
    /// The placeholder does appear in curl's argv, which is visible in the
    /// sandbox's own process list. That is acceptable precisely because it
    /// is a placeholder: the real credential never enters the sandbox, and
    /// anything that could read argv here could read the environment anyway.
    async fn call_tool(&self, tool: &str) -> anyhow::Result<serde_json::Value> {
        let auth = self.token.header().await?;

        // The servers are stateful, so the session has to be established
        // before a tool can be called: a bare tools/call is answered
        // "Unexpected message, expect initialize request".
        let init = self
            .curl(
                auth.as_deref(),
                None,
                true,
                &serde_json::json!({
                    "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": {"name": "owl-sentinel-runner", "version": "0.1.0"}
                    }
                }),
            )
            .await?;
        let session = session_id(&init).ok_or_else(|| {
            anyhow::anyhow!("no mcp-session-id in the initialize response: {init:.400}")
        })?;

        self.curl(
            auth.as_deref(),
            Some(&session),
            false,
            &serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await?;

        let body = self
            .curl(
                auth.as_deref(),
                Some(&session),
                false,
                &serde_json::json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {"name": tool, "arguments": {}}
                }),
            )
            .await?;

        let response = jsonrpc_response(&body)
            .ok_or_else(|| anyhow::anyhow!("no JSON-RPC response for {tool}: {body:.400}"))?;
        if let Some(error) = response.get("error") {
            anyhow::bail!("{tool} failed: {error}");
        }
        let result = response
            .get("result")
            .ok_or_else(|| anyhow::anyhow!("{tool} returned no result"))?;
        if result.get("isError").and_then(serde_json::Value::as_bool) == Some(true) {
            anyhow::bail!("{tool} returned an error: {}", render(result));
        }
        serde_json::from_str(&render(result))
            .map_err(|e| anyhow::anyhow!("{tool} did not return JSON: {e}"))
    }

    async fn curl(
        &self,
        auth: Option<&str>,
        session: Option<&str>,
        include_headers: bool,
        body: &serde_json::Value,
    ) -> anyhow::Result<String> {
        let mut cmd = tokio::process::Command::new("curl");
        cmd.arg("-sS").arg("--max-time").arg("30");
        if include_headers {
            cmd.arg("-i");
        }
        cmd.arg("-X").arg("POST").arg(&self.endpoint);
        cmd.arg("-H").arg("Content-Type: application/json");
        // Both, because the server answers tool calls as an SSE frame.
        cmd.arg("-H").arg("Accept: application/json, text/event-stream");
        if let Some(auth) = auth {
            cmd.arg("-H").arg(format!("Authorization: {auth}"));
        }
        if let Some(session) = session {
            cmd.arg("-H").arg(format!("Mcp-Session-Id: {session}"));
        }
        cmd.arg("-d").arg(body.to_string());

        let out = cmd.output().await.map_err(|e| {
            anyhow::anyhow!("could not run curl (it must exist in the sandbox image): {e}")
        })?;
        if !out.status.success() {
            anyhow::bail!(
                "curl exited {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// The session the server minted, from an `-i` response.
fn session_id(response: &str) -> Option<String> {
    response
        .lines()
        .take_while(|l| !l.trim().is_empty())
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("mcp-session-id")
                .then(|| value.trim().to_string())
        })
        .filter(|s| !s.is_empty())
}

/// The first JSON-RPC object in a response, which may be SSE-framed.
///
/// A tool call comes back as `text/event-stream`, so the payload is on a
/// `data:` line rather than being the whole body. Keep-alive frames carry an
/// empty `data:`, hence the parse-and-skip rather than taking the first one.
fn jsonrpc_response(body: &str) -> Option<serde_json::Value> {
    for line in body.lines() {
        let candidate = line.strip_prefix("data:").map_or(line, str::trim);
        let candidate = candidate.trim();
        if !candidate.starts_with('{') {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate)
            && (value.get("result").is_some() || value.get("error").is_some())
        {
            return Some(value);
        }
    }
    None
}

/// The text blocks of an MCP tool result, joined.
fn render(result: &serde_json::Value) -> String {
    result
        .get("content")
        .and_then(serde_json::Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(serde_json::Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Run the track-driven CCIR rules over a `get_tracks` payload.
pub fn evaluate(tracks: &[serde_json::Value], unit: &str) -> Vec<CcirMatch> {
    let facts: Vec<TrackFacts> = tracks.iter().filter_map(TrackFacts::from_payload).collect();
    if facts.len() != tracks.len() {
        tracing::warn!(
            got = tracks.len(),
            parsed = facts.len(),
            "some tracks did not parse; the pre-filter saw fewer than fusion sent"
        );
    }
    let seed = seed();
    // The area of operations is static scene geometry, also available from
    // get_graphics; reading it from the baked seed keeps the pre-filter to a
    // single network call per poll.
    if !seed.unit_covers(unit, &seed.mission.unit) {
        tracing::warn!(unit, "no area of operations for this unit; CCIR-1 cannot match");
        return Vec::new();
    }
    ccir::match_tracks(seed, &facts, &seed.mission.area_a.polygon)
}

/// Friendly-forces requirements, which name units rather than tracks.
pub fn readiness_conditions(unit: &str) -> Vec<CcirMatch> {
    let seed = seed();
    let below: Vec<&owl_core::seed::BlueForce> = seed
        .subordinate_elements(unit)
        .into_iter()
        .filter(|b| {
            owl_core::power::readiness_rank(&b.readiness) > owl_core::power::readiness_rank("C2")
        })
        .collect();
    if below.is_empty() {
        return Vec::new();
    }
    vec![CcirMatch {
        ccir_id: "CCIR-3".into(),
        track_ids: Vec::new(),
        unit_ids: below.iter().map(|b| b.id.clone()).collect(),
        basis: below
            .iter()
            .map(|b| format!("{} at {}", b.id, b.readiness))
            .collect::<Vec<_>>()
            .join("; "),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, x: f64, y: f64, m: f64, b: f64) -> serde_json::Value {
        serde_json::json!({
            "track_id": id,
            "predicted_pos": [x, y],
            "classification": { "M": m, "B": b },
        })
    }

    #[test]
    fn the_reference_picture_matches_the_armour_requirement() {
        let tracks = vec![
            track("T-101", 33.2, 29.2, 3.0, 0.0),
            track("T-102", 33.2, 29.2, 0.0, 4.0),
            track("T-103", 33.4, 29.4, 0.0, 0.0),
        ];
        let matches = evaluate(&tracks, "TF-1");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].ccir_id, "CCIR-1");
        // The dismount track carries no armour, so it triggers nothing.
        assert_eq!(matches[0].track_ids, ["T-101", "T-102"]);
    }

    #[test]
    fn a_single_vehicle_is_not_a_platoon() {
        let matches = evaluate(&[track("T-999", 33.2, 29.2, 1.0, 0.0)], "TF-1");
        assert!(matches.is_empty());
    }

    #[test]
    fn armour_is_counted_within_a_track_not_across_tracks() {
        // Three separate single vehicles are not a platoon.
        let tracks = vec![
            track("T-1", 33.0, 29.0, 1.0, 0.0),
            track("T-2", 33.1, 29.1, 1.0, 0.0),
            track("T-3", 33.2, 29.2, 1.0, 0.0),
        ];
        assert!(evaluate(&tracks, "TF-1").is_empty());
    }

    #[test]
    fn a_track_at_the_ford_matches_the_flank_requirement() {
        let matches = evaluate(&[track("T-104", 28.4, 9.6, 0.0, 2.0)], "TF-1");
        let ids: Vec<_> = matches.iter().map(|m| m.ccir_id.as_str()).collect();
        assert_eq!(ids, ["CCIR-2"]);
    }

    #[test]
    fn an_empty_picture_matches_nothing() {
        assert!(evaluate(&[], "TF-1").is_empty());
    }

    #[test]
    fn a_malformed_track_is_skipped_rather_than_crashing_the_loop() {
        let tracks = vec![serde_json::json!({ "track_id": "T-bad" })];
        assert!(evaluate(&tracks, "TF-1").is_empty());
    }

    #[test]
    fn company_a_trips_the_readiness_requirement() {
        let conditions = readiness_conditions("TF-1");
        assert_eq!(conditions.len(), 1);
        assert_eq!(conditions[0].ccir_id, "CCIR-3");
        assert_eq!(conditions[0].unit_ids, ["CO-A"]);
        // It names no track, so it can never become an alert.
        assert!(conditions[0].track_ids.is_empty());
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn provider_is_the_default_auth_mode() {
        assert!(matches!(
            TokenSource::resolve(env(&[])).unwrap(),
            TokenSource::Provider
        ));
        assert!(matches!(
            TokenSource::resolve(env(&[("SENTINEL_AUTH", "spiffe")])).unwrap(),
            TokenSource::Provider
        ));
    }

    #[test]
    fn the_client_secret_fallback_needs_both_its_inputs() {
        // Half-configured must fail loudly. Falling back to the provider
        // path here would mean a sandbox silently sending no credential
        // and getting a 401 nobody can explain.
        assert!(TokenSource::resolve(env(&[("SENTINEL_AUTH", "client-secret")])).is_err());
        assert!(
            TokenSource::resolve(env(&[
                ("SENTINEL_AUTH", "client-secret"),
                ("OWL_KEYCLOAK_TOKEN_URL", "https://kc/realms/owl/protocol/openid-connect/token"),
            ]))
            .is_err()
        );
        assert!(matches!(
            TokenSource::resolve(env(&[
                ("SENTINEL_AUTH", "client-secret"),
                ("OWL_KEYCLOAK_TOKEN_URL", "https://kc/realms/owl/protocol/openid-connect/token"),
                ("OWL_SENTINEL_CLIENT_SECRET", "s"),
            ]))
            .unwrap(),
            TokenSource::ClientSecret { .. }
        ));
    }

    #[test]
    fn an_explicit_token_wins_and_an_unknown_mode_is_refused() {
        assert!(matches!(
            TokenSource::resolve(env(&[
                ("OWL_SENTINEL_TOKEN", "t"),
                ("SENTINEL_AUTH", "client-secret"),
            ]))
            .unwrap(),
            TokenSource::Static(_)
        ));
        assert!(TokenSource::resolve(env(&[("SENTINEL_AUTH", "nonsense")])).is_err());
    }
}
