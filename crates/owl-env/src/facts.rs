//! Identifying facts pulled out of a slot's files, so `list` is readable.
//!
//! Non-secret values only. Nothing here may return a key, a token or a
//! password: the manifest is plain JSON sitting next to the credentials,
//! and duplicating a secret into it would be a gift to anyone who only
//! got as far as reading the index.

/// Keys that are safe to echo. Anything not on this list is not recorded,
/// so adding a secret to `.env` cannot leak it into a manifest by default.
const SAFE_ENV_KEYS: &[(&str, &str)] = &[
    ("CLUSTER_APPS_DOMAIN", "apps_domain"),
    ("OPENSHELL_NAMESPACE", "namespace"),
    ("KEYCLOAK_HOST", "keycloak"),
    ("KEYCLOAK_REALM", "realm"),
    ("OWL_AGENT", "agent"),
    ("SENTINEL_AUTH", "sentinel_auth"),
    ("OPENSHELL_CHART_VERSION", "openshell_chart"),
    ("OPENSHELL_GATEWAY_NAME", "gateway"),
];

/// Read the safe facts out of a `.env`.
pub fn from_env_file(contents: &str) -> Vec<(String, String)> {
    let mut facts = Vec::new();
    for (key, value) in pairs(contents) {
        if let Some((_, label)) = SAFE_ENV_KEYS.iter().find(|(k, _)| *k == key) {
            facts.push(((*label).to_string(), value));
        }
    }
    facts
}

/// The *names* of every key in a `.env` that has a non-empty value.
///
/// `status` needs to say whether `ANTHROPIC_API_KEY` is filled in without
/// the allow-list above letting its value anywhere near the output. This
/// is how: names only, values dropped on the floor. A test asserts that no
/// value survives the call, because the whole point of the allow-list is
/// lost the moment a second function starts handing out `.env` contents.
pub fn keys_set(contents: &str) -> Vec<String> {
    pairs(contents).into_iter().map(|(key, _)| key).collect()
}

/// `KEY=VALUE` lines with a non-empty value, comments and quotes stripped.
fn pairs(contents: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        // Strip a trailing comment, then surrounding quotes.
        let value = value
            .split(" #")
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim();
        if value.is_empty() {
            continue;
        }
        out.push((key.trim().to_string(), value.to_string()));
    }
    out
}

/// The current context name out of a kubeconfig.
///
/// A deliberate one-line scan rather than a YAML parser: this is a display
/// nicety for `list`, and pulling in a YAML dependency to render one string
/// in a tool that handles credentials is a poor trade. A kubeconfig shape
/// it cannot read simply yields no fact.
pub fn kube_context(contents: &str) -> Option<String> {
    contents
        .lines()
        .map(str::trim_end)
        .find_map(|line| line.strip_prefix("current-context:"))
        .map(|v| v.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|v| !v.is_empty())
}

/// Every `server:` URL in a kubeconfig.
///
/// All of them, not just the current context's: picking the right one
/// needs real YAML, and for a warning it is enough to ask whether *any*
/// cluster in the file is the one `.env` is pointing at.
pub fn kube_servers(contents: &str) -> Vec<String> {
    contents
        .lines()
        .filter_map(|line| line.trim().strip_prefix("server:"))
        .map(|v| v.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

/// Everything after the first DNS label, which is what identifies a
/// cluster: `apps.ocp.sandbox341.example.com`
/// and `api.ocp.sandbox341.example.com` share `ocp.sandbox341.example.com`,
/// which is what makes them the same cluster.
pub fn cluster_suffix(host: &str) -> Option<String> {
    let host = host
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let host = host.split('/').next()?.split(':').next()?;
    let (_, rest) = host.split_once('.')?;
    (!rest.is_empty() && rest.contains('.')).then(|| rest.to_ascii_lowercase())
}

/// Does any cluster in the kubeconfig belong to the same cluster as the
/// apps domain from `.env`?
///
/// `None` when there is nothing to compare, so a missing kubeconfig does
/// not produce a scary warning.
pub fn kubeconfig_matches_env(apps_domain: Option<&str>, servers: &[String]) -> Option<bool> {
    let wanted = cluster_suffix(apps_domain?)?;
    if servers.is_empty() {
        return None;
    }
    Some(
        servers
            .iter()
            .filter_map(|s| cluster_suffix(s))
            .any(|s| s == wanted),
    )
}

/// A short cluster label, preferring the apps domain and falling back to
/// the Keycloak host.
pub fn cluster_label(facts: &[(String, String)]) -> Option<String> {
    let get = |k: &str| {
        facts
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
    };
    get("apps_domain").or_else(|| get("keycloak"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# a comment
OPENSHELL_NAMESPACE=owl              # everything lands here
KEYCLOAK_REALM=owl
CLUSTER_APPS_DOMAIN=apps.ocp.sandbox341.opentlc.com
KEYCLOAK_ADMIN_PASSWORD=hunter2
ANTHROPIC_API_KEY=sk-not-a-real-key
OWL_AGENT=claude-code
EMPTY=
QUOTED="quoted-value"
"#;

    #[test]
    fn only_safe_keys_are_recorded() {
        let facts = from_env_file(SAMPLE);
        let keys: Vec<&str> = facts.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"namespace"));
        assert!(keys.contains(&"realm"));
        assert!(keys.contains(&"apps_domain"));
        assert!(keys.contains(&"agent"));
    }

    #[test]
    fn no_secret_reaches_the_manifest() {
        // The manifest sits in plain JSON next to the credentials. If this
        // ever fails, a slot's index is leaking its own contents.
        let rendered = format!("{:?}", from_env_file(SAMPLE));
        assert!(!rendered.contains("hunter2"));
        assert!(!rendered.contains("sk-not-a-real-key"));
        assert!(!rendered.to_lowercase().contains("password"));
        assert!(!rendered.to_lowercase().contains("api_key"));
    }

    #[test]
    fn keys_set_names_the_keys_and_never_the_values() {
        // `status` uses this to say "ANTHROPIC_API_KEY is set" without the
        // allow-list letting its value out. If a value ever survives the
        // call, that whole guarantee is gone.
        let keys = keys_set(SAMPLE);
        assert!(keys.contains(&"KEYCLOAK_ADMIN_PASSWORD".to_string()));
        assert!(keys.contains(&"ANTHROPIC_API_KEY".to_string()));
        let rendered = format!("{keys:?}");
        assert!(!rendered.contains("hunter2"));
        assert!(!rendered.contains("sk-not-a-real-key"));

        // An empty value is "not set", the way .env.example ships it --
        // otherwise a copied-but-unfilled template reads as configured.
        assert!(!keys_set("EMPTY=\n").contains(&"EMPTY".to_string()));
        assert!(!keys.contains(&"EMPTY".to_string()));
    }

    #[test]
    fn trailing_comments_and_quotes_are_stripped() {
        let facts = from_env_file(SAMPLE);
        let get = |k: &str| {
            facts
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("namespace"), Some("owl"), "the inline comment is gone");
    }

    #[test]
    fn an_empty_value_is_not_a_fact() {
        assert!(from_env_file("OPENSHELL_NAMESPACE=\n").is_empty());
        assert!(from_env_file("OPENSHELL_NAMESPACE=   \n").is_empty());
    }

    #[test]
    fn malformed_lines_are_skipped_rather_than_fatal() {
        assert!(from_env_file("no equals sign here\n\n#\n").is_empty());
    }

    #[test]
    fn the_kube_context_is_read_when_present() {
        let kubeconfig = "apiVersion: v1\ncurrent-context: default/api-ocp-sandbox341:6443/redhat\nkind: Config\n";
        assert_eq!(
            kube_context(kubeconfig).as_deref(),
            Some("default/api-ocp-sandbox341:6443/redhat")
        );
        assert_eq!(kube_context("kind: Config\n"), None);
        assert_eq!(kube_context("current-context:\n"), None);
    }

    #[test]
    fn a_kubeconfig_pointing_at_another_cluster_is_detected() {
        // The real case that prompted this: .env said sandbox341 while the
        // kubeconfig still pointed at a dead sandbox1346.
        let apps = Some("apps.ocp.sandbox341.opentlc.com");
        let wrong = vec!["https://api.ocp.sandbox1346.opentlc.com:6443".to_string()];
        let right = vec!["https://api.ocp.sandbox341.opentlc.com:6443".to_string()];
        assert_eq!(kubeconfig_matches_env(apps, &wrong), Some(false));
        assert_eq!(kubeconfig_matches_env(apps, &right), Some(true));
        // One right among several is a match: a kubeconfig holds many.
        let mixed = [wrong, right].concat();
        assert_eq!(kubeconfig_matches_env(apps, &mixed), Some(true));
    }

    #[test]
    fn nothing_to_compare_is_not_a_warning() {
        assert_eq!(kubeconfig_matches_env(None, &[]), None);
        assert_eq!(kubeconfig_matches_env(Some("apps.ocp.x.example.com"), &[]), None);
        // A bare hostname has no cluster suffix to compare.
        assert_eq!(kubeconfig_matches_env(Some("localhost"), &["https://x".into()]), None);
    }

    #[test]
    fn server_urls_are_read_out_of_a_kubeconfig() {
        let kubeconfig = "clusters:\n- cluster:\n    server: https://api.a.example.com:6443\n- cluster:\n    server: https://api.b.example.com:6443\n";
        assert_eq!(
            kube_servers(kubeconfig),
            ["https://api.a.example.com:6443", "https://api.b.example.com:6443"]
        );
        assert!(kube_servers("kind: Config\n").is_empty());
    }

    #[test]
    fn the_cluster_label_falls_back_to_keycloak() {
        let only_keycloak = vec![("keycloak".to_string(), "kc.example.com".to_string())];
        assert_eq!(
            cluster_label(&only_keycloak).as_deref(),
            Some("kc.example.com")
        );
        assert_eq!(cluster_label(&[]), None);
    }
}
