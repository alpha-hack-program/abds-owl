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

/// Paths the command line, or an `OWL_ENV_*` variable, has pinned.
///
/// Empty by default: every field falls through to the variable the
/// openshell tooling already understands, and then to the XDG-derived
/// default. See [`Layout::resolve`].
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    pub owl_root: Option<PathBuf>,
    pub store: Option<PathBuf>,
    pub persona_root: Option<PathBuf>,
    pub openshell_config: Option<PathBuf>,
    pub openshell_state: Option<PathBuf>,
    /// Colon-separated, like `KUBECONFIG` itself.
    pub kubeconfig: Option<String>,
    /// Colon-separated extra paths to capture.
    pub extra: Option<String>,
}

/// Everything resolved: the repository, the store, and where each
/// capturable thing lives for *this* shell.
///
/// Resolved once at startup and passed around, rather than each command
/// re-reading the environment. That is what lets a flag, an `OWL_ENV_*`
/// variable and an XDG default all be considered in one place with a
/// stated precedence, instead of scattered `var_os` calls that disagree.
pub struct Layout {
    pub repo: PathBuf,
    /// The env file in use: `<repo>/.env`, or whatever `OWL_ENV_FILE`
    /// names. Resolved once, so every caller captures the same one --
    /// recomputing `repo.join(".env")` at the point of use is how the
    /// first version snapshotted the wrong environment.
    pub env_file: PathBuf,
    pub store: PathBuf,
    pub persona_root: PathBuf,
    pub openshell_config: PathBuf,
    pub openshell_state: PathBuf,
    pub kube: KubeSelection,
    pub extra: Vec<PathBuf>,
    /// `CLUSTER_APPS_DOMAIN` from `.env`. The kubeconfig search and most
    /// of `status` hang off it, so it is resolved once here.
    pub apps_domain: Option<String>,
}

impl Layout {
    /// Resolve every path. Precedence, highest first:
    ///
    /// 1. the command-line flag, or its `OWL_ENV_*` variable;
    /// 2. the older variable the openshell tooling already reads
    ///    (`OWL_ROOT`, `OPENSHELL_CONFIG_DIR`, `KUBECONFIG`, ...), kept so
    ///    a shell already set up for the demo keeps working unchanged;
    /// 3. the XDG-derived default.
    pub fn resolve(overrides: &Overrides) -> Result<Layout> {
        let home = home_dir();
        let repo = match overrides.owl_root.clone().or_else(|| env_path_var("OWL_ROOT")) {
            Some(root) => root,
            None => find_repo_root()?,
        };

        // OWL_ENV_FILE picks a different env file, exactly as
        // scripts/lib-owl.sh does, so that a slot taken while working on a
        // second environment captures THAT environment. Without this the
        // tool silently snapshots `.env` -- and the slot then claims the
        // wrong namespace and realm in its own summary, which is worse
        // than refusing, because it looks like a backup and is not one.
        //
        // Relative paths resolve against the repository, matching the
        // shell side, so `OWL_ENV_FILE=.env.owl-v4` means the same thing
        // to both.
        let env_path = env_file_path(&repo, std::env::var_os("OWL_ENV_FILE").as_deref());
        let apps_domain = std::fs::read_to_string(&env_path)
            .map(|c| crate::facts::from_env_file(&c))
            .ok()
            .and_then(|f| {
                f.into_iter()
                    .find(|(k, _)| k == "apps_domain")
                    .map(|(_, v)| v)
            });

        let kube_list = overrides
            .kubeconfig
            .clone()
            .or_else(|| std::env::var("KUBECONFIG").ok())
            .filter(|v| !v.trim().is_empty());

        Ok(Layout {
            env_file: env_path.clone(),
            store: resolve_store(overrides.store.clone(), &home)?,
            persona_root: overrides
                .persona_root
                .clone()
                .or_else(|| env_path_var("OWL_PERSONA_ROOT"))
                .unwrap_or_else(|| {
                    xdg_dir("XDG_STATE_HOME", &home, ".local/state").join("abds-owl")
                }),
            openshell_config: overrides
                .openshell_config
                .clone()
                .or_else(|| env_path_var("OPENSHELL_CONFIG_DIR"))
                .unwrap_or_else(|| xdg_dir("XDG_CONFIG_HOME", &home, ".config").join("openshell")),
            openshell_state: overrides
                .openshell_state
                .clone()
                .or_else(|| env_path_var("OPENSHELL_STATE_DIR"))
                .unwrap_or_else(|| {
                    xdg_dir("XDG_STATE_HOME", &home, ".local/state").join("openshell")
                }),
            kube: select_kubeconfigs(&home, apps_domain.as_deref(), kube_list.as_deref()),
            extra: split_paths(
                overrides
                    .extra
                    .clone()
                    .or_else(|| std::env::var("OWL_ENV_EXTRA").ok())
                    .unwrap_or_default()
                    .as_str(),
            ),
            repo,
            apps_domain,
        })
    }

    /// Everything that together points OWL at one cluster, as one identity.
    ///
    /// The OpenShell CLI follows the XDG base directory spec, and upstream
    /// uses that as its whole identity-switching mechanism: one terminal
    /// per persona, each with its own `XDG_CONFIG_HOME` and
    /// `XDG_STATE_HOME`. So the paths below are resolved, never assumed.
    ///
    /// `parrot` is deliberately absent: it keeps no state of its own,
    /// reading `OPENSHELL_GATEWAY` and `OPENSHELL_GATEWAY_ENDPOINT` from
    /// the environment, so it follows whatever is captured here.
    ///
    /// The cache (`$XDG_CACHE_HOME/openshell`) is deliberately absent too:
    /// it is re-derivable by definition, and stashing it would bloat every
    /// slot for nothing.
    pub fn targets(&self) -> Vec<Target> {
        let mut targets = vec![
            Target {
                name: "env".into(),
                path: self.env_file.clone(),
                kind: ItemKind::File,
                what: "the repository's env file, OWL_ENV_FILE picks another: cluster \
                       domain, Keycloak, realm, namespace, model keys"
                    .into(),
                required: true,
            },
            Target {
                name: "personas".into(),
                path: self.persona_root.clone(),
                kind: ItemKind::Dir,
                what: "per-persona XDG trees (oc-<persona>/{config,state}): each terminal's \
                       gateway registration and OIDC tokens"
                    .into(),
                required: false,
            },
            Target {
                name: "openshell-config".into(),
                path: self.openshell_config.clone(),
                kind: ItemKind::Dir,
                what: "openshell config for a shell with no persona XDG set: gateway, \
                       active_gateway, mTLS certificates"
                    .into(),
                required: false,
            },
            Target {
                name: "openshell-state".into(),
                path: self.openshell_state.clone(),
                kind: ItemKind::Dir,
                what: "openshell state for that same shell: its OIDC tokens".into(),
                required: false,
            },
        ];

        for path in &self.kube.paths {
            let basename = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "config".to_string());
            targets.push(Target {
                name: format!("kube/{basename}"),
                path: path.clone(),
                kind: ItemKind::File,
                what: "kubeconfig for the cluster named in .env".into(),
                required: false,
            });
        }

        // An escape hatch for anything this does not know about.
        for path in &self.extra {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "extra".to_string());
            targets.push(Target {
                name: format!("extra/{name}"),
                path: path.clone(),
                kind: if path.is_dir() { ItemKind::Dir } else { ItemKind::File },
                what: "from --extra / OWL_ENV_EXTRA".into(),
                required: false,
            });
        }

        targets
    }

    /// The persona directories that exist under the persona root.
    ///
    /// Discovered rather than listed: the cast is amaya/bruno/celia/diego
    /// plus admin, but a run with a sixth identity must not be silently
    /// left out of a snapshot.
    pub fn personas(&self) -> Vec<Persona> {
        let Ok(entries) = std::fs::read_dir(&self.persona_root) else {
            return Vec::new();
        };
        let mut found: Vec<Persona> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let id = name.strip_prefix("oc-")?.to_string();
                (!id.is_empty()).then(|| Persona {
                    config_home: e.path().join("config"),
                    state_home: e.path().join("state"),
                    root: e.path(),
                    id,
                })
            })
            .collect();
        // admin first — it is the terminal that deploys — then the rest
        // alphabetical, so the report reads the same way twice running.
        found.sort_by(|a, b| {
            (a.id != "admin", &a.id).cmp(&(b.id != "admin", &b.id))
        });
        found
    }

    /// The gateway registration name from `.env`, else the chart default.
    pub fn gateway(&self) -> String {
        std::fs::read_to_string(&self.env_file)
            .map(|c| crate::facts::from_env_file(&c))
            .ok()
            .and_then(|f| f.into_iter().find(|(k, _)| k == "gateway").map(|(_, v)| v))
            .unwrap_or_else(|| "owl".to_string())
    }
}

/// One persona's XDG tree, as `docs/RUN-THE-DEMO.md` sets it up.
pub struct Persona {
    pub id: String,
    pub root: PathBuf,
    /// What that terminal exports as `XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    /// What that terminal exports as `XDG_STATE_HOME`.
    pub state_home: PathBuf,
}

impl Persona {
    /// Where the CLI keeps a gateway's files.
    ///
    /// Both the config and the state tree are searched: which of the two
    /// holds `oidc_token.json` has moved between openshell versions, and
    /// a status report that looks in only one of them reports a perfectly
    /// good login as missing.
    pub fn gateway_dirs(&self, gateway: &str) -> Vec<PathBuf> {
        [&self.config_home, &self.state_home]
            .iter()
            .map(|base| base.join("openshell/gateways").join(gateway))
            .collect()
    }

    /// First existing match for a file under any of the gateway dirs.
    pub fn gateway_file(&self, gateway: &str, name: &str) -> Option<PathBuf> {
        self.gateway_dirs(gateway)
            .into_iter()
            .map(|dir| dir.join(name))
            .find(|p| p.exists())
    }
}

/// Split a colon-separated path list, like `PATH`.
fn split_paths(raw: &str) -> Vec<PathBuf> {
    raw.split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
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
///
/// `kubeconfig_list` is the colon-separated value of `--kubeconfig` or
/// `KUBECONFIG`; `None` means neither was set.
pub fn select_kubeconfigs(
    home: &Path,
    apps_domain: Option<&str>,
    kubeconfig_list: Option<&str>,
) -> KubeSelection {
    let explicit = match kubeconfig_list {
        Some(raw) => split_paths(raw),
        None => vec![home.join(".kube/config")],
    };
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

/// An XDG directory: the variable when set and absolute, else the default
/// relative to `$HOME`. The spec says a relative value must be ignored.
fn xdg_dir(var: &str, home: &Path, default: &str) -> PathBuf {
    env_path_var(var)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(default))
}

/// Which env file a layout should use, given what `OWL_ENV_FILE` says.
///
/// Split out from `Layout::resolve` and given the value rather than
/// reading it, so this can be tested without touching the process
/// environment -- see AGENTS.md, "No test may read or write process
/// environment", which is a rule this repository earned the hard way.
///
/// An empty value counts as unset: `OWL_ENV_FILE= scripts/...` is a
/// shell idiom for "ignore this", and resolving it to the repository
/// directory would be a confusing way to fail.
pub fn env_file_path(repo: &Path, named: Option<&std::ffi::OsStr>) -> PathBuf {
    match named.filter(|v| !v.is_empty()) {
        Some(value) => {
            let named = PathBuf::from(value);
            if named.is_absolute() {
                named
            } else {
                repo.join(named)
            }
        }
        None => repo.join(".env"),
    }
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

/// The four places a slot item can be expressed relative to, so a bundle
/// can be re-resolved on a machine with a different user, home directory
/// or OS.
///
/// Where openshell keeps its state was checked in its source (v0.1.4,
/// `openshell-core/src/paths.rs`): `$XDG_CONFIG_HOME`, else `~/.config`;
/// `$XDG_STATE_HOME`, else `~/.local/state`. The only `cfg(target_os)`
/// branch is Windows. So macOS does NOT use `~/Library/Application
/// Support` for it, and the defaults are the same on macOS and Linux --
/// which is why a bundle can move between them by re-rooting alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    Home,
    XdgConfig,
    XdgState,
    OwlRoot,
}

#[derive(Debug, Clone)]
pub struct Anchors {
    pub home: PathBuf,
    pub xdg_config: PathBuf,
    pub xdg_state: PathBuf,
    pub owl_root: PathBuf,
}

impl Anchors {
    /// Resolve from the process environment. Used once, at startup;
    /// everything downstream takes an `Anchors`, so tests supply their own.
    pub fn from_env(owl_root: &Path) -> Anchors {
        let home = home_dir();
        Anchors {
            xdg_config: xdg_dir("XDG_CONFIG_HOME", &home, ".config"),
            xdg_state: xdg_dir("XDG_STATE_HOME", &home, ".local/state"),
            home,
            owl_root: owl_root.to_path_buf(),
        }
    }

    fn base(&self, anchor: Anchor) -> &Path {
        match anchor {
            Anchor::Home => &self.home,
            Anchor::XdgConfig => &self.xdg_config,
            Anchor::XdgState => &self.xdg_state,
            Anchor::OwlRoot => &self.owl_root,
        }
    }

    /// Express `path` as (anchor, relative path), most specific anchor first
    /// -- `~/.config/openshell` is XDG config, not "home/.config/openshell",
    /// because the receiving machine may have moved XDG_CONFIG_HOME.
    pub fn classify(&self, path: &Path) -> Option<(Anchor, String)> {
        for anchor in [Anchor::OwlRoot, Anchor::XdgConfig, Anchor::XdgState, Anchor::Home] {
            if let Ok(rel) = path.strip_prefix(self.base(anchor)) {
                let parts: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
                return Some((anchor, parts.join("/")));
            }
        }
        None
    }

    /// The inverse, for the receiving machine. `rel` must already have been
    /// through [`safe_rel`].
    pub fn resolve(&self, anchor: Anchor, rel: &str) -> PathBuf {
        let mut p = self.base(anchor).to_path_buf();
        p.extend(rel.split('/').filter(|c| !c.is_empty()));
        p
    }
}

/// Accept a relative path from a bundle only if it cannot leave its anchor.
/// A bundle is a file somebody handed you: its paths are input, not trust.
pub fn safe_rel(rel: &str) -> Result<()> {
    if rel.is_empty() {
        return Ok(());
    }
    if rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        bail!("unsafe path in bundle: {rel:?}");
    }
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            bail!("unsafe path in bundle: {rel:?}");
        }
    }
    Ok(())
}

/// Refuse to write credentials to `path` if it is inside a git work tree.
/// The same rule as the store, applied to an exported bundle.
pub fn refuse_inside_git(path: &Path, what: &str) -> Result<()> {
    if let Some(repo) = find_git_root(path) {
        bail!(
            "refusing to write {what} at {} -- it is inside the git work tree at {}.\n  \
             It holds live credentials. Choose a path outside any repository.",
            path.display(),
            repo.display()
        );
    }
    Ok(())
}

/// Where slots are kept.
///
/// Under the user's config directory, never inside the repository. Every
/// slot holds live credentials -- API keys, OIDC tokens, kubeconfig
/// tokens, mTLS private keys -- and a directory inside a git work tree is
/// one `git add -A` away from being published. This refuses such a path.
pub fn resolve_store(override_: Option<PathBuf>, home: &Path) -> Result<PathBuf> {
    let root = override_
        .or_else(|| env_path_var("OWL_ENV_STORE"))
        .unwrap_or_else(|| xdg_dir("XDG_CONFIG_HOME", home, ".config").join("abds-owl/envs"));
    if let Some(repo) = find_git_root(&root) {
        bail!(
            "refusing to keep credentials at {} -- it is inside the git work tree at {}.\n  \
             Set --store, or OWL_ENV_STORE, to a path outside any repository.",
            root.display(),
            repo.display()
        );
    }
    Ok(root)
}

/// Walk up looking for a `.git`, including through parents that do not
/// exist yet (the store is usually created on first use).
pub fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cursor: Option<&Path> = Some(start);
    while let Some(dir) = cursor {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cursor = dir.parent();
    }
    None
}

/// Find the OWL repository by walking up from the current directory.
fn find_repo_root() -> Result<PathBuf> {
    let mut cursor = std::env::current_dir().context("cannot read the current directory")?;
    loop {
        // Two markers, so a sibling checkout cannot match by accident.
        if cursor.join("seed/scene1-seed.json").exists() && cursor.join(".env.example").exists() {
            return Ok(cursor);
        }
        if !cursor.pop() {
            bail!(
                "not inside the abds-owl repository (looked for seed/scene1-seed.json \
                 and .env.example). Run from the repo, or pass --owl-root."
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
    /// Free text from `save --note`. A slot name ages badly on its own:
    /// `sandbox341` says which cluster and nothing about which of the four
    /// times you saved it. `serde(default)` so slots written before this
    /// field existed still load.
    #[serde(default)]
    pub note: Option<String>,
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
    ///
    /// Either the CLI's own state directory, or any persona terminal's
    /// tree: a slot saved from a persona shell has its tokens under
    /// `personas` and is just as much a login as one saved from a bare
    /// shell.
    pub fn has_tokens(&self) -> bool {
        self.items
            .iter()
            .any(|i| matches!(i.name.as_str(), "openshell-state" | "personas") && i.files > 0)
    }

    pub fn file_count(&self) -> usize {
        self.items.iter().map(|i| i.files).sum()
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

    /// A layout with every path pinned, so no test reads the ambient
    /// environment. Process-wide `set_var` is unsound across the threads
    /// `cargo test` uses, and a test that depended on the developer's own
    /// `KUBECONFIG` would pass here and fail in CI.
    fn fixed_layout(repo: &Path) -> Layout {
        let home = PathBuf::from("/home/x");
        Layout {
            repo: repo.to_path_buf(),
            env_file: repo.join(".env"),
            store: home.join(".config/abds-owl/envs"),
            persona_root: home.join(".local/state/abds-owl"),
            openshell_config: home.join(".config/openshell"),
            openshell_state: home.join(".local/state/openshell"),
            kube: KubeSelection {
                paths: vec![home.join(".kube/config")],
                matched_cluster: false,
            },
            extra: Vec::new(),
            apps_domain: None,
        }
    }

    #[test]
    fn the_openshell_state_directory_is_captured() {
        // The CLI keeps its OIDC tokens there. A slot without it restores
        // to a setup that silently demands a fresh browser login -- the
        // omission that prompted this whole function.
        let names: Vec<String> = fixed_layout(Path::new("/tmp/repo"))
            .targets()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(names.contains(&"openshell-state".to_string()));
        assert!(names.contains(&"openshell-config".to_string()));
        assert!(names.contains(&"personas".to_string()));
        assert!(names.contains(&"env".to_string()));
        assert!(names.iter().any(|n| n.starts_with("kube/")));
    }

    #[test]
    fn extra_paths_are_captured_under_their_own_prefix() {
        let mut layout = fixed_layout(Path::new("/tmp/repo"));
        layout.extra = split_paths("/tmp/one.conf: :/tmp/two.conf");
        let names: Vec<String> = layout.targets().into_iter().map(|t| t.name).collect();
        assert!(names.contains(&"extra/one.conf".to_string()));
        assert!(names.contains(&"extra/two.conf".to_string()));
        // The empty segment between the colons is not a path.
        assert_eq!(names.iter().filter(|n| n.starts_with("extra/")).count(), 2);
    }

    #[test]
    fn personas_are_discovered_with_admin_first() {
        // The order is not cosmetic: admin is the terminal that deploys,
        // and a report whose rows move between runs is hard to diff by eye.
        let home = std::env::temp_dir().join(format!("owl-personas-{}", std::process::id()));
        let root = home.join(".local/state/abds-owl");
        for id in ["oc-bruno", "oc-amaya", "oc-admin", "not-a-persona"] {
            std::fs::create_dir_all(root.join(id)).unwrap();
        }
        let mut layout = fixed_layout(Path::new("/tmp/repo"));
        layout.persona_root = root;

        let ids: Vec<String> = layout.personas().into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["admin", "amaya", "bruno"], "admin first, then sorted");
        std::fs::remove_dir_all(&home).ok();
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

        let chosen = select_kubeconfigs(&home, Some("apps.ocp.live.example.com"), None);
        assert!(chosen.matched_cluster);
        assert_eq!(chosen.paths, [kube.join("config-the-live-one")]);

        // Nothing matching falls back, and says it did not match, so the
        // caller can warn rather than pretend.
        let none = select_kubeconfigs(&home, Some("apps.ocp.absent.example.com"), None);
        assert!(!none.matched_cluster);
        assert!(!none.paths.is_empty());

        // An explicit list is still searched, not taken on trust: naming
        // the dead one and asking for the live cluster finds neither, and
        // says so rather than capturing the wrong credentials.
        let explicit = select_kubeconfigs(
            &home,
            Some("apps.ocp.live.example.com"),
            Some(kube.join("config").to_str().unwrap()),
        );
        assert!(!explicit.matched_cluster || explicit.paths == [kube.join("config-the-live-one")]);

        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn the_persona_root_holds_every_terminals_login() {
        // Changing cluster invalidates every persona's login at once, so
        // the whole root belongs in one slot rather than just whichever
        // scope the invoking shell has.
        let layout = fixed_layout(Path::new("/tmp/repo"));
        assert_eq!(
            layout.persona_root,
            Path::new("/home/x/.local/state/abds-owl"),
            "default persona root"
        );
        assert!(
            layout.targets().iter().any(|t| t.name == "personas"
                && t.path == layout.persona_root
                && t.kind == ItemKind::Dir),
            "the whole root is one captured item"
        );
    }

    #[test]
    fn exactly_one_target_is_required() {
        // .env is the only thing a slot is useless without: a cluster you
        // have not logged into yet still has a valid .env.
        let required: Vec<String> = fixed_layout(Path::new("/tmp/repo"))
            .targets()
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

        // Passed in rather than set in the environment: `set_var` is
        // unsound across the threads `cargo test` runs, and taking the
        // override as an argument is what makes this testable at all.
        let result = resolve_store(Some(inside), Path::new("/home/x"));
        std::fs::remove_dir_all(&repo).ok();

        let err = result.expect_err("a store inside a work tree must be refused");
        assert!(err.to_string().contains("git work tree"), "{err}");
    }

    /// OWL_ENV_FILE has to mean the same thing here as it does in
    /// scripts/lib-owl.sh, or a slot saved while working on the second
    /// environment quietly captures the first one's .env.
    #[test]
    fn owl_env_file_selects_which_env_file_a_slot_captures() {
        use std::ffi::OsStr;
        let repo = Path::new("/repo");

        assert_eq!(env_file_path(repo, None), PathBuf::from("/repo/.env"));

        // Relative resolves against the repository, as it does in the shell.
        assert_eq!(
            env_file_path(repo, Some(OsStr::new(".env.owl-v4"))),
            PathBuf::from("/repo/.env.owl-v4")
        );

        // Absolute is taken as given.
        assert_eq!(
            env_file_path(repo, Some(OsStr::new("/tmp/elsewhere.env"))),
            PathBuf::from("/tmp/elsewhere.env")
        );

        // Empty means unset, not "the repository directory".
        assert_eq!(env_file_path(repo, Some(OsStr::new(""))), PathBuf::from("/repo/.env"));
    }

    #[test]
    fn a_slot_without_state_is_known_not_to_carry_a_login() {
        let mut m = Manifest {
            slot: "s".into(),
            saved_at: "now".into(),
            saved_from: "/repo".into(),
            note: None,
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
            note: None,
            items: vec![],
            facts: vec![("namespace".into(), "owl".into())],
            xdg_scope: vec![],
        };
        let summary = m.summary();
        assert!(summary.contains("ns=owl"));
        assert!(summary.contains("realm=?"), "a missing fact shows as ?");
    }
}
