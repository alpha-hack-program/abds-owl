//! "Is this setup in order?"
//!
//! Every check here corresponds to a failure that has actually cost time
//! against a real cluster, and each is phrased to name the fix rather than
//! just the symptom. The ones that matter most, because none of them look
//! like a file problem when they bite:
//!
//! * **A `.env` and a kubeconfig for different clusters.** The scripts run
//!   happily and act on the wrong cluster, or mint a token against a realm
//!   that is not there.
//! * **`KEYCLOAK_REALM=openshell`.** That is the keycloak-oidc banking
//!   demo's realm, routinely on the same cluster, and both define the
//!   clients `openshell-cli` and `openshell-gateway` — importing OWL's
//!   realm over it destroys the other demo.
//! * **The wrong persona's token in a persona's tree.** `oc-bruno/` holding
//!   amaya's login passes every existence check and then fails downstream
//!   with something that points nowhere near the cause.
//! * **A `.env` at mode 0644.** It holds model API keys and a Keycloak
//!   admin password. Nothing warns about this anywhere else.
//!
//! Nothing here prints a secret. Credentials are reported as set or not
//! set, by name, via [`crate::facts::keys_set`].

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::fmt;
use crate::probe::{self, GatewayMetadata, OidcBundle};
use crate::slot::Layout;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Context, never a problem.
    Info,
    Ok,
    /// Usable, but something needs attention.
    Warn,
    /// The scripts cannot run in this state.
    Fail,
}

impl Level {
    pub fn marker(self) -> &'static str {
        match self {
            Level::Info => "·",
            Level::Ok => "✓",
            Level::Warn => "!",
            Level::Fail => "✗",
        }
    }

    pub fn paint(self, text: &str) -> String {
        match self {
            Level::Info => fmt::dim(text),
            Level::Ok => fmt::green(text),
            Level::Warn => fmt::yellow(text),
            Level::Fail => fmt::red(text),
        }
    }
}

#[derive(serde::Serialize)]
pub struct Check {
    /// The section this belongs under: `env`, `kubeconfig`, `openshell`,
    /// a persona id, or `slots`.
    pub scope: String,
    pub item: String,
    pub level: Level,
    pub detail: String,
    /// What to do about it. Only set for Warn and Fail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Default, serde::Serialize)]
pub struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    fn push(&mut self, scope: &str, item: &str, level: Level, detail: impl Into<String>) {
        self.checks.push(Check {
            scope: scope.into(),
            item: item.into(),
            level,
            detail: detail.into(),
            fix: None,
        });
    }

    fn push_fix(
        &mut self,
        scope: &str,
        item: &str,
        level: Level,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) {
        self.checks.push(Check {
            scope: scope.into(),
            item: item.into(),
            level,
            detail: detail.into(),
            fix: Some(fix.into()),
        });
    }

    pub fn worst(&self) -> Level {
        self.checks.iter().map(|c| c.level).max().unwrap_or(Level::Ok)
    }

    pub fn count(&self, level: Level) -> usize {
        self.checks.iter().filter(|c| c.level == level).count()
    }

    /// Sections in the order they were first checked, so output groups
    /// without a second pass over the data.
    pub fn scopes(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for check in &self.checks {
            if !seen.contains(&check.scope) {
                seen.push(check.scope.clone());
            }
        }
        seen
    }
}

/// Run every check.
pub fn run(layout: &Layout, active: Option<&str>) -> Report {
    let mut report = Report::default();
    let env = check_env(layout, &mut report);
    check_kubeconfig(layout, &mut report);
    check_openshell(layout, &env, &mut report);
    check_personas(layout, &env, &mut report);
    check_store(layout, active, &mut report);
    report
}

/// What `.env` says, as far as `status` is allowed to look.
#[derive(Default)]
pub struct EnvFacts {
    facts: Vec<(String, String)>,
    /// Names only — see [`crate::facts::keys_set`].
    set: Vec<String>,
}

impl EnvFacts {
    fn get(&self, key: &str) -> Option<&str> {
        self.facts
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn is_set(&self, key: &str) -> bool {
        self.set.iter().any(|k| k == key)
    }

    /// `openshell-<namespace>.<apps-domain>:443` — the gateway endpoint
    /// every script derives with this same formula, and the string a
    /// registration's `metadata.json` must carry.
    pub fn expected_endpoint(&self) -> Option<String> {
        Some(format!(
            "https://openshell-{}.{}:443",
            self.get("namespace")?,
            self.get("apps_domain")?
        ))
    }
}

// ------------------------------------------------------------------- env

fn check_env(layout: &Layout, report: &mut Report) -> EnvFacts {
    let path = layout.env_file.clone();
    let Ok(contents) = std::fs::read_to_string(&path) else {
        report.push_fix(
            "env",
            ".env",
            Level::Fail,
            format!("not found at {}", fmt::tilde(&path)),
            "cp .env.example .env && $EDITOR .env",
        );
        return EnvFacts::default();
    };

    let env = EnvFacts {
        facts: crate::facts::from_env_file(&contents),
        set: crate::facts::keys_set(&contents),
    };

    report.push("env", ".env", Level::Ok, fmt::tilde(&path));
    check_mode(report, "env", ".env", &path, "it holds model API keys and the Keycloak admin password");

    // Cluster identity. An empty apps domain is legitimate before the
    // first run -- .env.example says it is discovered from the cluster --
    // so it is Info, not a failure.
    match env.get("apps_domain") {
        Some(domain) => report.push("env", "cluster", Level::Ok, domain),
        None => report.push(
            "env",
            "cluster",
            Level::Info,
            "CLUSTER_APPS_DOMAIN is empty; the scripts discover it from the cluster",
        ),
    }

    match env.get("keycloak") {
        Some(host) => report.push("env", "keycloak", Level::Ok, host),
        None => report.push_fix(
            "env",
            "keycloak",
            Level::Fail,
            "KEYCLOAK_HOST is empty",
            "set it to keycloak.apps.<cluster-domain>, then scripts/00-prereqs-check.sh",
        ),
    }

    // The collision that destroys the other demo. Both realms define the
    // clients openshell-cli and openshell-gateway, so importing one over
    // the other is not a merge.
    match env.get("realm") {
        Some("openshell") => report.push_fix(
            "env",
            "realm",
            Level::Fail,
            "openshell is the keycloak-oidc demo's realm; importing OWL's would overwrite it",
            "set KEYCLOAK_REALM=owl",
        ),
        Some(realm) => report.push("env", "realm", Level::Ok, realm),
        None => report.push("env", "realm", Level::Warn, "KEYCLOAK_REALM is empty"),
    }

    match env.get("namespace") {
        Some("keycloak-oidc-demo") => report.push_fix(
            "env",
            "namespace",
            Level::Warn,
            "that is the keycloak-oidc demo's namespace",
            "set OPENSHELL_NAMESPACE=owl",
        ),
        Some(namespace) => report.push("env", "namespace", Level::Ok, namespace),
        None => report.push("env", "namespace", Level::Warn, "OPENSHELL_NAMESPACE is empty"),
    }

    match env.get("openshell_chart") {
        Some(version) if version.starts_with('v') => report.push_fix(
            "env",
            "chart",
            Level::Warn,
            format!("{version} has a 'v' prefix; the chart is published without one"),
            format!("OPENSHELL_CHART_VERSION={}", version.trim_start_matches('v')),
        ),
        Some(version) => report.push("env", "chart", Level::Ok, format!("openshell {version}")),
        None => report.push("env", "chart", Level::Warn, "OPENSHELL_CHART_VERSION is empty"),
    }

    if let Some(endpoint) = env.expected_endpoint() {
        report.push("env", "gateway url", Level::Info, endpoint);
    }

    check_agent(&env, report);
    check_sentinel(&env, report);
    env
}

/// The harness credential. Which key matters depends on `OWL_AGENT`, and
/// getting that pairing wrong produces a sandbox that comes up and then
/// cannot talk to a model — a failure a long way from its cause.
fn check_agent(env: &EnvFacts, report: &mut Report) {
    let agent = env.get("agent").unwrap_or("claude-code");
    let (keys, hint) = match agent {
        "codex" => (
            vec!["CODEX_API_KEY", "OPENAI_API_KEY"],
            "set CODEX_API_KEY (or OPENAI_API_KEY) and CODEX_BASE_URL, which must be a \
             Responses API endpoint ending in /v1",
        ),
        _ => (
            vec!["ANTHROPIC_API_KEY"],
            "set ANTHROPIC_API_KEY; it is injected as ANTHROPIC_AUTH_TOKEN",
        ),
    };
    if keys.iter().any(|k| env.is_set(k)) {
        report.push("env", "agent", Level::Ok, format!("{agent}, credential set"));
    } else {
        report.push_fix(
            "env",
            "agent",
            Level::Fail,
            format!("{agent}, but {} is empty", keys.join(" / ")),
            hint,
        );
    }

    // Codex rejects a chat-completions endpoint outright, and an OpenShift
    // MaaS endpoint 500s on /v1/responses unless the model was published
    // with apiFormat: openai-responses. Worth saying before deploy, not
    // after.
    if agent == "codex" && !env.is_set("CODEX_BASE_URL") && !env.is_set("OPENAI_BASE_URL") {
        report.push_fix(
            "env",
            "agent url",
            Level::Warn,
            "no CODEX_BASE_URL; codex needs a Responses API endpoint",
            "CODEX_BASE_URL=https://<maas-host>/v1",
        );
    }
}

fn check_sentinel(env: &EnvFacts, report: &mut Report) {
    match env.get("sentinel_auth") {
        Some("client-secret") if !env.is_set("OWL_SENTINEL_CLIENT_SECRET") => report.push_fix(
            "env",
            "sentinel",
            Level::Fail,
            "SENTINEL_AUTH=client-secret but OWL_SENTINEL_CLIENT_SECRET is empty",
            "generate one and set it; never commit it",
        ),
        Some("spiffe") => report.push(
            "env",
            "sentinel",
            Level::Info,
            "spiffe (PREVIEW) — needs SPIRE; client-secret uses only GA features",
        ),
        Some(mode) => report.push("env", "sentinel", Level::Ok, mode),
        None => {}
    }
}

// ------------------------------------------------------------ kubeconfig

fn check_kubeconfig(layout: &Layout, report: &mut Report) {
    if layout.kube.paths.is_empty() {
        report.push_fix(
            "kubeconfig",
            "kubeconfig",
            Level::Fail,
            "none found",
            "oc login https://api.<cluster-domain>:6443",
        );
        return;
    }

    // `matched_cluster` is false when the search found nothing for the
    // cluster in .env and fell back to whatever KUBECONFIG named. That is
    // the state that silently acts on the wrong cluster.
    if !layout.kube.matched_cluster && layout.apps_domain.is_some() {
        report.push_fix(
            "kubeconfig",
            "cluster",
            Level::Fail,
            format!(
                "no kubeconfig on this machine is for {}",
                layout.apps_domain.as_deref().unwrap_or("that cluster")
            ),
            "oc login to that cluster, or the scripts will act on another one",
        );
    } else if layout.apps_domain.is_some() {
        report.push(
            "kubeconfig",
            "cluster",
            Level::Ok,
            format!("matches {}", layout.apps_domain.as_deref().unwrap_or("")),
        );
    }

    for path in &layout.kube.paths {
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "config".into());
        match std::fs::read_to_string(path) {
            Ok(contents) => {
                let context = crate::facts::kube_context(&contents).unwrap_or_else(|| "(none)".into());
                report.push(
                    "kubeconfig",
                    &label,
                    Level::Ok,
                    format!("{}  context {context}", fmt::tilde(path)),
                );
                // A kubeconfig carries a bearer token, and oc writes it
                // 0600 — a looser mode means something else has touched it.
                check_mode(report, "kubeconfig", &label, path, "it carries a cluster token");
            }
            Err(e) => report.push(
                "kubeconfig",
                &label,
                Level::Warn,
                format!("{}: {e}", fmt::tilde(path)),
            ),
        }
    }
}

// ------------------------------------------------------------- openshell

fn check_openshell(layout: &Layout, env: &EnvFacts, report: &mut Report) {
    let gateway = layout.gateway();
    report.push("openshell", "gateway name", Level::Info, &gateway);

    if !layout.openshell_config.is_dir() {
        report.push_fix(
            "openshell",
            "config",
            Level::Warn,
            format!("{} does not exist", fmt::tilde(&layout.openshell_config)),
            "scripts/03-connect-gateway.sh registers the gateway and logs in",
        );
        return;
    }
    report.push(
        "openshell",
        "config",
        Level::Ok,
        fmt::tilde(&layout.openshell_config),
    );

    let active = layout.openshell_config.join("active_gateway");
    match std::fs::read_to_string(&active) {
        Ok(name) if name.trim() == gateway => {
            report.push("openshell", "active gateway", Level::Ok, name.trim().to_string())
        }
        Ok(name) => report.push_fix(
            "openshell",
            "active gateway",
            Level::Warn,
            format!("{} — .env names {gateway}", name.trim()),
            format!("openshell gateway use {gateway}"),
        ),
        Err(_) => report.push_fix(
            "openshell",
            "active gateway",
            Level::Warn,
            "none selected; every command fails with 'No active gateway'",
            "scripts/03-connect-gateway.sh",
        ),
    }

    // The bare config dir is one identity among several. Check it the same
    // way a persona is, so a shell with no XDG scope set is not a blind
    // spot.
    let shell = crate::slot::Persona {
        id: "openshell".into(),
        root: layout.openshell_config.clone(),
        // The CLI's own dirs, not a persona's config/ and state/ pair.
        config_home: parent_of_openshell(&layout.openshell_config),
        state_home: parent_of_openshell(&layout.openshell_state),
    };
    check_identity(&shell, &gateway, env, "openshell", report);
}

/// The CLI's config dir is `<base>/openshell`; a persona names `<base>`.
/// Strip the component back off so one checker serves both.
fn parent_of_openshell(dir: &Path) -> std::path::PathBuf {
    dir.parent().unwrap_or(dir).to_path_buf()
}

// -------------------------------------------------------------- personas

fn check_personas(layout: &Layout, env: &EnvFacts, report: &mut Report) {
    let personas = layout.personas();
    if personas.is_empty() {
        report.push(
            "personas",
            "terminals",
            Level::Info,
            format!(
                "none under {} — see 'Per-persona terminals' in docs/RUN-THE-DEMO.md",
                fmt::tilde(&layout.persona_root)
            ),
        );
        return;
    }
    let gateway = layout.gateway();
    for persona in &personas {
        let scope = persona.id.clone();
        report.push("personas", &scope, Level::Info, fmt::tilde(&persona.root));
        check_identity(persona, &gateway, env, &scope, report);
    }
}

/// Every check that applies to one openshell identity, whether it is a
/// persona tree or the bare config directory.
fn check_identity(
    persona: &crate::slot::Persona,
    gateway: &str,
    env: &EnvFacts,
    scope: &str,
    report: &mut Report,
) {
    match persona.gateway_file(gateway, "metadata.json") {
        Some(path) => match GatewayMetadata::read(&path) {
            Ok(meta) => {
                let endpoint = meta.endpoint.unwrap_or_else(|| "(no endpoint)".into());
                match env.expected_endpoint() {
                    Some(expected) if expected == endpoint => {
                        report.push(scope, "registration", Level::Ok, endpoint)
                    }
                    // The one that sends you looking at Keycloak roles
                    // instead of at a file: a registration left over from
                    // the cluster this was last run against.
                    Some(expected) => report.push_fix(
                        scope,
                        "registration",
                        Level::Fail,
                        format!("{endpoint} — .env expects {expected}"),
                        "scripts/03-connect-gateway.sh, to re-register against this cluster",
                    ),
                    None => report.push(
                        scope,
                        "registration",
                        Level::Info,
                        format!("{endpoint} (cannot cross-check — .env is incomplete)"),
                    ),
                }
                if let Some(mode) = meta.auth_mode {
                    report.push(scope, "auth mode", Level::Info, mode);
                }
            }
            Err(e) => report.push(scope, "registration", Level::Warn, e),
        },
        None => {
            report.push_fix(
                scope,
                "registration",
                Level::Warn,
                format!("no gateway '{gateway}' registered"),
                "scripts/03-connect-gateway.sh",
            );
            return;
        }
    }

    check_token(persona, gateway, scope, report);
    check_mtls(persona, gateway, scope, report);
}


/// The Keycloak user a persona logs in as.
///
/// Only `admin` differs, and it is not a mistake: the platform-admin
/// identity is `openshell-admin` because the ROLE is what is being named,
/// not a person in the scene. scripts/headless-login.sh has the same
/// mapping in `persona_user()`, and docs/HEADLESS.md explains it under
/// "Credentials".
///
/// Comparing the token subject against the persona name directly -- which
/// is what this used to do -- reports admin's perfectly correct login as
/// the one hard failure in `owl-env status`, and tells you to log out of
/// Keycloak and re-run `03` to fix it. That is worse than silence: it is
/// confident, actionable and wrong.
fn expected_subject_for(scope: &str) -> &str {
    match scope {
        "admin" => "openshell-admin",
        other => other,
    }
}

/// How to renew one persona's login. The three scene personas have a
/// headless path; anything else needs the browser one.
fn relogin_hint(scope: &str) -> String {
    match scope {
        "admin" | "amaya" | "bruno" => {
            format!("scripts/headless-login.sh {scope}  (no browser; or 03-connect-gateway.sh by hand)")
        }
        _ => "scripts/03-connect-gateway.sh, to log in again".to_string(),
    }
}

fn check_token(
    persona: &crate::slot::Persona,
    gateway: &str,
    scope: &str,
    report: &mut Report,
) {
    let Some(path) = persona.gateway_file(gateway, "oidc_token.json") else {
        report.push_fix(
            scope,
            "login",
            Level::Warn,
            "no OIDC token; this identity has never logged in",
            "scripts/03-connect-gateway.sh, in this terminal",
        );
        return;
    };
    let bundle = match OidcBundle::read(&path) {
        Ok(bundle) => bundle,
        Err(e) => {
            report.push(scope, "login", Level::Warn, e);
            return;
        }
    };

    // An expired access token is routine: the CLI refreshes it on next
    // use, as long as a live refresh token is there. A dead one -- or none
    // -- means the login is stale and only a new login helps, which is the
    // normal state of a login that arrived in a bundle a day old.
    let relogin = relogin_hint(scope);
    let refresh_left = bundle.refresh_expires_at.map(fmt::seconds_until);
    match bundle.expires_at.map(fmt::seconds_until) {
        Some(left) if left > 0 => report.push(
            scope,
            "access token",
            Level::Ok,
            format!("{} left", fmt::human_duration(left)),
        ),
        Some(left) if bundle.has_refresh_token && refresh_left.is_none_or(|r| r > 0) => report
            .push(
                scope,
                "access token",
                Level::Info,
                format!("expired {} ago (refreshes on next use)", fmt::human_duration(left)),
            ),
        Some(left) if bundle.has_refresh_token => report.push_fix(
            scope,
            "login",
            Level::Fail,
            format!(
                "stale: access token expired {} ago and so did its refresh token",
                fmt::human_duration(left)
            ),
            relogin,
        ),
        Some(left) => report.push_fix(
            scope,
            "login",
            Level::Fail,
            format!("stale: expired {} ago, and there is no refresh token", fmt::human_duration(left)),
            relogin,
        ),
        None => report.push(scope, "access token", Level::Info, "expiry unknown"),
    }

    // The check worth having: a token belonging to someone else sitting in
    // this persona's tree. Passes every existence check, fails later with
    // something that names neither the file nor the persona.
    match &bundle.subject {
        Some(subject) if scope == "openshell" => {
            report.push(scope, "token subject", Level::Ok, subject.clone())
        }
        Some(subject) if subject == expected_subject_for(scope) => {
            report.push(scope, "token subject", Level::Ok, subject.clone())
        }
        Some(subject) => report.push_fix(
            scope,
            "token subject",
            Level::Fail,
            format!("token belongs to '{subject}', not '{scope}'"),
            format!(
                "a login for the wrong persona landed here — log out of Keycloak, then \
                 re-run scripts/03-connect-gateway.sh in {scope}'s terminal"
            ),
        ),
        None => report.push(scope, "token subject", Level::Info, "unknown"),
    }

    if let Some(issuer) = bundle.issuer {
        let client = bundle.client_id.unwrap_or_else(|| "?".into());
        report.push(scope, "issuer", Level::Info, format!("{issuer} ({client})"));
    }
}

fn check_mtls(
    persona: &crate::slot::Persona,
    gateway: &str,
    scope: &str,
    report: &mut Report,
) {
    for name in ["ca.crt", "tls.crt"] {
        let Some(path) = persona.gateway_file(gateway, &format!("mtls/{name}")) else {
            continue;
        };
        match probe::count_certificates(&path) {
            // An empty or truncated bundle surfaces as
            // "invalid peer certificate: UnknownIssuer", which names
            // nothing useful.
            Ok(0) => report.push_fix(
                scope,
                name,
                Level::Fail,
                "no certificates in the file",
                "scripts/03-connect-gateway.sh, to re-issue the client material",
            ),
            Ok(n) => report.push(
                scope,
                name,
                Level::Ok,
                format!("{n} certificate{}", fmt::plural(n)),
            ),
            Err(e) => report.push(scope, name, Level::Warn, e),
        }
    }

    let Some(key) = persona.gateway_file(gateway, "mtls/tls.key") else {
        return;
    };
    match probe::looks_like_private_key(&key) {
        // The mode is the whole story for a key that is otherwise fine, so
        // the two are one row rather than two.
        Ok(true) => match file_mode(&key) {
            Some(mode) if mode & 0o077 != 0 => report.push_fix(
                scope,
                "tls.key",
                Level::Warn,
                format!("mode {mode:04o} — a private key readable beyond its owner"),
                format!("chmod 600 {}", fmt::tilde(&key)),
            ),
            Some(mode) => report.push(scope, "tls.key", Level::Ok, format!("{mode:04o}, owner-only")),
            None => report.push(scope, "tls.key", Level::Ok, "present"),
        },
        Ok(false) => report.push(
            scope,
            "tls.key",
            Level::Warn,
            "does not look like a PEM private key",
        ),
        Err(e) => report.push(scope, "tls.key", Level::Warn, e),
    }
}

// ------------------------------------------------------------------ store

fn check_store(layout: &Layout, active: Option<&str>, report: &mut Report) {
    if !layout.store.is_dir() {
        report.push_fix(
            "slots",
            "store",
            Level::Info,
            format!("{} does not exist yet", fmt::tilde(&layout.store)),
            "owl-env save <name>",
        );
        return;
    }
    report.push("slots", "store", Level::Ok, fmt::tilde(&layout.store));
    check_mode_dir(report, "slots", "store mode", &layout.store);

    let count = std::fs::read_dir(&layout.store)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().is_dir())
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .count()
        })
        .unwrap_or(0);
    report.push(
        "slots",
        "saved",
        Level::Ok,
        format!("{count} slot{}", fmt::plural(count)),
    );

    let Some(active) = active else {
        if count > 0 {
            report.push_fix(
                "slots",
                "active",
                Level::Info,
                "no slot is marked active",
                "owl-env use <name>, or owl-env save <name>",
            );
        }
        return;
    };

    // Has the live .env drifted from the slot it came from? This is the
    // state where `owl-env use` on some other slot would quietly discard
    // edits nobody remembers making.
    let stored = layout.store.join(active).join("env");
    let live = layout.env_file.clone();
    match (std::fs::read(&stored), std::fs::read(&live)) {
        (Ok(a), Ok(b)) if a == b => {
            report.push("slots", "active", Level::Ok, format!("{active}, .env matches"))
        }
        (Ok(_), Ok(_)) => report.push_fix(
            "slots",
            "active",
            Level::Warn,
            format!("{active}, but .env has changed since it was saved"),
            format!("owl-env diff {active}, then owl-env save {active} --force"),
        ),
        _ => report.push("slots", "active", Level::Info, active.to_string()),
    }
}

// ------------------------------------------------------------------ modes

fn file_mode(path: &Path) -> Option<u32> {
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

/// Warn when a credential file is readable by anyone but its owner.
///
/// Only reported when it is wrong: a row saying "0600, as it should be"
/// for every file would bury the ones that matter.
fn check_mode(report: &mut Report, scope: &str, item: &str, path: &Path, why: &str) {
    let Some(mode) = file_mode(path) else {
        return;
    };
    if mode & 0o077 != 0 {
        report.push_fix(
            scope,
            item,
            Level::Warn,
            format!("mode {mode:04o} — readable beyond its owner, and {why}"),
            format!("chmod 600 {}", fmt::tilde(path)),
        );
    }
}

fn check_mode_dir(report: &mut Report, scope: &str, item: &str, path: &Path) {
    let Some(mode) = file_mode(path) else {
        return;
    };
    if mode & 0o077 != 0 {
        report.push_fix(
            scope,
            item,
            Level::Warn,
            format!("mode {mode:04o} — every slot inside holds live credentials"),
            format!("chmod -R go-rwx {}", fmt::tilde(path)),
        );
    } else {
        report.push(scope, item, Level::Ok, format!("{mode:04o}, owner-only"));
    }
}

#[cfg(test)]
mod tests {
    /// `admin` logs in as `openshell-admin`, and owl-env used to call that
    /// the one hard failure in its report -- telling you to log out of
    /// Keycloak to fix a login that was correct. Pinned against
    /// headless-login.sh so the two cannot drift apart silently.
    #[test]
    fn admin_logs_in_as_openshell_admin() {
        assert_eq!(super::expected_subject_for("admin"), "openshell-admin");
        assert_eq!(super::expected_subject_for("amaya"), "amaya");
        assert_eq!(super::expected_subject_for("bruno"), "bruno");

        const HEADLESS_SH: &str = include_str!("../../../scripts/headless-login.sh");
        assert!(
            HEADLESS_SH.contains("admin) printf 'openshell-admin'"),
            "headless-login.sh no longer maps admin to openshell-admin; \
             expected_subject_for is now wrong"
        );
    }

    use super::*;

    fn env_from(contents: &str) -> EnvFacts {
        EnvFacts {
            facts: crate::facts::from_env_file(contents),
            set: crate::facts::keys_set(contents),
        }
    }

    #[test]
    fn the_endpoint_matches_what_the_scripts_derive() {
        let env = env_from("OPENSHELL_NAMESPACE=owl\nCLUSTER_APPS_DOMAIN=apps.ocp.x.example.com\n");
        assert_eq!(
            env.expected_endpoint().as_deref(),
            Some("https://openshell-owl.apps.ocp.x.example.com:443")
        );
        // A half-filled .env yields no endpoint rather than a wrong one.
        assert_eq!(env_from("OPENSHELL_NAMESPACE=owl\n").expected_endpoint(), None);
    }

    #[test]
    fn the_other_demos_realm_is_a_failure_not_a_warning() {
        // Importing OWL's realm over `openshell` destroys the keycloak-oidc
        // demo's clients. It must stop the run, not decorate it.
        let (_dir, layout) = test_layout("KEYCLOAK_REALM=openshell\nKEYCLOAK_HOST=kc.example.com\n");
        let mut report = Report::default();
        check_env(&layout, &mut report);
        let realm = report
            .checks
            .iter()
            .find(|c| c.item == "realm")
            .expect("a realm check");
        assert_eq!(realm.level, Level::Fail);
        assert!(realm.fix.as_deref().unwrap().contains("KEYCLOAK_REALM=owl"));
    }

    #[test]
    fn a_missing_agent_credential_is_reported_without_naming_a_value() {
        let mut report = Report::default();
        check_agent(&env_from("OWL_AGENT=codex\n"), &mut report);
        let agent = report.checks.iter().find(|c| c.item == "agent").unwrap();
        assert_eq!(agent.level, Level::Fail);
        assert!(agent.detail.contains("CODEX_API_KEY"));

        // Present: still no value, only the fact that it is set.
        let mut report = Report::default();
        check_agent(&env_from("OWL_AGENT=codex\nCODEX_API_KEY=sk-not-a-real-key\n"), &mut report);
        let rendered = format!("{:?}", report.checks.iter().map(|c| &c.detail).collect::<Vec<_>>());
        assert!(rendered.contains("credential set"));
        assert!(!rendered.contains("sk-not-a-real-key"), "a secret reached the report");
    }

    #[test]
    fn no_check_ever_carries_a_secret_from_env() {
        // The broad version of the test above: run the whole env section
        // over a .env full of credentials and assert none appear.
        let (_dir, layout) = test_layout(
            "CLUSTER_APPS_DOMAIN=apps.ocp.x.example.com\n\
             OPENSHELL_NAMESPACE=owl\nKEYCLOAK_REALM=owl\nKEYCLOAK_HOST=kc.x.example.com\n\
             KEYCLOAK_ADMIN_PASSWORD=hunter2\nANTHROPIC_API_KEY=sk-not-a-real-key\n\
             OWL_SENTINEL_CLIENT_SECRET=also-secret\n",
        );
        let mut report = Report::default();
        check_env(&layout, &mut report);
        let rendered = format!(
            "{:?}",
            report
                .checks
                .iter()
                .map(|c| format!("{} {} {:?}", c.item, c.detail, c.fix))
                .collect::<Vec<_>>()
        );
        for secret in ["hunter2", "sk-not-a-real-key", "also-secret"] {
            assert!(!rendered.contains(secret), "{secret} reached the report");
        }
    }

    #[test]
    fn a_world_readable_env_is_flagged_with_the_chmod_that_fixes_it() {
        let (_dir, layout) = test_layout("KEYCLOAK_HOST=kc.example.com\n");
        std::fs::set_permissions(
            layout.env_file.clone(),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let mut report = Report::default();
        check_env(&layout, &mut report);
        let mode = report
            .checks
            .iter()
            .find(|c| c.item == ".env" && c.level == Level::Warn)
            .expect("a mode warning");
        assert!(mode.detail.contains("0644"));
        assert!(mode.fix.as_deref().unwrap().starts_with("chmod 600"));
    }

    #[test]
    fn the_worst_level_drives_the_exit_code() {
        let mut report = Report::default();
        report.push("a", "x", Level::Ok, "fine");
        assert_eq!(report.worst(), Level::Ok);
        report.push("a", "y", Level::Warn, "hmm");
        assert_eq!(report.worst(), Level::Warn);
        report.push("a", "z", Level::Fail, "no");
        assert_eq!(report.worst(), Level::Fail);
        assert_eq!(report.count(Level::Warn), 1);
        assert_eq!(report.scopes(), ["a"]);
    }

    /// An unsigned JWT with just an `exp`, which is all `status` reads.
    fn jwt(exp: i64) -> String {
        use base64::Engine;
        let enc = |v: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v);
        format!("{}.{}.sig", enc("{}"), enc(&format!("{{\"exp\":{exp}}}")))
    }

    /// Run `check_token` for one persona holding the given token file.
    fn token_report(scope: &str, token_json: String) -> Report {
        let dir = TempDir::new(&format!("token-{scope}"));
        let gw = dir.path.join("state/openshell/gateways/owl");
        std::fs::create_dir_all(&gw).unwrap();
        std::fs::write(gw.join("oidc_token.json"), token_json).unwrap();
        let persona = crate::slot::Persona {
            id: scope.into(),
            root: dir.path.clone(),
            config_home: dir.path.join("config"),
            state_home: dir.path.join("state"),
        };
        let mut report = Report::default();
        check_token(&persona, "owl", scope, &mut report);
        report
    }

    fn now() -> i64 {
        chrono::Utc::now().timestamp()
    }

    #[test]
    fn a_login_whose_refresh_token_died_is_stale_and_points_at_headless_login() {
        // What a bundle looks like the day after it was exported.
        let report = token_report(
            "amaya",
            format!(
                r#"{{"access_token":"{}","refresh_token":"{}"}}"#,
                jwt(now() - 86_400),
                jwt(now() - 80_000)
            ),
        );
        assert_eq!(report.worst(), Level::Fail);
        let check = report.checks.iter().find(|c| c.item == "login").expect("a login row");
        assert!(check.detail.contains("stale"), "{}", check.detail);
        let fix = check.fix.as_deref().unwrap();
        assert!(fix.contains("scripts/headless-login.sh amaya"), "{fix}");
    }

    #[test]
    fn an_expired_access_token_with_a_live_refresh_token_is_not_stale() {
        let report = token_report(
            "bruno",
            format!(
                r#"{{"access_token":"{}","refresh_token":"{}"}}"#,
                jwt(now() - 60),
                jwt(now() + 1_800)
            ),
        );
        assert_ne!(report.worst(), Level::Fail);
        assert!(report.checks.iter().any(|c| c.detail.contains("refreshes on next use")));
    }

    #[test]
    fn no_refresh_token_at_all_is_stale_too() {
        let report = token_report("admin", format!(r#"{{"access_token":"{}"}}"#, jwt(now() - 60)));
        assert_eq!(report.worst(), Level::Fail);
        let fix = report.checks.iter().find_map(|c| c.fix.as_deref()).unwrap();
        assert!(fix.contains("scripts/headless-login.sh admin"), "{fix}");
    }

    #[test]
    fn a_persona_with_no_headless_path_is_sent_to_the_browser_login() {
        let report = token_report("celia", format!(r#"{{"access_token":"{}"}}"#, jwt(now() - 60)));
        let fix = report.checks.iter().find_map(|c| c.fix.as_deref()).unwrap();
        assert!(fix.contains("03-connect-gateway.sh") && !fix.contains("headless"), "{fix}");
    }

    /// A temp directory standing in for the repository, holding a `.env`.
    /// Returns the guard alongside, so the directory outlives the layout.
    fn test_layout(env: &str) -> (TempDir, crate::slot::Layout) {
        let dir = TempDir::new("status");
        std::fs::write(dir.path.join(".env"), env).unwrap();
        let home = dir.path.join("home");
        let layout = crate::slot::Layout {
            repo: dir.path.clone(),
            env_file: dir.path.join(".env"),
            store: home.join(".config/abds-owl/envs"),
            persona_root: home.join(".local/state/abds-owl"),
            openshell_config: home.join(".config/openshell"),
            openshell_state: home.join(".local/state/openshell"),
            kube: crate::slot::KubeSelection { paths: vec![], matched_cluster: false },
            extra: vec![],
            apps_domain: None,
        };
        (dir, layout)
    }

    struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let path = std::env::temp_dir().join(format!(
                "owl-env-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TempDir { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}
