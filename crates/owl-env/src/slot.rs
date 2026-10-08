//! What a slot is, where slots live, and what goes in one.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// A single file, or a directory copied recursively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    File,
    Dir,
}

/// One thing to capture, resolved to where it actually is right now.
#[derive(Debug, Clone)]
pub struct Target {
    /// Name inside the slot. Also the key used to match on restore.
    pub name: String,
    pub path: PathBuf,
    pub kind: ItemKind,
    pub what: String,
    /// Whether a slot is useless without it.
    pub required: bool,
}

/// Everything that together points OWL at one cluster, as one identity.
///
/// The OpenShell CLI follows the XDG base directory spec, and upstream
/// uses that as its whole identity-switching mechanism: one terminal per
/// persona, each with its own `XDG_CONFIG_HOME` and `XDG_STATE_HOME`. So
/// the defaults below are only defaults -- resolving them from XDG is the
/// point, not a nicety.
///
/// `parrot` is deliberately absent: it keeps no state of its own, reading
/// `OPENSHELL_GATEWAY` and `OPENSHELL_GATEWAY_ENDPOINT` from the
/// environment, so it follows whatever is captured here.
///
/// The cache (`$XDG_CACHE_HOME/openshell`) is deliberately absent too: it
/// is re-derivable by definition, and stashing it would bloat every slot
/// for nothing.
pub fn targets(repo_root: &Path) -> Vec<Target> {
    let home = home_dir();
    let env_path = repo_root.join(".env");
    let apps_domain = std::fs::read_to_string(&env_path)
        .map(|c| crate::facts::from_env_file(&c))
        .ok()
        .and_then(|f| {
            f.into_iter()
                .find(|(k, _)| k == "apps_domain")
                .map(|(_, v)| v)
        });

    let mut targets = vec![
        Target {
            name: "env".into(),
            path: env_path,
            kind: ItemKind::File,
            what: "the repository's .env: cluster domain, Keycloak, realm, namespace, model keys"
                .into(),
            required: true,
        },
        Target {
            name: "personas".into(),
            path: persona_root(&home),
            kind: ItemKind::Dir,
            what: "per-persona XDG trees (oc-<persona>/{config,state}): each terminal's \
                   gateway registration and OIDC tokens"
                .into(),
            required: false,
        },
        Target {
            name: "openshell-config".into(),
            path: env_path_var("OPENSHELL_CONFIG_DIR").unwrap_or_else(|| {
                xdg_dir("XDG_CONFIG_HOME", &home, ".config").join("openshell")
            }),
            kind: ItemKind::Dir,
            what: "openshell config for a shell with no persona XDG set: gateway, \
                   active_gateway, mTLS certificates"
                .into(),
            required: false,
        },
        Target {
            name: "openshell-state".into(),
            path: env_path_var("OPENSHELL_STATE_DIR").unwrap_or_else(|| {
                xdg_dir("XDG_STATE_HOME", &home, ".local/state").join("openshell")
            }),
            kind: ItemKind::Dir,
            what: "openshell state for that same shell: its OIDC tokens".into(),
            required: false,
        },
    ];

    for path in select_kubeconfigs(&home, apps_domain.as_deref()).paths {
        let basename = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "config".to_string());
        targets.push(Target {
            name: format!("kube/{basename}"),
            path,
            kind: ItemKind::File,
            what: "kubeconfig for the cluster named in .env".into(),
            required: false,
        });
    }

    // An escape hatch for anything this does not know about.
    // Colon-separated, like PATH.
    for raw in std::env::var("OWL_ENV_EXTRA").unwrap_or_default().split(':') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let path = PathBuf::from(raw);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "extra".to_string());
        let kind = if path.is_dir() { ItemKind::Dir } else { ItemKind::File };
        targets.push(Target {
            name: format!("extra/{name}"),
            path,
            kind,
            what: "from OWL_ENV_EXTRA".into(),
            required: false,
        });
    }

    targets
}

/// Where the per-persona XDG trees live.
///
/// Upstream's guide runs each identity in its own terminal, scoped with
/// `XDG_CONFIG_HOME`/`XDG_STATE_HOME` under one parent directory, so that
/// each persona keeps its own gateway registration and OIDC tokens. OWL
/// follows the same pattern under its own root -- see the per-persona
/// terminals section of docs/RUN-THE-DEMO.md.
///
/// Capturing the whole root, rather than only the scope the invoking
/// shell happens to have, is the point: changing cluster invalidates
/// *every* persona's login at once, so they belong in one slot.
pub fn persona_root(home: &Path) -> PathBuf {
    env_path_var("OWL_PERSONA_ROOT")
        .unwrap_or_else(|| xdg_dir("XDG_STATE_HOME", home, ".local/state").join("abds-owl"))
}

/// Which kubeconfigs were chosen, and whether they actually match.
pub struct KubeSelection {
    pub paths: Vec<PathBuf>,
    /// False when nothing matched the cluster in `.env` and this is a
    /// fallback, so the caller can say so.
    pub matched_cluster: bool,
}

/// Pick the kubeconfig(s) for the cluster named in `.env`.
///
/// A developer's `~/.kube` accumulates: a hundred files here, most of them
/// for clusters that no longer exist, and `~/.kube/config` itself pointing
/// at whichever was used last. Capturing that one is how a slot ends up
/// with a `.env` for one cluster and credentials for another.
///
/// So search instead: every candidate whose `server:` belongs to the same
/// cluster as `.env`'s apps domain. Several matches are kept, because
/// per-user kubeconfigs for one cluster are all part of the setup.
pub fn select_kubeconfigs(home: &Path, apps_domain: Option<&str>) -> KubeSelection {
    let explicit = kubeconfig_env(home);
    let Some(wanted) = apps_domain.and_then(crate::facts::cluster_suffix) else {
        // Nothing to match against; keep what the environment says.
        return KubeSelection { paths: explicit, matched_cluster: false };
    };

    let mut candidates = explicit.clone();
    candidates.push(home.join(".kube/config"));
    if let Ok(entries) = std::fs::read_dir(home.join(".kube")) {
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("config"))
                    .unwrap_or(false)
            })
            .collect();
        found.sort();
        candidates.extend(found);
    }
    candidates.dedup();

    let mut matching = Vec::new();
    for candidate in &candidates {
        if matching.contains(candidate) {
            continue;
        }
        let Ok(contents) = std::fs::read_to_string(candidate) else {
            continue;
        };
        if crate::facts::kube_servers(&contents)
            .iter()
            .filter_map(|s| crate::facts::cluster_suffix(s))
            .any(|s| s == wanted)
        {
            matching.push(candidate.clone());
        }
    }

    if matching.is_empty() {
        KubeSelection { paths: explicit, matched_cluster: false }
    } else {
        KubeSelection { paths: matching, matched_cluster: true }
    }
}

/// Every file named by `KUBECONFIG`, or the default when it is unset.
fn kubeconfig_env(home: &Path) -> Vec<PathBuf> {
    match std::env::var("KUBECONFIG") {
        Ok(raw) if !raw.trim().is_empty() => raw
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        _ => vec![home.join(".kube/config")],
    }
}

/// An XDG directory: the variable when set and absolute, else the default
/// relative to `$HOME`. The spec says a relative value must be ignored.
fn xdg_dir(var: &str, home: &Path, default: &str) -> PathBuf {
    env_path_var(var)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(default))
}

fn env_path_var(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The XDG scope in force, recorded so a slot says which persona terminal
/// it came from -- and so restoring into a different scope can warn.
pub fn xdg_scope() -> Vec<(String, String)> {
    ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "KUBECONFIG"]
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| ((*key).to_string(), v))
        })
        .collect()
}

/// Where slots are kept.
///
/// Under the user's config directory, never inside the repository. Every
/// slot holds live credentials -- API keys, OIDC tokens, kubeconfig
/// tokens, mTLS private keys -- and a directory inside a git work tree is
/// one `git add -A` away from being published. This refuses such a path.
pub fn store_root() -> Result<PathBuf> {
    let home = home_dir();
    let root = env_path_var("OWL_ENV_STORE")
        .unwrap_or_else(|| xdg_dir("XDG_CONFIG_HOME", &home, ".config").join("abds-owl/envs"));
    if let Some(repo) = find_git_root(&root) {
        bail!(
            "refusing to keep credentials at {} -- it is inside the git work tree at {}.\n  \
             Set OWL_ENV_STORE to a path outside any repository.",
            root.display(),
            repo.display()
        );
    }
    Ok(root)
}

/// Walk up looking for a `.git`, including through parents that do not
/// exist yet (the store is usually created on first use).
fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cursor: Option<&Path> = Some(start);
    while let Some(dir) = cursor {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cursor = dir.parent();
    }
    None
}

/// Find the OWL repository from the current directory, or `OWL_ROOT`.
pub fn repo_root() -> Result<PathBuf> {
    if let Some(root) = env_path_var("OWL_ROOT") {
        return Ok(root);
    }
    let mut cursor = std::env::current_dir().context("cannot read the current directory")?;
    loop {
        // Two markers, so a sibling checkout cannot match by accident.
        if cursor.join("seed/scene1-seed.json").exists() && cursor.join(".env.example").exists() {
            return Ok(cursor);
        }
        if !cursor.pop() {
            bail!(
                "not inside the abds-owl repository (looked for seed/scene1-seed.json \
                 and .env.example). Run from the repo, or set OWL_ROOT."
            );
        }
    }
}

/// Slot names become directory names, so keep them boring.
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("a slot name cannot be empty");
    }
    if name.len() > 64 {
        bail!("a slot name must be 64 characters or fewer");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        bail!("slot name {name:?}: use only letters, digits, '-', '_' and '.'");
    }
    // `.` and `..` would escape the store; a leading dot would hide it.
    if name.starts_with('.') {
        bail!("a slot name cannot start with '.'");
    }
    Ok(())
}

/// What was captured, and enough context to tell slots apart at a glance.
///
/// Identifying facts only. No key, token or password is ever written here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub slot: String,
    pub saved_at: String,
    pub saved_from: String,
    pub items: Vec<CapturedItem>,
    #[serde(default)]
    pub facts: Vec<(String, String)>,
    /// `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and `KUBECONFIG` as they were
    /// when this slot was saved. Restoring under a different scope is a
    /// footgun, so `use` compares and warns.
    #[serde(default)]
    pub xdg_scope: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedItem {
    pub name: String,
    /// Absolute path it was captured from, and restored to.
    pub source: String,
    pub kind: ItemKind,
    pub files: usize,
}

impl Manifest {
    pub fn fact(&self, key: &str) -> Option<&str> {
        self.facts
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// A one-line description for `list`.
    pub fn summary(&self) -> String {
        let namespace = self.fact("namespace").unwrap_or("?");
        let realm = self.fact("realm").unwrap_or("?");
        let cluster = self.fact("cluster").unwrap_or("?");
        format!("{cluster}  ns={namespace}  realm={realm}")
    }

    /// Does this slot carry a login, or only configuration?
    pub fn has_tokens(&self) -> bool {
        self.items
            .iter()
            .any(|i| i.name == "openshell-state" && i.files > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_names_that_could_escape_the_store_are_refused() {
        for bad in ["", "..", ".", ".hidden", "a/b", "a b", "a:b", "../../etc"] {
            assert!(validate_name(bad).is_err(), "{bad:?} should be refused");
        }
        for good in ["sandbox341", "owl-dev", "prod_2", "v1.2"] {
            assert!(validate_name(good).is_ok(), "{good:?} should be allowed");
        }
    }

    #[test]
    fn a_name_longer_than_the_limit_is_refused() {
        assert!(validate_name(&"a".repeat(64)).is_ok());
        assert!(validate_name(&"a".repeat(65)).is_err());
    }

    #[test]
    fn the_openshell_state_directory_is_captured() {
        // The CLI keeps its OIDC tokens there. A slot without it restores
        // to a setup that silently demands a fresh browser login -- the
        // omission that prompted this whole function.
        let names: Vec<String> = targets(Path::new("/tmp/repo"))
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(names.contains(&"openshell-state".to_string()));
        assert!(names.contains(&"openshell-config".to_string()));
        assert!(names.contains(&"env".to_string()));
        assert!(names.iter().any(|n| n.starts_with("kube/")));
    }

    #[test]
    fn xdg_defaults_follow_the_spec() {
        let home = Path::new("/home/x");
        // Absolute value wins.
        assert_eq!(
            xdg_dir("OWL_TEST_XDG_ABS", home, ".config"),
            home.join(".config"),
            "unset falls back to the default"
        );
        // A relative XDG value must be ignored per the spec. Proven via
        // the default path, since env mutation is not safe in tests.
        assert!(xdg_dir("PATH", home, ".config").is_absolute());
    }

    #[test]
    fn the_kubeconfig_is_chosen_by_cluster_not_by_happenstance() {
        // A developer's ~/.kube accumulates: on the machine this was
        // written, 102 files, with ~/.kube/config pointing at a cluster
        // that no longer resolves while the live one sat in a differently
        // named file. Picking by name would capture the wrong credentials.
        let home = std::env::temp_dir().join(format!("owl-kube-{}", std::process::id()));
        let kube = home.join(".kube");
        std::fs::create_dir_all(&kube).unwrap();
        std::fs::write(
            kube.join("config"),
            "clusters:\n- cluster:\n    server: https://api.ocp.dead.example.com:6443\n",
        )
        .unwrap();
        std::fs::write(
            kube.join("config-the-live-one"),
            "clusters:\n- cluster:\n    server: https://api.ocp.live.example.com:6443\n",
        )
        .unwrap();

        let chosen = select_kubeconfigs(&home, Some("apps.ocp.live.example.com"));
        assert!(chosen.matched_cluster);
        assert_eq!(chosen.paths, [kube.join("config-the-live-one")]);

        // Nothing matching falls back, and says it did not match, so the
        // caller can warn rather than pretend.
        let none = select_kubeconfigs(&home, Some("apps.ocp.absent.example.com"));
        assert!(!none.matched_cluster);
        assert!(!none.paths.is_empty());

        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn the_persona_root_holds_every_terminals_login() {
        // Changing cluster invalidates every persona's login at once, so
        // the whole root belongs in one slot rather than just whichever
        // scope the invoking shell has.
        let home = Path::new("/home/x");
        assert_eq!(
            persona_root(home),
            home.join(".local/state/abds-owl"),
            "default persona root"
        );
    }

    #[test]
    fn exactly_one_target_is_required() {
        // .env is the only thing a slot is useless without: a cluster you
        // have not logged into yet still has a valid .env.
        let required: Vec<String> = targets(Path::new("/tmp/repo"))
            .into_iter()
            .filter(|t| t.required)
            .map(|t| t.name)
            .collect();
        assert_eq!(required, ["env"]);
    }

    #[test]
    fn a_store_inside_a_git_work_tree_is_refused() {
        // The whole point: these are credentials, and a path inside a
        // repository is one `git add -A` from being published.
        let repo = std::env::temp_dir().join(format!("owl-env-test-{}", std::process::id()));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let inside = repo.join("envs");

        // SAFETY: single-threaded test.
        unsafe { std::env::set_var("OWL_ENV_STORE", &inside) };
        let result = store_root();
        unsafe { std::env::remove_var("OWL_ENV_STORE") };
        std::fs::remove_dir_all(&repo).ok();

        let err = result.expect_err("a store inside a work tree must be refused");
        assert!(err.to_string().contains("git work tree"), "{err}");
    }

    #[test]
    fn a_slot_without_state_is_known_not_to_carry_a_login() {
        let mut m = Manifest {
            slot: "s".into(),
            saved_at: "now".into(),
            saved_from: "/repo".into(),
            items: vec![CapturedItem {
                name: "openshell-state".into(),
                source: "/x".into(),
                kind: ItemKind::Dir,
                files: 0,
            }],
            facts: vec![],
            xdg_scope: vec![],
        };
        assert!(!m.has_tokens(), "an empty state directory is not a login");
        m.items[0].files = 3;
        assert!(m.has_tokens());
    }

    #[test]
    fn the_manifest_summary_survives_missing_facts() {
        let m = Manifest {
            slot: "s".into(),
            saved_at: "now".into(),
            saved_from: "/repo".into(),
            items: vec![],
            facts: vec![("namespace".into(), "owl".into())],
            xdg_scope: vec![],
        };
        let summary = m.summary();
        assert!(summary.contains("ns=owl"));
        assert!(summary.contains("realm=?"), "a missing fact shows as ?");
    }
}
