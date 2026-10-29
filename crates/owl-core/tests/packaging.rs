//! Repo-level build invariants.
//!
//! These are not about owl-core; they live here because owl-core is the crate
//! everything else depends on, so this file is always compiled.
//!
//! Each one has already cost hours. `Containerfile` copies crate manifests
//! one by one to get a cacheable dependency layer, and a crate added to the
//! workspace without a line here builds fine on a laptop and fails only in
//! the image — after the slow part.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(root().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Every `crates/*` directory the workspace declares.
fn workspace_members() -> BTreeSet<String> {
    read("Cargo.toml")
        .lines()
        .filter_map(|l| {
            let t = l.trim().trim_end_matches(',').trim_matches('"');
            t.strip_prefix("crates/").map(|c| c.to_string())
        })
        .collect()
}

#[test]
fn the_containerfile_copies_every_crates_manifest() {
    let containerfile = read("Containerfile");
    let missing: Vec<String> = workspace_members()
        .into_iter()
        .filter(|c| !containerfile.contains(&format!("COPY crates/{c}/Cargo.toml")))
        .collect();
    assert!(
        missing.is_empty(),
        "Containerfile has no `COPY crates/<name>/Cargo.toml` line for: {missing:?}. \
         Without it the dependency layer resolves a workspace whose members do not \
         all exist, and the image build fails after the slow part."
    );
}

#[test]
fn every_crate_in_the_tree_is_a_workspace_member() {
    let declared = workspace_members();
    let on_disk: BTreeSet<String> = std::fs::read_dir(root().join("crates"))
        .expect("crates/")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("Cargo.toml").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        on_disk, declared,
        "crates/ and the workspace members in Cargo.toml disagree"
    );
}

/// `build-images.sh` builds one image per binary crate. A binary that is not
/// in its list is simply never built, and the first sign is a pod stuck in
/// ImagePullBackOff.
#[test]
fn build_images_builds_every_binary_crate() {
    let script = read("scripts/build-images.sh");
    // owl-session-auditor is deliberately absent: it is baked into a sandbox
    // image rather than run as a service. owl-env likewise is a CLI.
    let not_services = ["owl-core", "owl-session-auditor", "owl-env"];
    let missing: Vec<String> = workspace_members()
        .into_iter()
        .filter(|c| !not_services.contains(&c.as_str()))
        .filter(|c| !script.contains(c.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "scripts/build-images.sh never builds: {missing:?}"
    );
}

/// `helm/owl/values.yaml`'s `image.tag` is a placeholder: a hand-picked
/// default once drifted from what `scripts/build-images.sh` actually built
/// (it said 0.1.0 while the chart deployed 0.1.2), and the fix that
/// followed -- deriving a fresh tag from the git commit on every build
/// instead of hand-picking one -- means there is no longer a stable
/// default for the two to agree on at all. What still has to be true is
/// that `scripts/04-deploy-owl.sh` always overrides the placeholder with
/// whatever OWL_IMAGE_TAG actually is: if that override line went missing,
/// `helm upgrade` would silently fall back to the chart's placeholder and
/// deploy an image nobody just built, which is the same failure this test
/// has always guarded against.
#[test]
fn the_deploy_script_always_overrides_the_charts_placeholder_tag() {
    let deploy = read("scripts/04-deploy-owl.sh");
    assert!(
        deploy.contains(r#"${OWL_IMAGE_TAG:+--set "image.tag=${OWL_IMAGE_TAG}"}"#),
        "scripts/04-deploy-owl.sh no longer overrides image.tag; \
         helm/owl/values.yaml's own placeholder would silently apply instead"
    );
}

// ---------------------------------------------------------------------
// SENTINEL's tool surface is baked into its image, so nothing at deploy
// time can widen it. These guard the file that gets baked.

const SENTINEL_MCP: &str = include_str!("../../../agents/sentinel/mcp.json");

#[test]
fn the_sentinel_tool_surface_omits_fires() {
    let v: serde_json::Value = serde_json::from_str(SENTINEL_MCP)
        .expect("agents/sentinel/mcp.json is valid JSON");
    let servers = v["mcpServers"].as_object().expect("mcpServers");
    let mut names: Vec<&str> = servers.keys().map(String::as_str).collect();
    names.sort_unstable();

    // Five, not six. An alert-only identity has no business near the
    // fires chain. The realm refuses it too -- the owl-sentinel composite
    // carries no mcp-fires-user -- and this is the other layer.
    assert_eq!(
        names,
        ["fusion", "j2_intel", "j3_ops", "j4_logistics", "maneuver"],
        "SENTINEL's baked MCP config lists the wrong servers"
    );
    // Checked against the URLs, not the file text: the `_comment` block
    // names mcp-fires while explaining why it is absent, and a plain
    // substring search would fail on the documentation rather than on
    // the configuration.
    for (name, cfg) in servers {
        let url = cfg["url"].as_str().unwrap_or_default();
        assert!(
            !url.contains("mcp-fires"),
            "server {name} points at the fires chain: {url}"
        );
    }
}

#[test]
fn the_sentinel_config_is_a_template_and_carries_no_real_token() {
    // It is baked into a read-only path in the image, so anything
    // deployment-specific has to be a placeholder the sandbox fills in.
    // A real token here would be a secret committed to the repository.
    assert!(SENTINEL_MCP.contains("__OWL_ACCESS_TOKEN__"));
    assert!(SENTINEL_MCP.contains("<namespace>"));
    for line in SENTINEL_MCP.lines() {
        let l = line.trim();
        assert!(
            !(l.contains("Bearer ey")),
            "a real JWT appears in the baked config: {l}"
        );
    }
}

#[test]
fn the_image_bakes_the_prompt_and_the_tool_surface() {
    // Neither may be uploaded: /app is read_only in the sandbox policy,
    // and `--upload` cannot be combined with an initial command, which is
    // what lets the runner be the sandbox's main process.
    let containerfile = read("images/sentinel-sandbox/Containerfile");
    for path in ["agents/sentinel/PROMPT.md", "agents/sentinel/mcp.json"] {
        assert!(
            containerfile.contains(path),
            "images/sentinel-sandbox/Containerfile must COPY {path}"
        );
    }
}

/// Shell loop variables must be declared `local`.
///
/// Bash scopes dynamically: a `for x in ...` that is not declared local
/// assigns to whatever the CALLER declared as `local x`. `need()` looped
/// over `tool` while `mcp_tool_call` held `local ... tool="$3"`, so every
/// MCP request from a script went out as {"name":"jq"} -- the last word
/// of `need curl jq`. The server answered "no tool with id jq", which
/// reads like a server fault, and demo-approve.sh could not work at all.
#[test]
fn shell_loop_variables_are_scoped() {
    let lib = read("scripts/lib-owl.sh");
    let mut current_fn = String::new();
    let mut locals: Vec<String> = Vec::new();
    let mut unscoped: Vec<String> = Vec::new();

    for line in lib.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_suffix("() {") {
            current_fn = name.to_string();
            locals.clear();
        }
        if let Some(rest) = t.strip_prefix("local ") {
            for word in rest.split_whitespace() {
                locals.push(word.split('=').next().unwrap_or(word).to_string());
            }
        }
        if let Some(rest) = t.strip_prefix("for ")
            && let Some(var) = rest.split_whitespace().next()
            && !locals.iter().any(|l| l == var)
        {
            unscoped.push(format!("{current_fn}: for {var}"));
        }
    }
    assert!(
        unscoped.is_empty(),
        "undeclared loop variables in scripts/lib-owl.sh -- these overwrite \
         a caller's local of the same name: {unscoped:?}"
    );
}
