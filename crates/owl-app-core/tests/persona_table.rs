// SPDX-License-Identifier: Apache-2.0

//! The app and `scripts/persona.sh` must name the same sandboxes.
//!
//! They are two front doors onto one scene: an operator switches
//! between a terminal and the app mid-demo. A sandbox named in one and
//! not the other produces "sandbox not found" for something the other
//! surface shows plainly, and the first suspicion is always the
//! cluster.
//!
//! The script is the source of truth -- it is what creates them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use owl_app_core::PERSONAS;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Parse the `PERSONAS=( "name:workspace:sandbox:what" ... )` array out
/// of `scripts/persona.sh`.
fn personas_from_script() -> BTreeMap<String, (String, String)> {
    let script = std::fs::read_to_string(repo_root().join("scripts/persona.sh"))
        .expect("scripts/persona.sh");
    let body = script
        .split_once("PERSONAS=(")
        .expect("PERSONAS array in scripts/persona.sh")
        .1
        .split_once(')')
        .expect("PERSONAS array is closed")
        .0;

    body.lines()
        .filter_map(|line| {
            let line = line.trim().trim_matches('"');
            let mut fields = line.split(':');
            let name = fields.next()?;
            let workspace = fields.next()?;
            let sandbox = fields.next()?;
            (!name.is_empty() && !name.starts_with('#'))
                .then(|| (name.to_string(), (workspace.to_string(), sandbox.to_string())))
        })
        .collect()
}

#[test]
fn the_app_and_persona_sh_agree_on_every_workspace_and_sandbox() {
    let from_script = personas_from_script();
    let from_app: BTreeMap<String, (String, String)> = PERSONAS
        .iter()
        .map(|p| {
            (
                p.name.to_string(),
                (p.workspace.to_string(), p.sandbox.to_string()),
            )
        })
        .collect();
    assert_eq!(
        from_app, from_script,
        "owl-app-core::PERSONAS and scripts/persona.sh have drifted"
    );
}

#[test]
fn the_console_only_cast_has_no_scope_here() {
    // Celia and Diego hold no openshell-user role and no sandbox; an
    // app built on the OpenShell SDK has nothing to offer them, and
    // listing them would promise a door that does not exist.
    let script = std::fs::read_to_string(repo_root().join("scripts/persona.sh")).unwrap();
    let console_only = script
        .lines()
        .find_map(|l| l.trim().strip_prefix("CONSOLE_ONLY="))
        .expect("CONSOLE_ONLY in scripts/persona.sh")
        .trim_matches('"')
        .to_string();
    for name in console_only.split_whitespace() {
        assert!(
            !PERSONAS.iter().any(|p| p.name == name),
            "{name} works from owl-console, not from a sandbox"
        );
    }
}
