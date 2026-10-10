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

/// The chart deploys a tag; the build script defaults to one. They drifted
/// apart once already, which deploys an image nobody built.
#[test]
fn the_default_image_tag_matches_the_chart() {
    let script = read("scripts/build-images.sh");
    let values = read("helm/owl/values.yaml");
    let chart_tag = values
        .lines()
        .find_map(|l| l.trim().strip_prefix("tag: "))
        .map(|t| t.trim().trim_matches('"').to_string())
        .expect("image.tag in helm/owl/values.yaml");
    assert!(
        script.contains(&chart_tag),
        "helm/owl/values.yaml deploys tag {chart_tag}, which scripts/build-images.sh never mentions"
    );
}
