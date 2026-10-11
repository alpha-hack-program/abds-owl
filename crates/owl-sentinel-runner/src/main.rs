//! The SENTINEL runner.
//!
//! A loop, not an agent. It polls `mcp-fusion.get_tracks` and runs the CCIR
//! rules itself; only when the picture actually matches does it wake a model,
//! which then gathers the detail with its own identity and writes one alert.
//!
//! Two reasons it is shaped this way. Cost: a model that wakes every fifteen
//! seconds to conclude "nothing yet" is expensive and adds nothing. Safety: a
//! deterministic pre-filter cannot be talked out of noticing something, and
//! the severity on the alert it leads to is computed by the server anyway.
//!
//! The process never sees its own SVID. OpenShell's provider fetches the
//! JWT-SVID, exchanges it at Keycloak and injects the bearer token on egress;
//! Landlock denies this process `/run/spiffe/`.

mod prefilter;

use std::collections::BTreeSet;
use std::time::Duration;

use owl_core::ccir::CcirMatch;
use prefilter::{Fusion, TokenSource};

/// Wall-clock poll interval. Deliberately wall time, not scenario time: the
/// loop is infrastructure, and it has to keep running when the clock is
/// paused.
const POLL: Duration = Duration::from_secs(15);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    owl_core::init_tracing("sentinel-runner");

    let unit = std::env::var("OWL_SENTINEL_UNIT").unwrap_or_else(|_| "TF-1".to_string());
    let token = TokenSource::from_env()?;
    let fusion = Fusion::from_env(token)?;
    let claude = ClaudeInvoker::from_env();

    tracing::info!(
        unit = %unit,
        endpoint = %fusion.endpoint(),
        auth = %fusion.auth_description(),
        "SENTINEL pre-filter running: detect and alert only (ROE-6.1)"
    );

    // What has already been alerted, as "CCIR-1|T-101,T-102". A new track
    // joining a match produces a new key, so a growing force re-alerts once
    // and `raise_alert`'s own dedup window absorbs the repeat.
    let mut alerted: BTreeSet<String> = BTreeSet::new();
    let mut ticker = tokio::time::interval(POLL);

    loop {
        ticker.tick().await;
        match tick(&fusion, &unit, &claude, &mut alerted).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(woke_model = n, "match(es) handed to the model"),
            // A sandbox cut off from fusion (the DDIL switch) must keep
            // trying rather than exit: when the link comes back, so do the
            // alerts.
            Err(e) => tracing::warn!(error = %e, "poll failed; will retry"),
        }
    }
}

async fn tick(
    fusion: &Fusion,
    unit: &str,
    claude: &ClaudeInvoker,
    alerted: &mut BTreeSet<String>,
) -> anyhow::Result<usize> {
    let tracks = fusion.get_tracks().await?;

    // Reconcile the dedup memory with what is actually there, before
    // deciding what is new. See forget_withdrawn.
    let present: BTreeSet<String> = tracks
        .iter()
        .filter_map(|t| t.get("track_id").and_then(|v| v.as_str()))
        .map(str::to_string)
        .collect();
    let forgotten = forget_withdrawn(alerted, &present);
    if !forgotten.is_empty() {
        tracing::info!(
            ?forgotten,
            "tracks withdrawn; these may alert again if they return"
        );
    }

    let matches = prefilter::evaluate(&tracks, unit);

    // CCIR-3 names no track. `raise_alert` is a track-referencing tool, so a
    // readiness condition is logged rather than alerted; the staff see it
    // through get_combat_power_summary. See DECISIONS.md.
    for readiness in prefilter::readiness_conditions(unit) {
        tracing::info!(
            ccir = %readiness.ccir_id,
            basis = %readiness.basis,
            "friendly-forces requirement met (no alert: it names no track)"
        );
    }

    let mut woken = 0;
    for m in matches {
        let key = alert_key(&m);
        if !alerted.insert(key.clone()) {
            continue;
        }
        tracing::info!(ccir = %m.ccir_id, tracks = ?m.track_ids, basis = %m.basis, "CCIR match");
        if let Err(e) = claude.wake(&m, unit).await {
            tracing::error!(error = %e, ccir = %m.ccir_id, "could not wake the model");
            // Let it try again next tick rather than swallowing the match.
            alerted.remove(&key);
            continue;
        }
        woken += 1;
    }
    Ok(woken)
}

fn alert_key(m: &CcirMatch) -> String {
    let mut ids = m.track_ids.clone();
    ids.sort();
    format!("{}|{}", m.ccir_id, ids.join(","))
}

/// Forget matches whose tracks are no longer in the picture.
///
/// `alerted` is in-process memory, and `POST /reset` empties the store
/// without telling this process anything. Before this, a reset left the
/// runner convinced it had already alerted: the scene came back, the
/// tracks came back, and SENTINEL stayed silent until the sandbox itself
/// was recreated. On a demo that is a four-minute hole with no error in
/// any log to explain it.
///
/// Deduping against the alert board would be the obvious fix and is not
/// available: `list_alerts` requires `staff` or `commander` and SENTINEL
/// holds neither, deliberately -- an alert-only identity has no business
/// reading the board. Tracks are what it may see, so tracks are the
/// signal.
///
/// A track vanishing means the store was reset or the clock was wound
/// back past its release. Either way the match has not happened yet, so
/// forgetting it is not a workaround: re-alerting when it happens again
/// is the correct behaviour.
fn forget_withdrawn(alerted: &mut BTreeSet<String>, present: &BTreeSet<String>) -> Vec<String> {
    let gone: Vec<String> = alerted
        .iter()
        .filter(|key| {
            key.split_once('|')
                .map(|(_, ids)| ids.split(',').any(|id| !present.contains(id)))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    for key in &gone {
        alerted.remove(key);
    }
    gone
}

/// Wakes `claude -p` with the SENTINEL prompt and an MCP config limited to
/// the tools this identity may use.
struct ClaudeInvoker {
    binary: String,
    prompt_path: String,
    mcp_config: String,
    dry_run: bool,
    timeout: Duration,
}

impl ClaudeInvoker {
    fn from_env() -> Self {
        Self {
            binary: std::env::var("OWL_CLAUDE_BIN").unwrap_or_else(|_| "claude".to_string()),
            prompt_path: std::env::var("OWL_SENTINEL_PROMPT")
                .unwrap_or_else(|_| "/app/agents/sentinel/PROMPT.md".to_string()),
            mcp_config: std::env::var("OWL_SENTINEL_MCP_CONFIG")
                .unwrap_or_else(|_| "/app/agents/sentinel/mcp.json".to_string()),
            // Lets the loop be demonstrated, and tested, with no API key.
            dry_run: std::env::var("OWL_SENTINEL_DRY_RUN").is_ok_and(|v| v != "0"),
            timeout: Duration::from_secs(
                std::env::var("OWL_SENTINEL_TIMEOUT_S")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(180),
            ),
        }
    }

    async fn wake(&self, m: &CcirMatch, unit: &str) -> anyhow::Result<()> {
        // The task names the match and nothing else. Everything the model
        // needs it fetches itself, with its own identity.
        let task = format!(
            "A deterministic pre-filter matched {ccir} for {unit} on track(s) {tracks}.\n\
             Basis: {basis}\n\n\
             Follow {prompt} exactly. Gather the facts with your tools, then raise exactly one \
             alert for this match. Do not recommend any action.",
            ccir = m.ccir_id,
            tracks = m.track_ids.join(", "),
            basis = m.basis,
            prompt = self.prompt_path,
        );

        if self.dry_run {
            tracing::info!(
                command = %format!(
                    "{} -p --mcp-config {} --append-system-prompt @{}",
                    self.binary, self.mcp_config, self.prompt_path
                ),
                task = %task,
                "dry run: not invoking the model"
            );
            return Ok(());
        }

        let system_prompt = tokio::fs::read_to_string(&self.prompt_path)
            .await
            .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", self.prompt_path))?;

        // Which MCP tools the harness may call, read off the MCP config
        // rather than written down a second time.
        //
        // `OWL_SENTINEL_ALLOWED_TOOLS` overrides, for the case this does
        // not anticipate.
        let allowed = match std::env::var("OWL_SENTINEL_ALLOWED_TOOLS") {
            Ok(explicit) if !explicit.trim().is_empty() => explicit,
            _ => {
                let raw = tokio::fs::read_to_string(&self.mcp_config)
                    .await
                    .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", self.mcp_config))?;
                tools_from_mcp_config(&raw)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", self.mcp_config))?
            }
        };

        let mut cmd = tokio::process::Command::new(&self.binary);
        cmd.arg("-p")
            .arg(&task)
            .arg("--mcp-config")
            .arg(&self.mcp_config)
            .arg("--append-system-prompt")
            .arg(&system_prompt)
            // The model may read and alert. It may not touch the filesystem
            // or run commands; the sandbox policy says so too, and this says
            // it again where the model can see it.
            // Derived from the MCP config, never written out twice.
            .arg("--allowed-tools")
            .arg(&allowed)
            .kill_on_drop(true);

        let output = tokio::time::timeout(self.timeout, cmd.output())
            .await
            .map_err(|_| anyhow::anyhow!("the model did not finish within {:?}", self.timeout))??;

        if !output.status.success() {
            anyhow::bail!(
                "claude exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        tracing::info!(
            ccir = %m.ccir_id,
            reply = %String::from_utf8_lossy(&output.stdout).trim(),
            "model finished"
        );
        Ok(())
    }
}

/// The `--allowed-tools` value for an MCP config.
///
/// Derived rather than written down, because writing it down is what
/// broke it. The list used to be a literal spelling the servers
/// `j3_ops`, while the real tool is `mcp__j3-ops__raise_alert`:
/// `render_mcp_config` keys each server by its Service name with the
/// `mcp-` prefix stripped, so the hyphen stays.
///
/// It failed in the worst possible way. `fusion` and `maneuver` have no
/// hyphen, so they matched; the model read tracks, blue forces and force
/// ratios, looked entirely healthy, and then could not file the alert --
/// "Claude requested permissions to use mcp__j3-ops__raise_alert, but
/// you haven't granted it yet". Two copies of one list in different
/// spellings. Now there is one copy, and it is the one the harness is
/// actually given.
///
/// Split from the file and the environment so a test can exercise it
/// without either: test threads share one process, so reading or writing
/// the environment in one races every other test.
fn tools_from_mcp_config(raw: &str) -> anyhow::Result<String> {
    let config: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| anyhow::anyhow!("not JSON: {e}"))?;
    let servers = config
        .get("mcpServers")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("no mcpServers object"))?;
    if servers.is_empty() {
        anyhow::bail!("lists no MCP servers");
    }
    Ok(servers
        .keys()
        .map(|name| format!("mcp__{name}"))
        .collect::<Vec<_>>()
        .join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_alert_key_is_order_independent() {
        let a = CcirMatch {
            ccir_id: "CCIR-1".into(),
            track_ids: vec!["T-102".into(), "T-101".into()],
            unit_ids: vec![],
            basis: String::new(),
        };
        let b = CcirMatch {
            track_ids: vec!["T-101".into(), "T-102".into()],
            ..a.clone()
        };
        assert_eq!(alert_key(&a), alert_key(&b));
        assert_eq!(alert_key(&a), "CCIR-1|T-101,T-102");
    }

    #[test]
    fn a_different_ccir_on_the_same_tracks_is_a_different_alert() {
        let base = CcirMatch {
            ccir_id: "CCIR-1".into(),
            track_ids: vec!["T-104".into()],
            unit_ids: vec![],
            basis: String::new(),
        };
        let other = CcirMatch {
            ccir_id: "CCIR-2".into(),
            ..base.clone()
        };
        assert_ne!(alert_key(&base), alert_key(&other));
    }

    /// The regression this exists for: a hyphenated server name must
    /// stay hyphenated, or the harness refuses the tool and SENTINEL can
    /// read the whole picture and still not file an alert.
    #[test]
    fn hyphenated_server_names_survive() {
        let config = r#"{"mcpServers":{
            "fusion":{},"j2-intel":{},"j3-ops":{},"j4-logistics":{},"maneuver":{}
        }}"#;
        let allowed = super::tools_from_mcp_config(config).expect("a tool list");
        let mut names: Vec<&str> = allowed.split(',').collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "mcp__fusion",
                "mcp__j2-intel",
                "mcp__j3-ops",
                "mcp__j4-logistics",
                "mcp__maneuver"
            ]
        );
        assert!(!allowed.contains("j3_ops"), "the hyphen was lost: {allowed}");
    }

    #[test]
    fn a_config_with_no_servers_is_an_error() {
        assert!(super::tools_from_mcp_config(r#"{"mcpServers":{}}"#).is_err());
        assert!(super::tools_from_mcp_config(r#"{"other":1}"#).is_err());
        assert!(super::tools_from_mcp_config("not json").is_err());
    }
}

#[cfg(test)]
mod reset_tests {
    use super::*;

    fn keys(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_reset_that_empties_the_store_forgets_everything() {
        // POST /reset leaves no tracks. Everything remembered must go, or
        // the scene replays in silence until the sandbox is recreated.
        let mut alerted = keys(&["CCIR-1|T-101,T-102", "CCIR-2|T-104"]);
        let gone = forget_withdrawn(&mut alerted, &BTreeSet::new());
        assert_eq!(gone.len(), 2);
        assert!(alerted.is_empty());
    }

    #[test]
    fn winding_the_clock_back_forgets_only_what_was_withdrawn() {
        // `clock.sh set 05:20Z` withdraws T-104 and leaves the baseline
        // tracks. The CCIR-1 match is still true and must not re-fire.
        let mut alerted = keys(&["CCIR-1|T-101,T-102", "CCIR-2|T-104"]);
        let present = keys(&["T-101", "T-102", "T-103"]);
        let gone = forget_withdrawn(&mut alerted, &present);
        assert_eq!(gone, ["CCIR-2|T-104"]);
        assert_eq!(alerted, keys(&["CCIR-1|T-101,T-102"]));
    }

    #[test]
    fn a_match_loses_its_memory_if_any_one_of_its_tracks_goes() {
        // The key names every track in the match. If one is withdrawn the
        // match as recorded is no longer the match that would be made.
        let mut alerted = keys(&["CCIR-1|T-101,T-102"]);
        let gone = forget_withdrawn(&mut alerted, &keys(&["T-101"]));
        assert_eq!(gone, ["CCIR-1|T-101,T-102"]);
    }

    #[test]
    fn nothing_is_forgotten_while_the_picture_holds() {
        let mut alerted = keys(&["CCIR-1|T-101,T-102"]);
        let present = keys(&["T-101", "T-102", "T-103"]);
        assert!(forget_withdrawn(&mut alerted, &present).is_empty());
        assert_eq!(alerted.len(), 1);
    }
}
