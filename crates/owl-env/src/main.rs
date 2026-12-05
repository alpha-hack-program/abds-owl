//! `owl-env` — stash and switch the things that point OWL at one cluster.
//!
//! Moving between clusters means changing several things at once: the
//! repository's `.env`, the OpenShell CLI's config (registered gateway,
//! `active_gateway`, mTLS certificates), the CLI's *state* (its OIDC
//! tokens), every persona terminal's XDG tree, and the kubeconfig. Change
//! some but not all and you get a setup that looks fine and fails
//! somewhere unhelpful — a token minted against the wrong realm, or a
//! gateway whose certificate was issued by a cluster that no longer
//! exists.
//!
//! ```text
//! owl-env status               are the files in order, and what to run if not
//! owl-env where                what it would capture, and the XDG scope
//! owl-env save sandbox341      capture what is in use now
//! owl-env list                 what is stashed, and what is active
//! owl-env diff sandbox341      what `use` would change
//! owl-env use sandbox341       put a slot back into place
//! ```
//!
//! # XDG, and why it matters here
//!
//! The OpenShell CLI follows the XDG base directory spec, and upstream
//! uses that as its entire identity-switching mechanism: one terminal per
//! persona, each with its own `XDG_CONFIG_HOME` and `XDG_STATE_HOME`. So
//! every path is resolved through XDG rather than assumed, the scope in
//! force is recorded in the slot, and `use` warns when restoring under a
//! different one.
//!
//! Each resolved path can also be pinned with a flag or its `OWL_ENV_*`
//! variable — `--store`/`OWL_ENV_STORE`, `--persona-root`/
//! `OWL_ENV_PERSONA_ROOT`, and so on. The older names the demo scripts
//! already export (`OWL_ROOT`, `OPENSHELL_CONFIG_DIR`, `KUBECONFIG`) are
//! still honoured underneath, so a shell set up for the guide keeps
//! working unchanged. `owl-env where` prints what won.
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
//! - `status` reports a credential as set or not set, never by value, and
//!   `diff` compares bytes without ever printing them.
//!
//! `parrot` needs no slot: it keeps no state, reading `OPENSHELL_GATEWAY`
//! and `OPENSHELL_GATEWAY_ENDPOINT` from the environment, so it follows
//! whatever is captured here.

mod bundle;
mod diff;
mod facts;
mod fmt;
mod fsutil;
mod probe;
mod slot;
mod status;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use diff::{Change, Diff};
use slot::{CapturedItem, ItemKind, Layout, Manifest, Overrides, Target};
use status::Level;

#[derive(Parser)]
#[command(
    name = "owl-env",
    version,
    about = "Stash and switch the config and credentials that point OWL at one cluster",
    long_about = "Stash and switch the config and credentials that point OWL at one cluster.\n\n\
                  A \"slot\" is one complete setup: the repository's .env, every persona\n\
                  terminal's XDG tree, the OpenShell CLI's config and OIDC tokens, and the\n\
                  kubeconfig for the cluster .env names. Save one per cluster and switch\n\
                  between them instead of editing three things and forgetting the fourth.\n\n\
                  Slots hold live credentials. They are kept outside the repository,\n\
                  owner-only, and the tool refuses a store path inside a git work tree.",
    after_help = "Paths resolve through XDG, because the openshell CLI does. \
                  Run `owl-env where` to see what won."
)]
struct Cli {
    /// The abds-owl repository (default: found by walking up from the current directory)
    #[arg(long, global = true, env = "OWL_ENV_ROOT", value_name = "PATH")]
    owl_root: Option<PathBuf>,

    /// Where slots are stored (default: $XDG_CONFIG_HOME/abds-owl/envs)
    #[arg(long, global = true, env = "OWL_ENV_STORE", value_name = "PATH")]
    store: Option<PathBuf>,

    /// Parent of the oc-<persona> terminal trees (default: $XDG_STATE_HOME/abds-owl)
    #[arg(long, global = true, env = "OWL_ENV_PERSONA_ROOT", value_name = "PATH")]
    persona_root: Option<PathBuf>,

    /// The openshell config dir (default: $XDG_CONFIG_HOME/openshell)
    #[arg(long, global = true, env = "OWL_ENV_OPENSHELL_CONFIG", value_name = "PATH")]
    openshell_config: Option<PathBuf>,

    /// The openshell state dir, its OIDC tokens (default: $XDG_STATE_HOME/openshell)
    #[arg(long, global = true, env = "OWL_ENV_OPENSHELL_STATE", value_name = "PATH")]
    openshell_state: Option<PathBuf>,

    /// Kubeconfig(s), colon-separated (default: KUBECONFIG, else the one matching .env)
    #[arg(long, global = true, env = "OWL_ENV_KUBECONFIG", value_name = "PATHS")]
    kubeconfig: Option<String>,

    /// Extra paths to capture, colon-separated
    #[arg(long, global = true, env = "OWL_ENV_EXTRA", value_name = "PATHS")]
    extra: Option<String>,

    /// Machine-readable output
    #[arg(long, global = true)]
    json: bool,

    /// Never emit ANSI colour (also honours NO_COLOR)
    #[arg(long, global = true)]
    no_color: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check that .env, the logins and the slot store are in order
    Status {
        /// Treat warnings as failures (exit non-zero on either)
        #[arg(long)]
        strict: bool,
    },
    /// Show every path a slot would capture, and the XDG scope in force
    Where,
    /// Capture the current setup into a named slot
    Save {
        /// Slot name, e.g. sandbox341
        name: String,
        /// Free-text reminder of what this slot is
        #[arg(long, value_name = "TEXT")]
        note: Option<String>,
        /// Overwrite an existing slot of the same name
        #[arg(long)]
        force: bool,
    },
    /// List saved slots, newest first, with the active one marked
    List,
    /// Show one slot in detail
    Show {
        /// Slot name
        name: String,
    },
    /// Compare a slot against the files on disk right now
    Diff {
        /// Slot name
        name: String,
        /// Include unchanged files
        #[arg(long)]
        all: bool,
    },
    /// Put a slot back into place
    ///
    /// Aliased to `restore`, which is what the sibling tool
    /// openshell-demos/util/demo-env calls it. The two are routinely used
    /// on the same machine and guessing wrong should not be an error.
    #[command(alias = "restore")]
    Use {
        /// Slot name
        name: String,
        /// Restore even when the current .env is not stashed
        #[arg(long)]
        force: bool,
        /// Print what would change and stop
        #[arg(long)]
        dry_run: bool,
    },
    /// Write a slot to one portable file, logins included
    ///
    /// The file holds live credentials: .env with its keys, the gateway's
    /// mTLS private key, every persona's OIDC tokens and the kubeconfig.
    /// Paths are stored relative to home, XDG config, XDG state and the
    /// repository, so it can be imported on another machine or OS.
    Export {
        /// Slot name
        name: String,
        /// Where to write it (default: ~/<name>.owl-bundle)
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Install an exported bundle on this machine and make it the active slot
    ///
    /// Works on a fresh machine with no .env. Refuses to replace a .env
    /// that is not saved in any slot, unless --force.
    Import {
        /// A file written by `owl-env export`
        file: PathBuf,
        /// Slot name to keep it under (default: the name it was exported with)
        name: Option<String>,
        /// Overwrite an existing slot of that name, and an unsaved .env
        #[arg(long)]
        force: bool,
    },
    /// Delete a slot
    Rm {
        /// Slot name
        name: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // JSON output is never painted: an escape sequence in a field is a
    // parsing problem for whatever is reading it.
    fmt::init_color(cli.no_color || cli.json);

    let overrides = Overrides {
        owl_root: cli.owl_root.clone(),
        store: cli.store.clone(),
        persona_root: cli.persona_root.clone(),
        openshell_config: cli.openshell_config.clone(),
        openshell_state: cli.openshell_state.clone(),
        kubeconfig: cli.kubeconfig.clone(),
        extra: cli.extra.clone(),
    };

    let layout = match Layout::resolve(&overrides) {
        Ok(layout) => layout,
        Err(e) => return fail(&e),
    };

    let result = match &cli.command {
        Command::Status { strict } => cmd_status(&layout, *strict, cli.json),
        Command::Where => cmd_where(&layout, cli.json),
        Command::Save { name, note, force } => {
            cmd_save(&layout, name, note.as_deref(), *force, cli.json)
        }
        Command::List => cmd_list(&layout, cli.json),
        Command::Show { name } => cmd_show(&layout, name, cli.json),
        Command::Diff { name, all } => cmd_diff(&layout, name, *all, cli.json),
        Command::Use { name, force, dry_run } => {
            cmd_use(&layout, name, *force, *dry_run, cli.json)
        }
        Command::Export { name, output } => {
            cmd_export(&layout, name, output.as_deref(), cli.json)
        }
        Command::Import { file, name, force } => {
            cmd_import(&layout, file, name.as_deref(), *force, cli.json)
        }
        Command::Rm { name } => cmd_rm(&layout, name),
    };

    match result {
        Ok(code) => code,
        Err(e) => fail(&e),
    }
}

fn fail(e: &impl std::fmt::Display) -> ExitCode {
    eprintln!("{} {e:#}", fmt::red("error:"));
    ExitCode::FAILURE
}

// ---------------------------------------------------------------- the store

fn slot_dir(layout: &Layout, name: &str) -> Result<PathBuf> {
    slot::validate_name(name)?;
    Ok(layout.store.join(name))
}

fn active_marker(layout: &Layout) -> PathBuf {
    layout.store.join(".active")
}

fn active_slot(layout: &Layout) -> Option<String> {
    let name = std::fs::read_to_string(active_marker(layout))
        .ok()?
        .trim()
        .to_string();
    (!name.is_empty()).then_some(name)
}

fn set_active(layout: &Layout, name: &str) -> Result<()> {
    let marker = active_marker(layout);
    fsutil::write_file_private(&marker, format!("{name}\n"))
        .with_context(|| format!("cannot record the active slot in {}", marker.display()))
}

// -------------------------------------------------------- export and import

fn cmd_export(layout: &Layout, name: &str, output: Option<&Path>, json: bool) -> Result<ExitCode> {
    let dir = slot_dir(layout, name)?;
    let manifest = read_manifest(&dir)
        .with_context(|| format!("slot {name} is not readable; `owl-env list` shows what is"))?;
    let anchors = slot::Anchors::from_env(&layout.repo);

    let out = output
        .map(Path::to_path_buf)
        .unwrap_or_else(|| anchors.home.join(format!("{name}.owl-bundle")));
    slot::refuse_inside_git(&out, "the bundle")?;

    let bundle = bundle::pack(&dir, &manifest, &anchors)?;
    fsutil::write_file_private(&out, serde_json::to_vec(&bundle)?)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&bundle.manifest)?);
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "exported slot {}  {}  ->  {}  ({} file{})",
        fmt::bold(name),
        fmt::dim(&manifest.summary()),
        fmt::tilde(&out),
        bundle.files.len(),
        fmt::plural(bundle.files.len()),
    );
    println!(
        "  {} this bundle contains live credentials (API keys, OIDC tokens, a private key)",
        fmt::yellow("!")
    );
    Ok(ExitCode::SUCCESS)
}

fn cmd_import(
    layout: &Layout,
    file: &Path,
    name: Option<&str>,
    force: bool,
    json: bool,
) -> Result<ExitCode> {
    let bundle = bundle::read(file)?;
    let name = name.unwrap_or(&bundle.manifest.slot).to_string();
    let destination = slot_dir(layout, &name)?;
    let targets = layout.targets();

    if destination.exists() && !force {
        bail!(
            "slot {name} already exists at {}. Pass --force to overwrite it, or give the \
             import another name.",
            fmt::tilde(&destination)
        );
    }
    // Same promise as `use`: a .env that exists nowhere else is not
    // replaced silently. A fresh machine has none, so needs no --force.
    if !force && live_env_is_unsaved(layout, &targets, bundle::env_bytes(&bundle).as_deref()) {
        bail!(
            "the .env here is not saved in any slot, and importing would overwrite it.\n  \
             Save it first:  owl-env save <name>\n  \
             Or discard it:  owl-env import {} --force",
            file.display()
        );
    }

    let anchors = slot::Anchors::from_env(&layout.repo);
    let staging = destination.with_file_name(format!(".{name}.importing"));
    fsutil::remove(&staging)?;
    fsutil::create_dir_private(&staging)?;
    let unpacked = bundle::unpack(&bundle, &staging, &name, &anchors, &targets).map(|mut m| {
        // Recorded as this shell's scope, so `use` does not warn about a
        // scope the sender had.
        m.xdg_scope = slot::xdg_scope();
        m
    });
    let manifest = match unpacked.and_then(|m| write_manifest(&staging, &m).map(|()| m)) {
        Ok(m) => m,
        Err(e) => {
            fsutil::remove(&staging)?;
            return Err(e);
        }
    };
    fsutil::remove(&destination)?;
    std::fs::rename(&staging, &destination)
        .with_context(|| format!("cannot move {} into place", staging.display()))?;

    if !json {
        println!(
            "imported slot {}  {}  (exported on {})",
            fmt::bold(&name),
            fmt::dim(&manifest.summary()),
            bundle.from_os
        );
    }
    // The .env guard was settled above; `use` need not repeat it.
    let code = cmd_use(layout, &name, true, false, json)?;
    if !json {
        println!(
            "  {}",
            fmt::cyan(
                "→ logins in a bundle go stale: `owl-env status` says which, and \
                 scripts/headless-login.sh renews them"
            )
        );
        for item in manifest.items.iter().filter(|i| i.name.starts_with("kube/")) {
            if item.source.ends_with(&format!("-{name}")) {
                println!(
                    "  {} kubeconfig kept beside yours, not over it: export KUBECONFIG={}",
                    fmt::yellow("!"),
                    item.source
                );
            }
        }
    }
    Ok(code)
}

// -------------------------------------------------------------------- status

fn cmd_status(layout: &Layout, strict: bool, json: bool) -> Result<ExitCode> {
    let report = status::run(layout, active_slot(layout).as_deref());

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        render_report(&report);
    }

    let worst = report.worst();
    Ok(
        if worst == Level::Fail || (strict && worst == Level::Warn) {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        },
    )
}

fn render_report(report: &status::Report) {
    for scope in report.scopes() {
        println!("{}", fmt::bold(&scope));
        // Width is per-section, not global: one section's item names are
        // whole filenames, and letting those set the column for every
        // other section leaves the short rows swimming.
        let width = report
            .checks
            .iter()
            .filter(|c| c.scope == scope)
            .map(|c| c.item.chars().count())
            .max()
            .unwrap_or(0)
            .clamp(8, 36);
        for check in report.checks.iter().filter(|c| c.scope == scope) {
            println!(
                "  {} {:<width$}  {}",
                check.level.paint(check.level.marker()),
                check.item,
                check.detail,
            );
            if let Some(fix) = &check.fix {
                println!("  {:>width$}    {}", "", fmt::cyan(&format!("→ {fix}")));
            }
        }
        println!();
    }

    let fails = report.count(Level::Fail);
    let warns = report.count(Level::Warn);
    println!(
        "{}",
        if fails > 0 {
            fmt::red(&format!(
                "{fails} problem{} to fix before the scripts will run, {warns} warning{}",
                fmt::plural(fails),
                fmt::plural(warns)
            ))
        } else if warns > 0 {
            fmt::yellow(&format!(
                "ready, with {warns} warning{}",
                fmt::plural(warns)
            ))
        } else {
            fmt::green("everything is in order")
        }
    );
}

// --------------------------------------------------------------------- where

fn cmd_where(layout: &Layout, json: bool) -> Result<ExitCode> {
    let targets = layout.targets();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "repository": layout.repo.display().to_string(),
                "store": layout.store.display().to_string(),
                "active": active_slot(layout),
                "persona_root": layout.persona_root.display().to_string(),
                "openshell_config": layout.openshell_config.display().to_string(),
                "openshell_state": layout.openshell_state.display().to_string(),
                "apps_domain": layout.apps_domain,
                "xdg_scope": slot::xdg_scope(),
                "targets": targets.iter().map(|t| serde_json::json!({
                    "name": t.name,
                    "path": t.path.display().to_string(),
                    "exists": t.path.exists(),
                    "required": t.required,
                })).collect::<Vec<_>>(),
            }))?
        );
        return Ok(ExitCode::SUCCESS);
    }

    heading("repository", &fmt::tilde(&layout.repo));
    heading("slot store", &fmt::tilde(&layout.store));
    heading(
        "active slot",
        &active_slot(layout).unwrap_or_else(|| "(none recorded)".into()),
    );

    println!("\n{}", fmt::bold("XDG scope in force"));
    let scope = slot::xdg_scope();
    if scope.is_empty() {
        println!(
            "  {}",
            fmt::dim("(defaults — no XDG_CONFIG_HOME, XDG_STATE_HOME or KUBECONFIG set)")
        );
    } else {
        for (key, value) in &scope {
            println!("  {} {value}", fmt::cyan(&format!("{key:<18}")));
        }
    }

    println!("\n{}", fmt::bold("captured"));
    let width = targets
        .iter()
        .map(|t| t.name.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 40);
    for target in &targets {
        let present = target.path.exists();
        let mark = if present {
            fmt::green("✓")
        } else if target.required {
            fmt::red("✗")
        } else {
            fmt::dim("·")
        };
        let path = fmt::tilde(&target.path);
        println!(
            "  {mark} {:<width$}  {}",
            target.name,
            if present { path } else { fmt::dim(&path) },
        );
        println!("  {:>width$}    {}", "", fmt::dim(&target.what));
    }
    println!(
        "\n{}",
        fmt::dim("Anything missing from that list can be added with --extra / OWL_ENV_EXTRA.")
    );
    Ok(ExitCode::SUCCESS)
}

fn heading(title: &str, detail: &str) {
    println!("{} {detail}", fmt::bold(&format!("{title:<12}")));
}

// ---------------------------------------------------------------------- save

fn cmd_save(
    layout: &Layout,
    name: &str,
    note: Option<&str>,
    force: bool,
    json: bool,
) -> Result<ExitCode> {
    let targets = layout.targets();
    let destination = slot_dir(layout, name)?;

    if destination.exists() && !force {
        bail!(
            "slot {name} already exists at {}. Pass --force to overwrite it.",
            fmt::tilde(&destination)
        );
    }
    // Check the required items before touching the store, so a failure
    // leaves no half-written slot behind.
    for target in targets.iter().filter(|t| t.required) {
        if !target.path.exists() {
            bail!("{} is missing ({})", target.name, fmt::tilde(&target.path));
        }
    }

    // Stage beside the target and rename, so an interrupted save cannot
    // destroy a good slot.
    let staging = destination.with_file_name(format!(".{name}.saving"));
    fsutil::remove(&staging)?;
    fsutil::create_dir_private(&staging)?;

    let mut captured = Vec::new();
    let mut skipped = Vec::new();
    for target in &targets {
        if !target.path.exists() {
            skipped.push(target.name.clone());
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
        captured.push(CapturedItem {
            name: target.name.clone(),
            source: target.path.display().to_string(),
            kind: target.kind,
            files,
        });
    }

    let manifest = Manifest {
        slot: name.to_string(),
        saved_at: fmt::now_rfc3339(),
        saved_from: layout.repo.display().to_string(),
        note: note.map(str::to_string),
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
    set_active(layout, name)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&manifest)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!(
        "saved slot {}  {}",
        fmt::bold(name),
        fmt::dim(&manifest.summary())
    );
    let width = manifest
        .items
        .iter()
        .map(|i| i.name.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 40);
    for item in &manifest.items {
        println!(
            "  {} {:<width$}  {:>3} file{:<1}  {}",
            fmt::green("+"),
            item.name,
            item.files,
            fmt::plural(item.files),
            fmt::dim(&fmt::tilde(Path::new(&item.source))),
        );
    }
    for name in &skipped {
        println!(
            "  {} {:<width$}  {}",
            fmt::dim("·"),
            name,
            fmt::dim("not present")
        );
    }

    println!("\n  stored at  {}", fmt::tilde(&destination));
    // A slot holds model API keys, a Keycloak admin password, OIDC and
    // kubeconfig tokens and an mTLS private key. Saying so once, at save
    // time, is the honest thing to do: the mode is already 0700, but the
    // user should know what they now have a second copy of.
    println!(
        "  {}",
        fmt::dim("mode 0700, outside any git work tree — it holds API keys, cluster")
    );
    println!("  {}", fmt::dim("and OIDC tokens, and a private key"));

    if !manifest.has_tokens() {
        println!("\n  {} no openshell OIDC tokens captured", fmt::yellow("!"));
        println!(
            "    {}",
            fmt::cyan("→ restoring this slot still needs scripts/03-connect-gateway.sh")
        );
    }
    warn_on_unmatched_kubeconfig(layout, &manifest);
    warn_on_cluster_mismatch(&manifest, &targets);
    Ok(ExitCode::SUCCESS)
}

/// Non-secret identifying facts, for `list` and `show`.
fn collect_facts(targets: &[Target]) -> Vec<(String, String)> {
    let read = |name: &str| {
        targets
            .iter()
            .find(|t| t.name == name)
            .and_then(|t| std::fs::read_to_string(&t.path).ok())
    };

    let mut collected = read("env")
        .map(|c| facts::from_env_file(&c))
        .unwrap_or_default();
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

// ----------------------------------------------------------------------- use

fn cmd_use(
    layout: &Layout,
    name: &str,
    force: bool,
    dry_run: bool,
    json: bool,
) -> Result<ExitCode> {
    let targets = layout.targets();
    let source_dir = slot_dir(layout, name)?;
    let manifest = read_manifest(&source_dir)
        .with_context(|| format!("slot {name} is not readable; `owl-env list` shows what is"))?;

    if dry_run {
        let diff = diff_slot(&source_dir, &manifest);
        println!(
            "{} {}  {}",
            fmt::dim("would restore"),
            fmt::bold(name),
            fmt::dim(&manifest.summary())
        );
        render_diff(&diff, false);
        return Ok(ExitCode::SUCCESS);
    }

    // Refuse to discard an unstashed .env: it is the one item that exists
    // nowhere else, and losing a set of model keys to a slot switch would
    // be a bad afternoon.
    if !force && live_env_is_unsaved(layout, &targets, None) {
        bail!(
            "the .env in use does not match any saved slot, and `use` would overwrite it.\n  \
             See what would change:  owl-env use {name} --dry-run\n  \
             Save it first:          owl-env save <name>\n  \
             Or discard it:          owl-env use {name} --force"
        );
    }

    warn_on_scope_change(&manifest);
    if !json {
        println!(
            "restoring slot {}  {}",
            fmt::bold(name),
            fmt::dim(&manifest.summary())
        );
    }

    let width = manifest
        .items
        .iter()
        .map(|i| i.name.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 40);
    for item in &manifest.items {
        let stored = source_dir.join(&item.name);
        if !stored.exists() {
            if !json {
                println!(
                    "  {} {:<width$}  missing from the slot, skipped",
                    fmt::yellow("!"),
                    item.name,
                );
            }
            continue;
        }
        // Restore to where it was captured from. A slot is a snapshot of a
        // working setup including where its pieces lived; putting one
        // somewhere else is how you get a half-restored state.
        let destination = PathBuf::from(&item.source);
        fsutil::restore_item(item.kind, &stored, &destination)?;
        if json {
            continue;
        }
        let resolves_here = targets
            .iter()
            .any(|t| t.name == item.name && t.path == destination);
        println!(
            "  {} {:<width$}  {}{}",
            if resolves_here { fmt::green("→") } else { fmt::yellow("→") },
            item.name,
            fmt::tilde(&destination),
            if resolves_here {
                String::new()
            } else {
                fmt::yellow("   !! not where this shell resolves it")
            }
        );
    }

    set_active(layout, name)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&manifest)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!("\nactive slot is now {}", fmt::bold(name));
    if let Some(context) = manifest.fact("kube_context") {
        println!("  kube context  {context}");
    }
    if !manifest.has_tokens() {
        println!(
            "  {}",
            fmt::yellow("no openshell tokens in this slot: run scripts/03-connect-gateway.sh")
        );
    }
    warn_on_cluster_mismatch(&manifest, &targets);
    println!("  {}", fmt::cyan("→ verify with: owl-env status"));
    Ok(ExitCode::SUCCESS)
}

/// Would replacing the live `.env` lose it? True when one exists that is
/// neither saved as the active slot's copy nor (for `import`) identical to
/// the one about to be installed. A machine with no `.env` is never unsaved.
fn live_env_is_unsaved(layout: &Layout, targets: &[Target], incoming: Option<&[u8]>) -> bool {
    let Some(env) = targets.iter().find(|t| t.name == "env") else {
        return false;
    };
    if !env.path.exists() {
        return false;
    }
    if let Some(incoming) = incoming
        && std::fs::read(&env.path).is_ok_and(|live| live == incoming)
    {
        return false;
    }
    !active_slot(layout)
        .map(|active| layout.store.join(active))
        .is_some_and(|dir| slot_file_matches(&dir, &env.path))
}

/// Does the stored `env` match what is in place? Used to tell whether the
/// live `.env` is already safely stashed.
fn slot_file_matches(slot_dir: &Path, live: &Path) -> bool {
    let (Ok(a), Ok(b)) = (std::fs::read(slot_dir.join("env")), std::fs::read(live)) else {
        return false;
    };
    a == b
}

// ---------------------------------------------------------------------- diff

fn cmd_diff(layout: &Layout, name: &str, all: bool, json: bool) -> Result<ExitCode> {
    let dir = slot_dir(layout, name)?;
    let manifest = read_manifest(&dir)?;
    let diff = diff_slot(&dir, &manifest);

    if json {
        println!("{}", serde_json::to_string_pretty(&diff)?);
    } else {
        println!(
            "{}  {}",
            fmt::bold(name),
            fmt::dim(&format!("saved {}", fmt::local_time(&manifest.saved_at)))
        );
        render_diff(&diff, all);
    }
    // Exit 1 when the slot and the disk disagree, so this is usable in a
    // script that wants to stop before overwriting something.
    Ok(if diff.is_clean() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn diff_slot(dir: &Path, manifest: &Manifest) -> Diff {
    let mut diff = Diff::default();
    for item in &manifest.items {
        diff::compare_item(
            &item.name,
            &dir.join(&item.name),
            Path::new(&item.source),
            &mut diff,
        );
    }
    diff
}

fn render_diff(diff: &Diff, all: bool) {
    for item in diff.items() {
        let rows: Vec<_> = diff
            .files
            .iter()
            .filter(|f| f.item == item)
            .filter(|f| all || f.change != Change::Same)
            .collect();
        if rows.is_empty() {
            continue;
        }
        println!("{}", fmt::bold(&item));
        for row in rows {
            let (mark, paint) = row.change.marker();
            let path = if row.change == Change::Same {
                fmt::dim(&row.path)
            } else {
                row.path.clone()
            };
            println!("  {} {path}", paint(mark));
        }
    }

    let (differs, only_slot, only_disk) = (
        diff.count(Change::Differs),
        diff.count(Change::OnlyInSlot),
        diff.count(Change::OnlyOnDisk),
    );
    if diff.is_clean() {
        println!(
            "\n{}",
            fmt::green("the slot and the files on disk are identical")
        );
    } else {
        println!(
            "\n{}",
            fmt::yellow(&format!(
                "{differs} differ, {only_slot} only in the slot, {only_disk} only on disk"
            ))
        );
        println!(
            "{}",
            fmt::dim("+ restored by `use`   - deleted by `use`   ~ overwritten by `use`")
        );
        println!(
            "{}",
            fmt::dim("Contents are never shown: every file here is a credential.")
        );
    }
}

// ------------------------------------------------------------ list and show

fn cmd_list(layout: &Layout, json: bool) -> Result<ExitCode> {
    if !layout.store.exists() {
        if json {
            println!("[]");
            return Ok(ExitCode::SUCCESS);
        }
        println!(
            "no slots yet in {} — capture the current setup with `owl-env save <name>`",
            fmt::tilde(&layout.store)
        );
        return Ok(ExitCode::SUCCESS);
    }

    let active = active_slot(layout);
    let directories: Vec<PathBuf> = std::fs::read_dir(&layout.store)
        .with_context(|| format!("cannot read {}", layout.store.display()))?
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

    if json {
        println!("{}", serde_json::to_string_pretty(&slots)?);
        return Ok(ExitCode::SUCCESS);
    }

    if slots.is_empty() && unreadable.is_empty() {
        println!(
            "no slots yet in {} — capture the current setup with `owl-env save <name>`",
            fmt::tilde(&layout.store)
        );
        return Ok(ExitCode::SUCCESS);
    }

    let width = slots
        .iter()
        .map(|m| m.slot.chars().count())
        .max()
        .unwrap_or(4)
        .clamp(4, 24);
    for manifest in &slots {
        let is_active = active.as_deref() == Some(manifest.slot.as_str());
        println!(
            "{} {}  {}  {}",
            if is_active { fmt::green("*") } else { " ".into() },
            fmt::bold(&format!("{:<width$}", manifest.slot)),
            fmt::local_time(&manifest.saved_at),
            fmt::dim(&manifest.summary()),
        );
        println!(
            "  {:<width$}  {}",
            "",
            fmt::dim(&format!(
                "{} · {} file{}{}",
                if manifest.has_tokens() {
                    "carries a login"
                } else {
                    "config only, needs a browser login"
                },
                manifest.file_count(),
                fmt::plural(manifest.file_count()),
                manifest
                    .fact("kube_context")
                    .map(|c| format!(" · {c}"))
                    .unwrap_or_default(),
            )),
        );
        // The note gets its own line rather than being appended to the
        // one above: it is free text of unknown length, and the point of
        // the columns is that `list` stays scannable.
        if let Some(note) = manifest.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            println!("  {:<width$}  {}", "", fmt::dim(&format!("“{note}”")));
        }
    }
    if !slots.is_empty() {
        println!(
            "\n{}",
            fmt::dim("* = active.  Switch with `owl-env use <name>`, preview with `owl-env diff <name>`.")
        );
    }
    if !unreadable.is_empty() {
        eprintln!(
            "\n{} {} slot(s) could not be read:",
            fmt::red("!!"),
            unreadable.len()
        );
        for (dir, e) in &unreadable {
            eprintln!(
                "   {}  ({e})",
                dir.file_name().unwrap_or_default().to_string_lossy()
            );
        }
        eprintln!(
            "   Their files are still there. Re-save over them once the\n   \
             environment they describe is in place."
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_show(layout: &Layout, name: &str, json: bool) -> Result<ExitCode> {
    let dir = slot_dir(layout, name)?;
    let manifest = read_manifest(&dir)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&manifest)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!("{}  {}", fmt::bold(&manifest.slot), fmt::dim(&fmt::tilde(&dir)));
    println!("  saved      {}", fmt::local_time(&manifest.saved_at));
    println!("  from       {}", fmt::tilde(Path::new(&manifest.saved_from)));
    if let Some(note) = manifest.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        println!("  note       {note}");
    }
    println!(
        "  contents   {} file{}, {}",
        manifest.file_count(),
        fmt::plural(manifest.file_count()),
        fmt::human_bytes(dir_bytes(&dir))
    );

    println!("\n{}", fmt::bold("facts"));
    println!(
        "  {}",
        fmt::dim("(an allow-list; no secret is ever recorded)")
    );
    // Painting the key makes `{:<n}` count escape bytes rather than
    // characters, so the column is measured before the colour is added.
    let keys = manifest
        .facts
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(8);
    for (key, value) in &manifest.facts {
        println!("  {}{}  {value}", fmt::cyan(key), " ".repeat(keys - key.chars().count()));
    }

    if !manifest.xdg_scope.is_empty() {
        println!("\n{}", fmt::bold("saved under"));
        for (key, value) in &manifest.xdg_scope {
            println!("  {} {value}", fmt::cyan(&format!("{key:<18}")));
        }
    }

    println!("\n{}", fmt::bold("contents"));
    let width = manifest
        .items
        .iter()
        .map(|i| i.name.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 40);
    let mut damaged = false;
    for item in &manifest.items {
        // Compare the manifest against the disk, so a slot that was
        // half-deleted says so here rather than at `use` time.
        let on_disk = fsutil::count_files(&dir.join(&item.name));
        let intact = on_disk == item.files;
        damaged |= !intact;
        println!(
            "  {} {:<width$}  {:>3} file{:<1}  {}",
            if intact { fmt::green("✓") } else { fmt::red("✗") },
            item.name,
            item.files,
            fmt::plural(item.files),
            if intact {
                fmt::dim(&fmt::tilde(Path::new(&item.source)))
            } else {
                fmt::red(&format!("{on_disk} on disk"))
            },
        );
    }

    if !manifest.has_tokens() {
        println!(
            "\n{}",
            fmt::yellow("No openshell OIDC tokens: using this slot needs a browser login again.")
        );
    }
    if damaged {
        println!(
            "\n{}",
            fmt::red("This slot no longer matches its manifest. Re-save it before relying on it.")
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_rm(layout: &Layout, name: &str) -> Result<ExitCode> {
    let dir = slot_dir(layout, name)?;
    if !dir.exists() {
        bail!("no slot called {name}");
    }
    fsutil::remove(&dir)?;
    if active_slot(layout).as_deref() == Some(name) {
        fsutil::remove(&active_marker(layout))?;
    }
    println!("removed slot {}", fmt::bold(name));
    Ok(ExitCode::SUCCESS)
}

// ----------------------------------------------------------------- warnings

/// Say so when the slot was saved under a different XDG scope than the one
/// in force now: the CLI would look for its config and tokens somewhere
/// other than where they have just been written.
fn warn_on_scope_change(manifest: &Manifest) {
    let now = slot::xdg_scope();
    if manifest.xdg_scope == now {
        return;
    }
    eprintln!("\n{} this slot was saved under a different XDG scope.", fmt::yellow("!!"));
    for (label, scope) in [("saved", &manifest.xdg_scope), ("now  ", &now)] {
        if scope.is_empty() {
            eprintln!("   {label}: (defaults)");
        } else {
            for (key, value) in scope {
                eprintln!("   {label}: {key}={value}");
            }
        }
    }
    eprintln!(
        "   Files go back where they were captured from. If this shell resolves\n   \
         them elsewhere, openshell will not see them."
    );
}

/// Say so when no kubeconfig on this machine belongs to the cluster in
/// `.env`.
///
/// Distinct from the mismatch warning below: that one fires when a
/// kubeconfig exists but points elsewhere. This one fires when the search
/// found nothing at all for this cluster, which usually means you have not
/// logged in yet.
fn warn_on_unmatched_kubeconfig(layout: &Layout, manifest: &Manifest) {
    if !layout.kube.matched_cluster && manifest.fact("apps_domain").is_some() {
        eprintln!(
            "\n{} no kubeconfig on this machine is for {}.\n   \
             Captured whichever KUBECONFIG names instead. Log in to that cluster\n   \
             and re-save, or this slot carries the wrong credentials.",
            fmt::yellow("!!"),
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
            "\n{} no kubeconfig points at {}, which is the cluster .env expects.\n   \
             the current context is {}.\n   \
             Log in again before running the scripts.",
            fmt::yellow("!!"),
            manifest.fact("apps_domain").unwrap_or("the cluster in .env"),
            manifest.fact("kube_context").unwrap_or("(none)")
        );
    }
}

// -------------------------------------------------------------------- utils

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("manifest.json")
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<()> {
    let json = serde_json::to_string_pretty(manifest)?;
    fsutil::write_file_private(&manifest_path(dir), &(json + "\n"))
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let path = manifest_path(dir);
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("{} is not a valid manifest", path.display()))
}

/// Total bytes under a path, for `show`.
fn dir_bytes(path: &Path) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(meta) if meta.is_dir() => std::fs::read_dir(path)
            .map(|entries| entries.flatten().map(|e| dir_bytes(&e.path())).sum())
            .unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_cli_definition_is_valid() {
        // clap's own consistency check: duplicate flags, bad defaults and
        // conflicting short options are compile-time-looking mistakes that
        // only surface at runtime without this.
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_is_reachable_and_documented() {
        let command = Cli::command();
        let names: Vec<&str> = command.get_subcommands().map(|s| s.get_name()).collect();
        for expected in ["status", "where", "save", "list", "show", "diff", "use", "rm"] {
            assert!(names.contains(&expected), "{expected} is not a subcommand");
        }
        for sub in command.get_subcommands() {
            assert!(
                sub.get_about().is_some(),
                "{} has no help text",
                sub.get_name()
            );
        }
    }

    /// `demo-env` calls this `restore`, and both tools live on the same
    /// machine. Guessing the other one's verb should not be an error.
    #[test]
    fn use_is_also_spelled_restore() {
        let cli = Cli::try_parse_from(["owl-env", "restore", "sandbox341"])
            .expect("restore should parse as an alias of use");
        assert!(
            matches!(cli.command, Command::Use { ref name, .. } if name == "sandbox341"),
            "restore did not resolve to Use"
        );
    }

    /// A note is only worth taking if it comes back out, and `save --note`
    /// writing to a field that nothing reads is the easy mistake here.
    #[test]
    fn a_note_survives_the_manifest_round_trip() {
        let json = r#"{"slot":"s","saved_at":"now","saved_from":"/repo",
                       "note":"before the 0.1.4 upgrade","items":[]}"#;
        let m: slot::Manifest = serde_json::from_str(json).expect("manifest should parse");
        assert_eq!(m.note.as_deref(), Some("before the 0.1.4 upgrade"));

        // And a slot written before the field existed still loads.
        let old = r#"{"slot":"s","saved_at":"now","saved_from":"/repo","items":[]}"#;
        let m: slot::Manifest = serde_json::from_str(old).expect("old manifest should still parse");
        assert_eq!(m.note, None);
    }

    #[test]
    fn every_global_path_option_has_an_owl_env_variable() {
        // The point of the OWL_ENV_* names: each tunable is reachable
        // without a flag, the way DEMO_ENV_* is for the sibling tool.
        let command = Cli::command();
        for name in [
            "owl_root",
            "store",
            "persona_root",
            "openshell_config",
            "openshell_state",
            "kubeconfig",
            "extra",
        ] {
            let arg = command
                .get_arguments()
                .find(|a| a.get_id() == name)
                .unwrap_or_else(|| panic!("{name} is not an option"));
            let env = arg
                .get_env()
                .unwrap_or_else(|| panic!("{name} has no environment variable"));
            assert!(
                env.to_string_lossy().starts_with("OWL_ENV_"),
                "{name} uses {env:?}, which is not an OWL_ENV_ name"
            );
        }
    }

    #[test]
    fn the_help_warns_that_slots_hold_credentials() {
        let long = Cli::command().render_long_help().to_string();
        assert!(long.contains("credentials"));
        assert!(long.contains("git work tree"));
    }

    #[test]
    fn a_slot_name_that_could_escape_the_store_is_refused() {
        let layout = test_layout();
        assert!(slot_dir(&layout, "../escape").is_err());
        assert!(slot_dir(&layout, ".hidden").is_err());
        assert_eq!(
            slot_dir(&layout, "ok").unwrap(),
            layout.store.join("ok")
        );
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

    fn test_layout() -> Layout {
        let home = PathBuf::from("/home/x");
        Layout {
            repo: PathBuf::from("/tmp/repo"),
            env_file: PathBuf::from("/tmp/repo/.env"),
            store: home.join(".config/abds-owl/envs"),
            persona_root: home.join(".local/state/abds-owl"),
            openshell_config: home.join(".config/openshell"),
            openshell_state: home.join(".local/state/openshell"),
            kube: slot::KubeSelection { paths: vec![], matched_cluster: false },
            extra: vec![],
            apps_domain: None,
        }
    }
}
