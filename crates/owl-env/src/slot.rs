//! What a slot is, where slots live, and what goes in one.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// One piece of switchable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// A single file.
    File,
    /// A directory, copied recursively.
    Dir,
}

/// Something the tool captures and restores.
pub struct Item {
    /// Name inside the slot.
    pub name: &'static str,
    pub kind: ItemKind,
    /// Human description, shown by `show`.
    pub what: &'static str,
    /// Whether a slot is useless without it.
    pub required: bool,
}

/// The three things that together point OWL at one cluster.
///
/// `parrot` is deliberately absent: it keeps no state of its own, reading
/// `OPENSHELL_GATEWAY` and `OPENSHELL_GATEWAY_ENDPOINT` from the
/// environment, which means it follows `.env` and the OpenShell config
/// below without anything extra to stash.
pub const ITEMS: &[Item] = &[
    Item {
        name: "env",
        kind: ItemKind::File,
        what: "the repository's .env: cluster domain, Keycloak, realm, namespace, model keys",
        required: true,
    },
    Item {
        name: "openshell",
        kind: ItemKind::Dir,
        what: "~/.config/openshell: registered gateways and their mTLS client certificates",
        required: false,
    },
    Item {
        name: "kubeconfig",
        kind: ItemKind::File,
        what: "the kubeconfig: cluster, context and credentials",
        required: false,
    },
];

/// Where each item lives when it is in use.
pub struct Locations {
    pub env: PathBuf,
    pub openshell: PathBuf,
    pub kubeconfig: PathBuf,
}

impl Locations {
    /// Resolve the live paths, honouring the usual overrides.
    pub fn resolve(repo_root: &Path) -> Self {
        let home = home_dir();
        Self {
            env: repo_root.join(".env"),
            openshell: env_path("OPENSHELL_CONFIG_DIR")
                .unwrap_or_else(|| home.join(".config/openshell")),
            // KUBECONFIG may list several files separated by ':'. Only the
            // first is written to by `oc login`, so that is the one to
            // stash; a multi-file setup is out of scope and says so.
            kubeconfig: env_path("KUBECONFIG")
                .map(|p| {
                    let raw = p.to_string_lossy().to_string();
                    PathBuf::from(raw.split(':').next().unwrap_or(&raw).to_string())
                })
                .unwrap_or_else(|| home.join(".kube/config")),
        }
    }

    pub fn for_item(&self, name: &str) -> Option<&Path> {
        match name {
            "env" => Some(&self.env),
            "openshell" => Some(&self.openshell),
            "kubeconfig" => Some(&self.kubeconfig),
            _ => None,
        }
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Where slots are kept.
///
/// Under the user's config directory, never inside the repository. Every
/// slot holds live credentials — API keys, kubeconfig tokens, mTLS private
/// keys — and a directory inside a git work tree is one `git add -A` away
/// from being published. `store_root` refuses such a path outright.
pub fn store_root() -> Result<PathBuf> {
    let root = env_path("OWL_ENV_STORE")
        .unwrap_or_else(|| home_dir().join(".config/abds-owl/envs"));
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
/// exist yet (the store directory is usually created on first use).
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
    if let Some(root) = env_path("OWL_ROOT") {
        return Ok(root);
    }
    let mut cursor = std::env::current_dir().context("cannot read the current directory")?;
    loop {
        // Two markers, so a sibling checkout of something else cannot match.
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
    // `.` and `..` would escape the store; a leading dot would hide the slot.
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
    /// Item name -> the path it was captured from.
    pub items: Vec<CapturedItem>,
    /// Non-secret facts, for `list` and `show`.
    #[serde(default)]
    pub facts: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedItem {
    pub name: String,
    pub source: String,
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
    fn every_item_has_a_resolvable_location() {
        let locations = Locations::resolve(Path::new("/tmp/repo"));
        for item in ITEMS {
            assert!(
                locations.for_item(item.name).is_some(),
                "{} has no location",
                item.name
            );
        }
        assert_eq!(locations.env, Path::new("/tmp/repo/.env"));
    }

    #[test]
    fn exactly_one_item_is_required() {
        // .env is the only thing a slot is useless without; a cluster you
        // have not logged into yet still has a valid .env.
        let required: Vec<_> = ITEMS.iter().filter(|i| i.required).map(|i| i.name).collect();
        assert_eq!(required, ["env"]);
    }

    #[test]
    fn a_store_inside_a_git_work_tree_is_refused() {
        // The whole point: these files are credentials, and a path inside a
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
    fn the_manifest_summary_survives_missing_facts() {
        let m = Manifest {
            slot: "s".into(),
            saved_at: "now".into(),
            saved_from: "/repo".into(),
            items: vec![],
            facts: vec![("namespace".into(), "owl".into())],
        };
        let summary = m.summary();
        assert!(summary.contains("ns=owl"));
        assert!(summary.contains("realm=?"), "a missing fact shows as ?");
    }
}
