//! `owl-env` — stash and switch the things that point OWL at one cluster.
//!
//! Moving between clusters means changing three things at once: the
//! repository's `.env`, the OpenShell CLI's registered gateway and its mTLS
//! client certificates, and the kubeconfig. Changing two of the three
//! leaves a setup that looks fine and fails somewhere unhelpful — a token
//! minted against the wrong realm, or a gateway whose certificate was
//! issued by a cluster that no longer exists.
//!
//! This captures all three as a named slot and puts them back together.
//!
//! ```text
//! owl-env save sandbox341      capture what is in use now
//! owl-env list                 what is stashed, and what is active
//! owl-env use sandbox341       put a slot back into place
//! owl-env show sandbox341      what a slot holds
//! owl-env rm sandbox341
//! ```
//!
//! # These are credentials
//!
//! Every slot holds live secrets: model API keys, a Keycloak admin
//! password, kubeconfig tokens, mTLS private keys. So:
//!
//! - slots live under `~/.config/abds-owl/envs`, **never** in the
//!   repository, and the tool refuses a store path inside any git work
//!   tree — a directory there is one `git add -A` from being published;
//! - every directory is `0700` and every file `0600`, set explicitly
//!   rather than inherited, because a kubeconfig is often world-readable;
//! - the manifest records only non-secret identifying facts, and a test
//!   asserts no key or password can reach it;
//! - nothing is ever printed except those same facts.
//!
//! `parrot` needs no slot of its own: it keeps no state, reading
//! `OPENSHELL_GATEWAY` and `OPENSHELL_GATEWAY_ENDPOINT` from the
//! environment, so it follows `.env` and the OpenShell config already here.

mod facts;
mod fsutil;
mod slot;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use slot::{CapturedItem, ITEMS, ItemKind, Locations, Manifest};

const USAGE: &str = "\
owl-env — stash and switch the config and credentials that point OWL at one cluster

USAGE:
    owl-env save <slot> [--force]   capture the .env, OpenShell config and kubeconfig in use now
    owl-env use <slot> [--force]    put a slot back into place
    owl-env list                    slots, newest first, with the active one marked
    owl-env show <slot>             what a slot holds
    owl-env rm <slot>               delete a slot
    owl-env where                   the paths this would capture, and the store

OPTIONS:
    --force     save: overwrite an existing slot
                use:  restore even when the current state is not stashed

ENVIRONMENT:
    OWL_ROOT              the repository; otherwise found from the working directory
    OWL_ENV_STORE         where slots live; default ~/.config/abds-owl/envs
    KUBECONFIG            the kubeconfig to capture; default ~/.kube/config
    OPENSHELL_CONFIG_DIR  default ~/.config/openshell

Slots hold live credentials. They are kept outside the repository, owner-only,
and the tool refuses a store path inside a git work tree.";

fn main() {
    if let Err(e) = run() {
        eprintln!("owl-env: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flags: Vec<&str> = args.iter().map(String::as_str).filter(|a| a.starts_with("--")).collect();
    let positional: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("--"))
        .collect();
    let force = flags.contains(&"--force");

    for flag in &flags {
        if !matches!(*flag, "--force" | "--help") {
            bail!("unknown option {flag}\n\n{USAGE}");
        }
    }

    match positional.first().copied() {
        Some("save") => cmd_save(need_slot(&positional)?, force),
        Some("use") => cmd_use(need_slot(&positional)?, force),
        Some("show") => cmd_show(need_slot(&positional)?),
        Some("rm") => cmd_rm(need_slot(&positional)?),
        Some("list") => cmd_list(),
        Some("where") => cmd_where(),
        Some("--help") | Some("help") | None => {
            println!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

fn need_slot<'a>(positional: &[&'a str]) -> Result<&'a str> {
    let name = positional
        .get(1)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("that command needs a slot name\n\n{USAGE}"))?;
    slot::validate_name(name)?;
    Ok(name)
}

fn slot_dir(name: &str) -> Result<PathBuf> {
    Ok(slot::store_root()?.join(name))
}

fn active_marker() -> Result<PathBuf> {
    Ok(slot::store_root()?.join(".active"))
}

fn active_slot() -> Option<String> {
    let path = active_marker().ok()?;
    let name = std::fs::read_to_string(path).ok()?.trim().to_string();
    (!name.is_empty()).then_some(name)
}

fn set_active(name: &str) -> Result<()> {
    let marker = active_marker()?;
    fsutil::write_file_private(&marker, &format!("{name}\n"))
        .with_context(|| format!("cannot record the active slot in {}", marker.display()))
}

// ------------------------------------------------------------------ save

fn cmd_save(name: &str, force: bool) -> Result<()> {
    let repo = slot::repo_root()?;
    let locations = Locations::resolve(&repo);
    let destination = slot_dir(name)?;

    if destination.exists() && !force {
        bail!(
            "slot {name} already exists at {}. Pass --force to overwrite it.",
            destination.display()
        );
    }

    // Check everything required is present before touching the store, so a
    // half-written slot is not left behind.
    for item in ITEMS {
        let source = locations.for_item(item.name).expect("every item has a location");
        if item.required && !source.exists() {
            bail!("{} is missing ({})", item.name, source.display());
        }
    }

    // Write beside the target and swap, so an interrupted save cannot
    // destroy a good slot.
    let staging = destination.with_file_name(format!(".{name}.saving"));
    fsutil::remove(&staging)?;
    fsutil::create_dir_private(&staging)?;

    let mut captured = Vec::new();
    for item in ITEMS {
        let source = locations.for_item(item.name).expect("every item has a location");
        if !source.exists() {
            println!("  - {:<11} skipped, not present", item.name);
            continue;
        }
        let target = staging.join(item.name);
        let files = match item.kind {
            ItemKind::File => {
                fsutil::copy_file_private(source, &target)?;
                1
            }
            ItemKind::Dir => fsutil::copy_dir_private(source, &target)?,
        };
        println!(
            "  + {:<11} {} file{}  from {}",
            item.name,
            files,
            if files == 1 { "" } else { "s" },
            display_home(source)
        );
        captured.push(CapturedItem {
            name: item.name.to_string(),
            source: source.display().to_string(),
            files,
        });
    }

    let mut collected = std::fs::read_to_string(&locations.env)
        .map(|c| facts::from_env_file(&c))
        .unwrap_or_default();
    if let Some(cluster) = facts::cluster_label(&collected) {
        collected.insert(0, ("cluster".to_string(), cluster));
    }
    if let Ok(kubeconfig) = std::fs::read_to_string(&locations.kubeconfig)
        && let Some(context) = facts::kube_context(&kubeconfig)
    {
        collected.push(("kube_context".to_string(), context));
    }

    let manifest = Manifest {
        slot: name.to_string(),
        saved_at: chrono::Utc::now().to_rfc3339(),
        saved_from: repo.display().to_string(),
        items: captured,
        facts: collected,
    };
    write_manifest(&staging, &manifest)?;

    fsutil::remove(&destination)?;
    std::fs::rename(&staging, &destination).with_context(|| {
        format!(
            "cannot move {} into place at {}",
            staging.display(),
            destination.display()
        )
    })?;

    set_active(name)?;
    println!("\nsaved slot {name}  [{}]", manifest.summary());
    println!("  {}", display_home(&destination));
    warn_on_cluster_mismatch(&manifest, &locations);
    Ok(())
}

// ------------------------------------------------------------------- use

fn cmd_use(name: &str, force: bool) -> Result<()> {
    let repo = slot::repo_root()?;
    let locations = Locations::resolve(&repo);
    let source_dir = slot_dir(name)?;
    let manifest = read_manifest(&source_dir)
        .with_context(|| format!("slot {name} is not readable; `owl-env list` shows what is"))?;

    // Refuse to discard an unstashed `.env`: it is the one item that only
    // exists here, and losing a set of model keys to a slot switch would
    // be a bad afternoon.
    if !force && locations.env.exists() {
        let current_is_saved = active_slot()
            .and_then(|active| read_manifest(&slot_dir(&active).ok()?).ok())
            .is_some_and(|active| {
                slot_file_matches(&slot_dir(&active.slot).unwrap_or_default(), &locations.env)
            });
        if !current_is_saved {
            bail!(
                "the .env in use does not match any saved slot, and `use` would overwrite it.\n  \
                 Save it first:  owl-env save <name>\n  \
                 Or discard it:  owl-env use {name} --force"
            );
        }
    }

    println!("restoring slot {name}  [{}]", manifest.summary());
    for item in ITEMS {
        let stored = source_dir.join(item.name);
        let target = locations.for_item(item.name).expect("every item has a location");
        if !stored.exists() {
            println!("  - {:<11} not in this slot, leaving as is", item.name);
            continue;
        }
        fsutil::remove(target)?;
        match item.kind {
            ItemKind::File => fsutil::copy_file_private(&stored, target)?,
            ItemKind::Dir => {
                fsutil::copy_dir_private(&stored, target)?;
            }
        }
        println!("  -> {:<10} {}", item.name, display_home(target));
    }

    set_active(name)?;
    println!("\nactive slot is now {name}");
    if let Some(context) = manifest.fact("kube_context") {
        println!("  kube context: {context}");
    }
    warn_on_cluster_mismatch(&manifest, &locations);
    println!("  verify with:  scripts/00-prereqs-check.sh");
    Ok(())
}

/// Does the stored `env` match what is in place? Used to tell whether the
/// live `.env` is already safely stashed.
fn slot_file_matches(slot_dir: &Path, live: &Path) -> bool {
    let (Ok(a), Ok(b)) = (
        std::fs::read(slot_dir.join("env")),
        std::fs::read(live),
    ) else {
        return false;
    };
    a == b
}

// --------------------------------------------------------- list and show

fn cmd_list() -> Result<()> {
    let root = slot::store_root()?;
    if !root.exists() {
        println!("no slots yet. Capture the current setup with:  owl-env save <name>");
        return Ok(());
    }
    let active = active_slot();
    let mut slots: Vec<Manifest> = std::fs::read_dir(&root)
        .with_context(|| format!("cannot read {}", root.display()))?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| read_manifest(&e.path()).ok())
        .collect();
    slots.sort_by(|a, b| b.saved_at.cmp(&a.saved_at));

    if slots.is_empty() {
        println!("no slots yet. Capture the current setup with:  owl-env save <name>");
        return Ok(());
    }
    for manifest in &slots {
        let marker = if active.as_deref() == Some(manifest.slot.as_str()) {
            "*"
        } else {
            " "
        };
        println!(
            "{marker} {:<20} {:<52} {}",
            manifest.slot,
            manifest.summary(),
            &manifest.saved_at[..manifest.saved_at.len().min(19)]
        );
    }
    println!("\n* = active. Switch with:  owl-env use <name>");
    Ok(())
}

fn cmd_show(name: &str) -> Result<()> {
    let dir = slot_dir(name)?;
    let manifest = read_manifest(&dir)?;
    println!("slot      {}", manifest.slot);
    println!("saved     {}", manifest.saved_at);
    println!("from      {}", manifest.saved_from);
    println!("stored    {}", display_home(&dir));
    println!("\nfacts (no secret is recorded):");
    for (key, value) in &manifest.facts {
        println!("  {key:<14} {value}");
    }
    println!("\ncontents:");
    let mut damaged = false;
    for item in ITEMS {
        match manifest.items.iter().find(|c| c.name == item.name) {
            Some(captured) => {
                // Compare the manifest against the disk, so a slot that
                // was half-deleted says so here rather than at `use` time.
                let on_disk = fsutil::count_files(&dir.join(&captured.name));
                let note = if on_disk == captured.files {
                    String::new()
                } else {
                    damaged = true;
                    format!("  !! {on_disk} on disk")
                };
                println!(
                    "  {:<11} {:>3} file{}  <- {}{}",
                    captured.name,
                    captured.files,
                    if captured.files == 1 { "" } else { "s" },
                    display_home(Path::new(&captured.source)),
                    note
                );
            }
            None => println!("  {:<11}   -  not captured", item.name),
        }
        println!("              {}", item.what);
    }
    if damaged {
        println!("\nThis slot no longer matches its manifest. Re-save it before relying on it.");
    }
    Ok(())
}

fn cmd_rm(name: &str) -> Result<()> {
    let dir = slot_dir(name)?;
    if !dir.exists() {
        bail!("no slot called {name}");
    }
    fsutil::remove(&dir)?;
    if active_slot().as_deref() == Some(name) {
        fsutil::remove(&active_marker()?)?;
    }
    println!("removed slot {name}");
    Ok(())
}

fn cmd_where() -> Result<()> {
    let repo = slot::repo_root()?;
    let locations = Locations::resolve(&repo);
    println!("repository   {}", display_home(&repo));
    println!("slot store   {}", display_home(&slot::store_root()?));
    match active_slot() {
        Some(name) => println!("active slot  {name}"),
        None => println!("active slot  (none recorded)"),
    }
    println!("\ncaptured:");
    for item in ITEMS {
        let path = locations.for_item(item.name).expect("every item has a location");
        println!(
            "  {:<11} {:<9} {}",
            item.name,
            if path.exists() { "present" } else { "missing" },
            display_home(path)
        );
    }
    Ok(())
}

// ----------------------------------------------------------------- utils

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("manifest.json")
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<()> {
    let path = manifest_path(dir);
    let json = serde_json::to_string_pretty(manifest)?;
    fsutil::write_file_private(&path, &(json + "\n"))
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let path = manifest_path(dir);
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("{} is not a valid manifest", path.display()))
}

/// Say so when the kubeconfig and `.env` disagree about which cluster
/// this is.
///
/// Worth checking on both save and use: a slot whose `.env` points at one
/// cluster and whose kubeconfig points at another is exactly the state
/// that produces a confusing failure three scripts later.
fn warn_on_cluster_mismatch(manifest: &Manifest, locations: &Locations) {
    let servers = std::fs::read_to_string(&locations.kubeconfig)
        .map(|c| facts::kube_servers(&c))
        .unwrap_or_default();
    if facts::kubeconfig_matches_env(manifest.fact("apps_domain"), &servers) == Some(false) {
        eprintln!(
            "\n  !! the kubeconfig does not point at {}, which is the cluster .env expects.\n     \
             its current context is {}.\n     \
             Log in again before running the scripts.",
            manifest.fact("apps_domain").unwrap_or("the cluster in .env"),
            manifest.fact("kube_context").unwrap_or("(none)")
        );
    }
}

/// Shorten `$HOME` to `~` so output stays readable.
fn display_home(path: &Path) -> String {
    let home = slot::home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_shortened_in_output() {
        let home = slot::home_dir();
        assert_eq!(
            display_home(&home.join(".kube/config")),
            "~/.kube/config"
        );
        assert_eq!(display_home(Path::new("/etc/hosts")), "/etc/hosts");
    }

    #[test]
    fn a_slot_name_is_required_and_validated() {
        assert!(need_slot(&["save"]).is_err(), "no name given");
        assert!(need_slot(&["save", "../escape"]).is_err());
        assert_eq!(need_slot(&["save", "ok"]).unwrap(), "ok");
    }

    #[test]
    fn the_usage_text_documents_every_command_it_accepts() {
        for command in ["save", "use", "list", "show", "rm", "where"] {
            assert!(USAGE.contains(command), "{command} is undocumented");
        }
        // And warns about what it is handling.
        assert!(USAGE.contains("credentials"));
    }

    #[test]
    fn a_differing_env_is_not_treated_as_already_saved() {
        let dir = std::env::temp_dir().join(format!("owl-env-match-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("live.env");
        std::fs::write(&live, "A=1").unwrap();
        std::fs::write(dir.join("env"), "A=2").unwrap();
        assert!(!slot_file_matches(&dir, &live));
        std::fs::write(dir.join("env"), "A=1").unwrap();
        assert!(slot_file_matches(&dir, &live));
        // A slot with no stored env never counts as a match.
        std::fs::remove_file(dir.join("env")).unwrap();
        assert!(!slot_file_matches(&dir, &live));
        std::fs::remove_dir_all(&dir).ok();
    }
}
