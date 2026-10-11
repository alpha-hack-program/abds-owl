// SPDX-License-Identifier: Apache-2.0

//! Who the scene is, and which workspace and sandbox each of them owns.
//!
//! The same table as `scripts/persona.sh`, and `tests/persona_table.rs`
//! fails if the two drift. They must agree: a sandbox named here that
//! the script never created does not exist, and the app would report
//! "not found" for something the operator can see in a terminal.
//!
//! One workspace per identity is a security property, not a layout
//! choice -- a `user`-role member can `exec` into every sandbox in their
//! workspace, so Amaya and Bruno sharing one would let her act as him,
//! and he holds `order-signer`. See AGENTS.md, "Do not break these".

use crate::error::{OwlAppError, Result};

/// One of the scene's identities that holds an OpenShell scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Persona {
    pub name: &'static str,
    pub workspace: &'static str,
    pub sandbox: &'static str,
    /// What they do, for the UI to show next to the name.
    pub role: &'static str,
}

/// Celia and Diego are deliberately absent: they hold no `openshell-user`
/// role, no workspace and no sandbox, and decide from `owl-console`
/// through a browser. An app built on the OpenShell SDK drives sandboxes,
/// which is exactly what a remote approver does not have.
pub const PERSONAS: &[Persona] = &[
    Persona {
        name: "admin",
        workspace: "owl-admin",
        sandbox: "owl-admin",
        role: "drives the clock, the switches and the after-action review",
    },
    Persona {
        name: "amaya",
        workspace: "amaya",
        sandbox: "amaya-tf1",
        role: "J2 officer, TF-1 -- runs the STAFF agent",
    },
    Persona {
        name: "bruno",
        workspace: "bruno",
        sandbox: "bruno-tf1",
        role: "commander, TF-1 -- signs orders, requests fires",
    },
    Persona {
        name: "sentinel",
        workspace: "sentinel",
        sandbox: "sentinel-tf1",
        role: "the watch loop",
    },
];

impl Persona {
    pub fn by_name(name: &str) -> Result<&'static Persona> {
        PERSONAS
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| OwlAppError::UnknownPersona(name.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn celia_and_diego_have_no_scope() {
        for name in ["celia", "diego"] {
            assert!(Persona::by_name(name).is_err());
        }
    }

    #[test]
    fn every_persona_has_its_own_workspace() {
        let mut workspaces: Vec<&str> = PERSONAS.iter().map(|p| p.workspace).collect();
        workspaces.sort_unstable();
        let before = workspaces.len();
        workspaces.dedup();
        assert_eq!(
            before,
            workspaces.len(),
            "two personas share a workspace, which lets one exec into the other's sandbox"
        );
    }
}
