//! A slot as one portable file: `owl-env export` and `owl-env import`.
//!
//! A saved slot records the ABSOLUTE path each item came from, and `use`
//! restores to exactly that. That is right on one machine and wrong on
//! two: `/Users/alice/...` does not exist on a Fedora laptop. So a bundle
//! stores each item as (anchor, relative path) -- home, XDG config, XDG
//! state or the repository -- and import resolves it again for the
//! receiving machine.
//!
//! The four well-known items (`env`, `personas`, `openshell-config`,
//! `openshell-state`) are placed where the RECEIVER's own layout puts
//! them, so an `OWL_ENV_*` override on that side is honoured. In the
//! default case that is the same place the anchor would give. `kube/*`
//! and `extra/*` have no such home and use the anchor.
//!
//! WHAT IS IN IT
//!
//! Everything, logins included: .env with its keys, the gateway
//! registration and mTLS private key, every persona's OIDC tokens, the
//! kubeconfig. That is a decision for this demo (DECISIONS.md), not an
//! oversight, and there is deliberately no redaction mode and no crypto.
//! The *manifest* part is still held to the allow-list rule: identifying
//! facts only, never a secret, and never a path from the source machine.
//!
//! The file is JSON with base64 payloads. No archive format, so no
//! dependency: this tool handles credentials and stays small on purpose.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::slot::{Anchor, Anchors, CapturedItem, ItemKind, Manifest, Target, safe_rel};

pub const FORMAT: &str = "owl-env-bundle";
pub const VERSION: u32 = 1;

/// Items every layout knows by name.
const WELL_KNOWN: [&str; 4] = ["env", "personas", "openshell-config", "openshell-state"];

#[derive(Debug, Serialize, Deserialize)]
pub struct Bundle {
    pub format: String,
    pub version: u32,
    /// Informational: the OS the bundle was exported from.
    pub from_os: String,
    pub manifest: BundleManifest,
    pub files: Vec<BundleFile>,
}

/// Identifying facts and item locations. Nothing secret, nothing absolute.
#[derive(Debug, Serialize, Deserialize)]
pub struct BundleManifest {
    pub slot: String,
    pub saved_at: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub facts: Vec<(String, String)>,
    pub items: Vec<BundleItem>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BundleItem {
    pub name: String,
    /// Absent when the item lived outside every anchor. Only the
    /// well-known items may then be imported, by name.
    #[serde(default)]
    pub anchor: Option<Anchor>,
    #[serde(default)]
    pub rel: Option<String>,
    pub kind: ItemKind,
    pub files: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BundleFile {
    pub item: String,
    /// Path inside the item; empty for an item that is a single file.
    pub path: String,
    /// Base64 of the contents.
    pub data: String,
}

pub fn from_os() -> &'static str {
    std::env::consts::OS
}

/// Pack a saved slot, re-expressing every item relative to `anchors`.
pub fn pack(slot_dir: &Path, manifest: &Manifest, anchors: &Anchors) -> Result<Bundle> {
    let mut items = Vec::new();
    let mut files = Vec::new();
    for item in &manifest.items {
        let stored = slot_dir.join(&item.name);
        if !stored.exists() {
            bail!("slot item {} is missing from {}", item.name, slot_dir.display());
        }
        let located = anchors.classify(Path::new(&item.source));
        if located.is_none() && !WELL_KNOWN.contains(&item.name.as_str()) {
            bail!(
                "{} came from {}, which is outside home, XDG config, XDG state and the \
                 repository, so there is no way to place it on another machine",
                item.name,
                item.source
            );
        }
        match item.kind {
            ItemKind::File => files.push(BundleFile {
                item: item.name.clone(),
                path: String::new(),
                data: STANDARD.encode(
                    std::fs::read(&stored)
                        .with_context(|| format!("cannot read {}", stored.display()))?,
                ),
            }),
            ItemKind::Dir => collect_dir(&stored, "", &item.name, &mut files)?,
        }
        items.push(BundleItem {
            name: item.name.clone(),
            anchor: located.as_ref().map(|(a, _)| *a),
            rel: located.map(|(_, r)| r),
            kind: item.kind,
            files: item.files,
        });
    }
    Ok(Bundle {
        format: FORMAT.into(),
        version: VERSION,
        from_os: from_os().into(),
        manifest: BundleManifest {
            slot: manifest.slot.clone(),
            saved_at: manifest.saved_at.clone(),
            note: manifest.note.clone(),
            facts: manifest.facts.clone(),
            items,
        },
        files,
    })
}

fn collect_dir(dir: &Path, rel: &str, item: &str, out: &mut Vec<BundleFile>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let here = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            collect_dir(&entry.path(), &here, item, out)?;
        } else if meta.is_file() {
            out.push(BundleFile {
                item: item.to_string(),
                path: here,
                data: STANDARD.encode(std::fs::read(entry.path())?),
            });
        }
    }
    Ok(())
}

pub fn read(path: &Path) -> Result<Bundle> {
    let text =
        std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let bundle: Bundle = serde_json::from_slice(&text)
        .with_context(|| format!("{} is not an owl-env bundle", path.display()))?;
    if bundle.format != FORMAT {
        bail!("{} is not an owl-env bundle (format {:?})", path.display(), bundle.format);
    }
    if bundle.version != VERSION {
        bail!(
            "bundle version {} is not understood by this owl-env (expects {VERSION}); \
             use the same release as whoever exported it",
            bundle.version
        );
    }
    Ok(bundle)
}

/// The bytes of the bundle's `.env`, for the unsaved-.env check.
pub fn env_bytes(bundle: &Bundle) -> Option<Vec<u8>> {
    bundle
        .files
        .iter()
        .find(|f| f.item == "env" && f.path.is_empty())
        .and_then(|f| STANDARD.decode(&f.data).ok())
}

/// Validate an item name from a bundle. It becomes a path inside the slot.
fn check_item_name(name: &str) -> Result<()> {
    if WELL_KNOWN.contains(&name) {
        return Ok(());
    }
    match name.split_once('/') {
        Some(("kube" | "extra", leaf)) if !leaf.is_empty() && !leaf.contains('/') => {
            safe_rel(leaf)
        }
        _ => bail!("unknown item {name:?} in bundle"),
    }
}

/// Where an item goes on THIS machine.
fn destination(item: &BundleItem, anchors: &Anchors, targets: &[Target]) -> Result<PathBuf> {
    if WELL_KNOWN.contains(&item.name.as_str()) {
        return targets
            .iter()
            .find(|t| t.name == item.name)
            .map(|t| t.path.clone())
            .with_context(|| format!("this layout has no place for {}", item.name));
    }
    match (item.anchor, item.rel.as_deref()) {
        (Some(anchor), Some(rel)) => {
            safe_rel(rel)?;
            Ok(anchors.resolve(anchor, rel))
        }
        _ => bail!("{} has no location in the bundle", item.name),
    }
}

/// Unpack into `staging` as an ordinary slot, and return its manifest with
/// every `source` resolved for this machine -- after which `use` can
/// restore it like any slot saved here.
///
/// A kubeconfig is the one item that can belong to somebody else: a
/// colleague's `~/.kube/config` holds their other clusters. If the target
/// exists and differs, the imported one goes beside it as
/// `<name>-<slot>` and is reported, never written over.
pub fn unpack(
    bundle: &Bundle,
    staging: &Path,
    slot: &str,
    anchors: &Anchors,
    targets: &[Target],
) -> Result<Manifest> {
    let mut items = Vec::new();
    for item in &bundle.manifest.items {
        check_item_name(&item.name)?;
        let mut dest = destination(item, anchors, targets)?;
        let stored = staging.join(&item.name);

        let mut count = 0;
        for file in bundle.files.iter().filter(|f| f.item == item.name) {
            safe_rel(&file.path)?;
            let bytes = STANDARD
                .decode(&file.data)
                .with_context(|| format!("{}: bad payload", item.name))?;
            let target = match (item.kind, file.path.is_empty()) {
                (ItemKind::File, true) => stored.clone(),
                (ItemKind::Dir, false) => stored.join(&file.path),
                _ => bail!("{}: payload does not match its kind", item.name),
            };
            fsutil::write_file_private(&target, bytes)?;
            count += 1;
        }
        if item.kind == ItemKind::Dir && count == 0 {
            fsutil::create_dir_private(&stored)?;
        }

        if item.name.starts_with("kube/")
            && item.kind == ItemKind::File
            && let Ok(existing) = std::fs::read(&dest)
            && existing != std::fs::read(&stored)?
        {
            let leaf = dest.file_name().unwrap_or_default().to_string_lossy().to_string();
            dest.set_file_name(format!("{leaf}-{slot}"));
        }

        items.push(CapturedItem {
            name: item.name.clone(),
            source: dest.display().to_string(),
            kind: item.kind,
            files: count,
        });
    }
    Ok(Manifest {
        slot: slot.to_string(),
        saved_at: bundle.manifest.saved_at.clone(),
        saved_from: anchors.owl_root.display().to_string(),
        note: bundle.manifest.note.clone(),
        items,
        facts: bundle.manifest.facts.clone(),
        xdg_scope: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slot::{KubeSelection, Layout};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Sentinels that must reach the payload and must never reach the
    /// manifest.
    const API_KEY: &str = "sk-ant-SENTINEL-api-key";
    const ADMIN_PW: &str = "SENTINEL-keycloak-password";
    const ACCESS: &str = "SENTINEL-access-token";
    const REFRESH: &str = "SENTINEL-refresh-token";
    const TLS_KEY: &str = "-----BEGIN PRIVATE KEY-----SENTINEL";
    const KUBE_TOKEN: &str = "SENTINEL-kube-token";

    /// One fake machine: a home directory under a scratch root, with its
    /// own idea of where the XDG trees and the repository are.
    struct Machine {
        root: PathBuf,
        anchors: Anchors,
    }

    impl Machine {
        /// `home_rel` is how this OS lays homes out: `Users/alice` on
        /// macOS, `home/bob` on Fedora. Passed in, never detected, so the
        /// test is the same on both CI runners.
        fn new(home_rel: &str, xdg_config_rel: Option<&str>) -> Machine {
            let root = std::env::temp_dir().join(format!(
                "owl-bundle-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&root);
            let home = root.join(home_rel);
            let anchors = Anchors {
                xdg_config: xdg_config_rel
                    .map(|r| home.join(r))
                    .unwrap_or_else(|| home.join(".config")),
                xdg_state: home.join(".local/state"),
                owl_root: home.join("src/abds-owl"),
                home,
            };
            std::fs::create_dir_all(&anchors.owl_root).unwrap();
            Machine { root, anchors }
        }

        fn layout(&self) -> Layout {
            let a = &self.anchors;
            Layout {
                repo: a.owl_root.clone(),
                env_file: a.owl_root.join(".env"),
                store: a.xdg_config.join("abds-owl/envs"),
                persona_root: a.xdg_state.join("abds-owl"),
                openshell_config: a.xdg_config.join("openshell"),
                openshell_state: a.xdg_state.join("openshell"),
                kube: KubeSelection {
                    paths: vec![a.home.join(".kube/config-owl")],
                    matched_cluster: true,
                },
                extra: vec![],
                apps_domain: None,
            }
        }

        /// A working setup: env, three persona logins, openshell config
        /// with an mTLS key, openshell state, a kubeconfig.
        fn populate(&self) {
            let a = &self.anchors;
            let w = |p: PathBuf, c: &str| {
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, c).unwrap();
            };
            w(
                a.owl_root.join(".env"),
                &format!(
                    "CLUSTER_APPS_DOMAIN=apps.ocp.example.com\nOPENSHELL_NAMESPACE=owl\n\
                     ANTHROPIC_API_KEY={API_KEY}\nKEYCLOAK_ADMIN_PASSWORD={ADMIN_PW}\n"
                ),
            );
            for who in ["admin", "amaya", "bruno"] {
                w(
                    a.xdg_state.join(format!("abds-owl/oc-{who}/state/openshell/gateways/owl/oidc_token.json")),
                    &format!(r#"{{"access_token":"{ACCESS}-{who}","refresh_token":"{REFRESH}-{who}"}}"#),
                );
                w(
                    a.xdg_state.join(format!("abds-owl/oc-{who}/config/openshell/gateways/owl/mtls/tls.key")),
                    &format!("{TLS_KEY}-{who}"),
                );
            }
            w(a.xdg_config.join("openshell/active_gateway"), "owl");
            w(a.xdg_config.join("openshell/gateways/owl/mtls/tls.key"), TLS_KEY);
            w(a.xdg_state.join("openshell/gateways/owl/oidc_token.json"), &format!("{{\"access_token\":\"{ACCESS}\"}}"));
            w(
                a.home.join(".kube/config-owl"),
                &format!("clusters:\n- cluster:\n    server: https://api.ocp.example.com:6443\nusers:\n- user:\n    token: {KUBE_TOKEN}\n"),
            );
        }

        /// What `owl-env save` does, without its reads of process
        /// environment: copy each present target into a slot directory.
        fn save(&self, name: &str) -> (PathBuf, Manifest) {
            let dir = self.layout().store.join(name);
            let mut items = Vec::new();
            for t in self.layout().targets() {
                if !t.path.exists() {
                    continue;
                }
                let files = match t.kind {
                    ItemKind::File => {
                        fsutil::copy_file_private(&t.path, &dir.join(&t.name)).unwrap();
                        1
                    }
                    ItemKind::Dir => fsutil::copy_dir_private(&t.path, &dir.join(&t.name)).unwrap(),
                };
                items.push(CapturedItem {
                    name: t.name,
                    source: t.path.display().to_string(),
                    kind: t.kind,
                    files,
                });
            }
            let manifest = Manifest {
                slot: name.into(),
                saved_at: "2026-12-05T10:00:00Z".into(),
                saved_from: self.anchors.owl_root.display().to_string(),
                note: Some("demo".into()),
                facts: crate::facts::from_env_file(
                    &std::fs::read_to_string(self.anchors.owl_root.join(".env")).unwrap(),
                ),
                items,
                xdg_scope: vec![("XDG_CONFIG_HOME".into(), self.anchors.xdg_config.display().to_string())],
            };
            (dir, manifest)
        }

        /// import: unpack, then restore every item, as `cmd_import` does.
        fn import(&self, bundle: &Bundle, name: &str) -> Result<Manifest> {
            let staging = self.layout().store.join(format!(".{name}.importing"));
            let m = unpack(bundle, &staging, name, &self.anchors, &self.layout().targets())?;
            for item in &m.items {
                fsutil::restore_item(item.kind, &staging.join(&item.name), Path::new(&item.source))?;
            }
            Ok(m)
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn roundtrip(from: &Machine, to: &Machine) {
        from.populate();
        let (dir, manifest) = from.save("demo");
        let bundle = pack(&dir, &manifest, &from.anchors).unwrap();
        // Through the wire format, as a file would travel.
        let wire = serde_json::to_vec(&bundle).unwrap();
        let bundle: Bundle = serde_json::from_slice(&wire).unwrap();

        let imported = to.import(&bundle, "demo").unwrap();

        let a = &to.anchors;
        let read = |p: PathBuf| std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        assert!(read(a.owl_root.join(".env")).contains(API_KEY));
        assert_eq!(
            read(a.xdg_state.join("abds-owl/oc-amaya/state/openshell/gateways/owl/oidc_token.json")),
            format!(r#"{{"access_token":"{ACCESS}-amaya","refresh_token":"{REFRESH}-amaya"}}"#)
        );
        assert!(read(a.xdg_config.join("openshell/gateways/owl/mtls/tls.key")).starts_with(TLS_KEY));
        assert!(read(a.xdg_config.join("openshell/active_gateway")) == "owl");
        assert!(read(a.home.join(".kube/config-owl")).contains(KUBE_TOKEN));

        // Nothing points back at the machine it came from.
        for item in &imported.items {
            assert!(
                Path::new(&item.source).starts_with(&to.root),
                "{} restored to {}, outside the receiving machine",
                item.name,
                item.source
            );
        }
        // Owner-only, whatever the source modes were.
        let key = a.xdg_config.join("openshell/gateways/owl/mtls/tls.key");
        assert_eq!(mode(&key), 0o600);
        assert_eq!(mode(key.parent().unwrap()), 0o700);
        assert_eq!(mode(&a.owl_root.join(".env")), 0o600);
    }

    #[test]
    fn macos_to_fedora() {
        roundtrip(&Machine::new("Users/alice", None), &Machine::new("home/bob", None));
    }

    #[test]
    fn macos_to_a_different_macos_user() {
        roundtrip(&Machine::new("Users/alice", None), &Machine::new("Users/carol", None));
    }

    #[test]
    fn fedora_to_macos() {
        roundtrip(&Machine::new("home/bob", None), &Machine::new("Users/alice", None));
    }

    #[test]
    fn a_moved_xdg_config_home_is_followed_on_the_receiving_side() {
        // The sender keeps its config in a custom XDG_CONFIG_HOME; the
        // receiver uses the default. The bundle must land in the
        // receiver's own scheme, not reproduce the sender's.
        roundtrip(&Machine::new("home/bob", Some("cfg")), &Machine::new("Users/alice", None));
    }

    #[test]
    fn the_manifest_carries_no_secret_and_no_path_from_the_source_machine() {
        let m = Machine::new("Users/alice", None);
        m.populate();
        let (dir, manifest) = m.save("demo");
        let bundle = pack(&dir, &manifest, &m.anchors).unwrap();

        let shown = serde_json::to_string(&bundle.manifest).unwrap();
        for secret in [API_KEY, ADMIN_PW, ACCESS, REFRESH, TLS_KEY, KUBE_TOKEN] {
            assert!(!shown.contains(secret), "manifest leaks {secret}");
        }
        let home = m.anchors.home.display().to_string();
        assert!(!shown.contains(&home), "manifest names the source home: {shown}");
        assert!(!shown.contains("Users/alice"));
        // The allow-list still does its job: identifying facts survive.
        assert!(shown.contains("apps.ocp.example.com"));
    }

    #[test]
    fn the_bundle_carries_the_logins() {
        // By decision (DECISIONS.md): a demo bundle is the whole slot.
        // If someone adds redaction, this fails and they have to say so.
        let m = Machine::new("Users/alice", None);
        m.populate();
        let (dir, manifest) = m.save("demo");
        let bundle = pack(&dir, &manifest, &m.anchors).unwrap();

        let payload: Vec<String> = bundle
            .files
            .iter()
            .map(|f| String::from_utf8(STANDARD.decode(&f.data).unwrap()).unwrap())
            .collect();
        for (what, needle) in [
            ("model key in .env", API_KEY),
            ("admin password in .env", ADMIN_PW),
            ("OIDC access token", ACCESS),
            ("OIDC refresh token", REFRESH),
            ("mTLS private key", TLS_KEY),
            ("kubeconfig token", KUBE_TOKEN),
        ] {
            assert!(payload.iter().any(|p| p.contains(needle)), "bundle lacks the {what}");
        }
        for who in ["admin", "amaya", "bruno"] {
            let wanted = format!("oc-{who}/state/openshell/gateways/owl/oidc_token.json");
            assert!(bundle.files.iter().any(|f| f.path == wanted), "no login for {who}");
        }
    }

    #[test]
    fn a_colleagues_own_kubeconfig_is_never_overwritten() {
        let from = Machine::new("Users/alice", None);
        from.populate();
        let (dir, manifest) = from.save("demo");
        let bundle = pack(&dir, &manifest, &from.anchors).unwrap();

        let to = Machine::new("home/bob", None);
        let theirs = to.anchors.home.join(".kube/config-owl");
        std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        std::fs::write(&theirs, "their other cluster").unwrap();

        let imported = to.import(&bundle, "demo").unwrap();
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "their other cluster");
        let kube = imported.items.iter().find(|i| i.name.starts_with("kube/")).unwrap();
        assert!(kube.source.ends_with("config-owl-demo"), "{}", kube.source);
        assert!(std::fs::read_to_string(&kube.source).unwrap().contains(KUBE_TOKEN));
    }

    #[test]
    fn a_hostile_bundle_cannot_write_outside_its_anchors() {
        let m = Machine::new("home/bob", None);
        let evil = |name: &str, rel: &str, path: &str| Bundle {
            format: FORMAT.into(),
            version: VERSION,
            from_os: "linux".into(),
            manifest: BundleManifest {
                slot: "x".into(),
                saved_at: "t".into(),
                note: None,
                facts: vec![],
                items: vec![BundleItem {
                    name: name.into(),
                    anchor: Some(Anchor::Home),
                    rel: Some(rel.into()),
                    kind: ItemKind::File,
                    files: 1,
                }],
            },
            files: vec![BundleFile { item: name.into(), path: path.into(), data: STANDARD.encode("x") }],
        };
        for (name, rel, path) in [
            ("kube/config", "../../etc/passwd", ""),
            ("kube/config", "/etc/passwd", ""),
            ("kube/../../x", ".kube/c", ""),
            ("kube/a/b", ".kube/c", ""),
            ("../x", ".kube/c", ""),
            ("extra/x", ".kube/c", "../y"),
        ] {
            let staging = m.root.join("staging");
            let result = unpack(&evil(name, rel, path), &staging, "x", &m.anchors, &m.layout().targets());
            assert!(result.is_err(), "{name} {rel} {path} should be refused");
        }
    }

    #[test]
    fn a_file_that_is_not_a_bundle_is_refused() {
        let m = Machine::new("home/bob", None);
        std::fs::create_dir_all(&m.root).unwrap();
        let f = m.root.join("x.json");
        std::fs::write(&f, r#"{"format":"something-else","version":1}"#).unwrap();
        assert!(read(&f).is_err());
        std::fs::write(&f, "not json").unwrap();
        assert!(read(&f).is_err());
    }

    #[test]
    fn anchors_classify_most_specific_first() {
        let m = Machine::new("Users/alice", None);
        let a = &m.anchors;
        assert_eq!(
            a.classify(&a.xdg_config.join("openshell")),
            Some((Anchor::XdgConfig, "openshell".into()))
        );
        assert_eq!(
            a.classify(&a.home.join(".kube/config")),
            Some((Anchor::Home, ".kube/config".into()))
        );
        assert_eq!(a.classify(&a.owl_root.join(".env")), Some((Anchor::OwlRoot, ".env".into())));
        assert_eq!(a.classify(Path::new("/etc/hosts")), None);
    }
}
