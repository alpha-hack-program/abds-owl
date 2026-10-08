//! `owl-env` — stash and switch the things that point OWL at one cluster.
//!
//! Moving between clusters means changing several things at once: the
//! repository's `.env`, the OpenShell CLI's config (registered gateway,
//! `active_gateway`, mTLS certificates), the CLI's *state* (its OIDC
//! tokens), and the kubeconfig. Change some but not all and you get a
//! setup that looks fine and fails somewhere unhelpful — a token minted
//! against the wrong realm, or a gateway whose certificate was issued by a
//! cluster that no longer exists.
//!
//! ```text
//! owl-env save sandbox341      capture what is in use now
//! owl-env list                 what is stashed, and what is active
//! owl-env use sandbox341       put a slot back into place
//! owl-env show sandbox341      what a slot holds
//! owl-env rm sandbox341
//! owl-env where                what it would capture, and the XDG scope
//! ```
//!
//! # XDG, and why it matters here
//!
//! The OpenShell CLI follows the XDG base directory spec, and upstream
//! uses that as its entire identity-switching mechanism: one terminal per
//! persona, each with its own `XDG_CONFIG_HOME` and `XDG_STATE_HOME`. So
//! every path is resolved through XDG rather than assumed, the scope in
//! force is recorded in the slot, and `use` warns when restoring under a
//! different one. `OWL_ENV_EXTRA` takes anything this does not know about.
//!
//! # These are credentials
//!
//! Every slot holds live secrets: model API keys, a Keycloak admin
//! password, OIDC tokens, kubeconfig tokens, mTLS private keys. So:
//!
//! - slots live under `$XDG_CONFIG_HOME/abds-owl/envs`, **never** in the
//!   repository, and the tool refuses a store path inside any git work
//!   tree — a directory there is one `git add -A` from being published;
//! - every directory is `0700` and every file `0600`, set explicitly
//!   rather than inherited, because a kubeconfig is often world-readable;
//! - the manifest records only non-secret identifying facts, from an
//!   allow-list, and a test asserts no key or password can reach it;
//! - nothing is ever printed except those same facts.
//!
//! `parrot` needs no slot: it keeps no state, reading `OPENSHELL_GATEWAY`
//! and `OPENSHELL_GATEWAY_ENDPOINT` from the environment, so it follows
//! whatever is captured here.

mod facts;
mod fsutil;
mod slot;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use slot::{CapturedItem, ItemKind, Manifest, Target};

const USAGE: &str = "\
owl-env — stash and switch the config and credentials that point OWL at one cluster

USAGE:
    owl-env save <slot> [--force]   capture what is in use now
    owl-env use <slot> [--force]    put a slot back into place
    owl-env list                    slots, newest first, with the active one marked
    owl-env show <slot>             what a slot holds
    owl-env rm <slot>               delete a slot
    owl-env where                   what it would capture, and the XDG scope in force

OPTIONS:
    --force     save: overwrite an existing slot
                use:  restore even when the current .env is not stashed

CAPTURES:
    .env, the openshell config dir, the openshell state dir (its OIDC
    tokens), and every file named by KUBECONFIG. All resolved through XDG,
    because the openshell CLI follows it and upstream switches identity
    with it. `owl-env where` prints the resolved paths.

ENVIRONMENT:
    OWL_ROOT              the repository; otherwise found from the working directory
    OWL_ENV_STORE         where slots live; default $XDG_CONFIG_HOME/abds-owl/envs
    OWL_ENV_EXTRA         colon-separated extra paths to capture
    XDG_CONFIG_HOME       openshell config;    default ~/.config
    XDG_STATE_HOME        openshell tokens;    default ~/.local/state
    KUBECONFIG            may list several files; all are captured
    OPENSHELL_CONFIG_DIR  overrides the XDG-derived config path
    OPENSHELL_STATE_DIR   overrides the XDG-derived state path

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
    let flags: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| a.starts_with("--"))
        .collect();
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
    let name = std::fs::read_to_string(active_marker().ok()?)
        .ok()?
        .trim()
        .to_string();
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
    let targets = slot::targets(&repo);
    let destination = slot_dir(name)?;

    if destination.exists() && !force {
        bail!(
            "slot {name} already exists at {}. Pass --force to overwrite it.",
            destination.display()
        );
    }
    // Check the required items before touching the store, so a failure
    // leaves no half-written slot behind.
    for target in targets.iter().filter(|t| t.required) {
        if !target.path.exists() {
            bail!("{} is missing ({})", target.name, target.path.display());
        }
    }

    // Stage beside the target and rename, so an interrupted save cannot
    // destroy a good slot.
    let staging = destination.with_file_name(format!(".{name}.saving"));
    fsutil::remove(&staging)?;
    fsutil::create_dir_private(&staging)?;

    let mut captured = Vec::new();
    for target in &targets {
        if !target.path.exists() {
            println!("  - {:<18} not present", target.name);
            continue;
        }
        let stored = staging.join(&target.name);
        let files = match target.kind {
            ItemKind::File => {
                fsutil::copy_file_private(&target.path, &stored)?;
                1
            }
            ItemKind::Dir => fsutil::copy_dir_private(&target.path, &stored)?,
        };
        println!(
            "  + {:<18} {:>3} file{}  {}",
            target.name,
            files,
            if files == 1 { " " } else { "s" },
            display_home(&target.path)
        );
        captured.push(CapturedItem {
            name: target.name.clone(),
            source: target.path.display().to_string(),
            kind: target.kind,
            files,
        });
    }

    let manifest = Manifest {
        slot: name.to_string(),
        saved_at: chrono::Utc::now().to_rfc3339(),
        saved_from: repo.display().to_string(),
        facts: collect_facts(&targets),
        items: captured,
        xdg_scope: slot::xdg_scope(),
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
    warn_on_unmatched_kubeconfig(&manifest);
    if !manifest.has_tokens() {
        println!(
            "  note: no openshell OIDC tokens captured, so restoring this slot still\n        \
             needs `scripts/03-connect-gateway.sh` and a browser login."
        );
    }
    warn_on_cluster_mismatch(&manifest, &targets);
    Ok(())
}

/// Non-secret identifying facts, for `list` and `show`.
fn collect_facts(targets: &[Target]) -> Vec<(String, String)> {
    let read = |name: &str| {
        targets
            .iter()
            .find(|t| t.name == name)
            .and_then(|t| std::fs::read_to_string(&t.path).ok())
    };

    let mut collected = read("env").map(|c| facts::from_env_file(&c)).unwrap_or_default();
    if let Some(cluster) = facts::cluster_label(&collected) {
        collected.insert(0, ("cluster".to_string(), cluster));
    }
    if let Some(kube) = targets.iter().find(|t| t.name.starts_with("kube/"))
        && let Ok(contents) = std::fs::read_to_string(&kube.path)
        && let Some(context) = facts::kube_context(&contents)
    {
        collected.push(("kube_context".to_string(), context));
    }
    collected
}

// ------------------------------------------------------------------- use

fn cmd_use(name: &str, force: bool) -> Result<()> {
    let repo = slot::repo_root()?;
    let targets = slot::targets(&repo);
    let source_dir = slot_dir(name)?;
    let manifest = read_manifest(&source_dir)
        .with_context(|| format!("slot {name} is not readable; `owl-env list` shows what is"))?;

    // Refuse to discard an unstashed .env: it is the one item that exists
    // nowhere else, and losing a set of model keys to a slot switch would
    // be a bad afternoon.
    if !force
        && let Some(env_target) = targets.iter().find(|t| t.name == "env")
        && env_target.path.exists()
    {
        let already_saved = active_slot()
            .and_then(|active| slot_dir(&active).ok())
            .is_some_and(|dir| slot_file_matches(&dir, &env_target.path));
        if !already_saved {
            bail!(
                "the .env in use does not match any saved slot, and `use` would overwrite it.\n  \
                 Save it first:  owl-env save <name>\n  \
                 Or discard it:  owl-env use {name} --force"
            );
        }
    }

    warn_on_scope_change(&manifest);
    println!("restoring slot {name}  [{}]", manifest.summary());

    for item in &manifest.items {
        let stored = source_dir.join(&item.name);
        if !stored.exists() {
            println!("  - {:<18} missing from the slot, skipped", item.name);
            continue;
        }
        // Restore to where it was captured from. A slot is a snapshot of a
        // working setup including where its pieces lived; putting one
        // somewhere else is how you get a half-restored state.
        let destination = PathBuf::from(&item.source);
        fsutil::remove(&destination)?;
        match item.kind {
            ItemKind::File => fsutil::copy_file_private(&stored, &destination)?,
            ItemKind::Dir => {
                fsutil::copy_dir_private(&stored, &destination)?;
            }
        }
        let resolves_here = targets
            .iter()
            .any(|t| t.name == item.name && t.path == destination);
        println!(
            "  -> {:<17} {}{}",
            item.name,
            display_home(&destination),
            if resolves_here {
                ""
            } else {
                "   !! not where this shell resolves it"
            }
        );
    }

    set_active(name)?;
    println!("\nactive slot is now {name}");
    if let Some(context) = manifest.fact("kube_context") {
        println!("  kube context: {context}");
    }
    if !manifest.has_tokens() {
        println!("  no openshell tokens in this slot: run scripts/03-connect-gateway.sh");
    }
    warn_on_cluster_mismatch(&manifest, &targets);
    println!("  verify with:  scripts/00-prereqs-check.sh");
    Ok(())
}

/// Does the stored `env` match what is in place? Used to tell whether the
/// live `.env` is already safely stashed.
fn slot_file_matches(slot_dir: &Path, live: &Path) -> bool {
    let (Ok(a), Ok(b)) = (std::fs::read(slot_dir.join("env")), std::fs::read(live)) else {
        return false;
    };
    a == b
}

// --------------------------------------------------------------- warnings

/// Say so when the slot was saved under a different XDG scope than the one
/// in force now: the CLI would look for its config and tokens somewhere
/// other than where they have just been written.
fn warn_on_scope_change(manifest: &Manifest) {
    let now = slot::xdg_scope();
    if manifest.xdg_scope == now {
        return;
    }
    eprintln!("\n  !! this slot was saved under a different XDG scope.");
    for (label, scope) in [("saved", &manifest.xdg_scope), ("now  ", &now)] {
        if scope.is_empty() {
            eprintln!("     {label}: (defaults)");
        } else {
            for (key, value) in scope {
                eprintln!("     {label}: {key}={value}");
            }
        }
    }
    eprintln!(
        "     Files go back where they were captured from. If this shell resolves\n     \
         them elsewhere, openshell will not see them."
    );
}

/// Say so when no kubeconfig on this machine belongs to the cluster in
/// `.env`.
///
/// Distinct from the mismatch warning below: that one fires when a
/// kubeconfig exists but points elsewhere. This one fires when the search
/// found nothing at all for this cluster, which usually means you have
/// not logged in yet.
fn warn_on_unmatched_kubeconfig(manifest: &Manifest) {
    let home = slot::home_dir();
    let selection = slot::select_kubeconfigs(&home, manifest.fact("apps_domain"));
    if !selection.matched_cluster && manifest.fact("apps_domain").is_some() {
        eprintln!(
            "\n  !! no kubeconfig on this machine is for {}.\n     \
             Captured whichever KUBECONFIG names instead. Log in to that cluster\n     \
             and re-save, or this slot carries the wrong credentials.",
            manifest.fact("apps_domain").unwrap_or("that cluster")
        );
    }
}

/// Say so when the kubeconfig and `.env` disagree about the cluster.
///
/// Worth checking on both save and use: a slot whose `.env` points at one
/// cluster and whose kubeconfig points at another is exactly the state
/// that produces a confusing failure three scripts later.
fn warn_on_cluster_mismatch(manifest: &Manifest, targets: &[Target]) {
    let servers: Vec<String> = targets
        .iter()
        .filter(|t| t.name.starts_with("kube/"))
        .filter_map(|t| std::fs::read_to_string(&t.path).ok())
        .flat_map(|c| facts::kube_servers(&c))
        .collect();
    if facts::kubeconfig_matches_env(manifest.fact("apps_domain"), &servers) == Some(false) {
        eprintln!(
            "\n  !! no kubeconfig points at {}, which is the cluster .env expects.\n     \
             the current context is {}.\n     \
             Log in again before running the scripts.",
            manifest.fact("apps_domain").unwrap_or("the cluster in .env"),
            manifest.fact("kube_context").unwrap_or("(none)")
        );
    }
}

// --------------------------------------------------------- list and show

fn cmd_list() -> Result<()> {
    let root = slot::store_root()?;
    if !root.exists() {
        println!("no slots yet. Capture the current setup with:  owl-env save <name>");
        return Ok(());
    }
    let active = active_slot();
    let directories: Vec<PathBuf> = std::fs::read_dir(&root)
        .with_context(|| format!("cannot read {}", root.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| {
            !p.file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(true)
        })
        .collect();

    // A slot that will not parse is reported, never silently skipped: a
    // directory full of credentials quietly vanishing from `list` is the
    // worst way to find out a manifest format changed.
    let mut slots = Vec::new();
    let mut unreadable = Vec::new();
    for dir in directories {
        match read_manifest(&dir) {
            Ok(manifest) => slots.push(manifest),
            Err(e) => unreadable.push((dir, e)),
        }
    }
    slots.sort_by(|a, b| b.saved_at.cmp(&a.saved_at));

    if slots.is_empty() && unreadable.is_empty() {
        println!("no slots yet. Capture the current setup with:  owl-env save <name>");
        return Ok(());
    }
    for manifest in &slots {
        println!(
            "{} {:<20} {:<50} {:<7} {}",
            if active.as_deref() == Some(manifest.slot.as_str()) { "*" } else { " " },
            manifest.slot,
            manifest.summary(),
            if manifest.has_tokens() { "login" } else { "-" },
            &manifest.saved_at[..manifest.saved_at.len().min(19)]
        );
    }
    if !slots.is_empty() {
        println!("\n* = active.  login = carries openshell OIDC tokens.");
        println!("Switch with:  owl-env use <name>");
    }
    if !unreadable.is_empty() {
        eprintln!("\n  !! {} slot(s) could not be read:", unreadable.len());
        for (dir, e) in &unreadable {
            eprintln!(
                "     {}  ({})",
                dir.file_name().unwrap_or_default().to_string_lossy(),
                e
            );
        }
        eprintln!(
            "     Their files are still there. Re-save over them once the\n     \
             environment they describe is in place."
        );
    }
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
    if !manifest.xdg_scope.is_empty() {
        println!("\nsaved under:");
        for (key, value) in &manifest.xdg_scope {
            println!("  {key:<18} {value}");
        }
    }

    println!("\ncontents:");
    let mut damaged = false;
    for item in &manifest.items {
        // Compare the manifest against the disk, so a slot that was
        // half-deleted says so here rather than at `use` time.
        let on_disk = fsutil::count_files(&dir.join(&item.name));
        let note = if on_disk == item.files {
            String::new()
        } else {
            damaged = true;
            format!("   !! {on_disk} on disk")
        };
        println!(
            "  {:<18} {:>3} file{}  <- {}{}",
            item.name,
            item.files,
            if item.files == 1 { " " } else { "s" },
            display_home(Path::new(&item.source)),
            note
        );
    }
    if !manifest.has_tokens() {
        println!("\nNo openshell OIDC tokens: using this slot needs a browser login again.");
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
    println!("repository   {}", display_home(&repo));
    println!("slot store   {}", display_home(&slot::store_root()?));
    match active_slot() {
        Some(name) => println!("active slot  {name}"),
        None => println!("active slot  (none recorded)"),
    }

    let scope = slot::xdg_scope();
    println!("\nXDG scope in force:");
    if scope.is_empty() {
        println!("  (defaults — no XDG_CONFIG_HOME, XDG_STATE_HOME or KUBECONFIG set)");
    } else {
        for (key, value) in &scope {
            println!("  {key:<18} {value}");
        }
    }

    println!("\ncaptured:");
    for target in slot::targets(&repo) {
        println!(
            "  {:<18} {:<9} {}",
            target.name,
            if target.path.exists() { "present" } else { "missing" },
            display_home(&target.path)
        );
        println!("  {:<18} {}", "", target.what);
    }
    println!(
        "\nAnything missing from that list can be added with OWL_ENV_EXTRA,\n\
         a colon-separated list of extra paths."
    );
    Ok(())
}

// ----------------------------------------------------------------- utils

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("manifest.json")
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<()> {
    let json = serde_json::to_string_pretty(manifest)?;
    fsutil::write_file_private(&manifest_path(dir), &(json + "\n"))
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let path = manifest_path(dir);
    let raw =
        std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&raw)
        .with_context(|| format!("{} is not a valid manifest", path.display()))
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
        assert_eq!(display_home(&home.join(".kube/config")), "~/.kube/config");
        assert_eq!(display_home(Path::new("/etc/hosts")), "/etc/hosts");
    }

    #[test]
    fn a_slot_name_is_required_and_validated() {
        assert!(need_slot(&["save"]).is_err(), "no name given");
        assert!(need_slot(&["save", "../escape"]).is_err());
        assert_eq!(need_slot(&["save", "ok"]).unwrap(), "ok");
    }

    #[test]
    fn the_usage_text_documents_every_command_and_the_xdg_paths() {
        for command in ["save", "use", "list", "show", "rm", "where"] {
            assert!(USAGE.contains(command), "{command} is undocumented");
        }
        // The XDG resolution is the subtle part; it must be stated.
        for key in ["XDG_CONFIG_HOME", "XDG_STATE_HOME", "KUBECONFIG", "OWL_ENV_EXTRA"] {
            assert!(USAGE.contains(key), "{key} is undocumented");
        }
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
