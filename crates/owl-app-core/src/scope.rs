// SPDX-License-Identifier: Apache-2.0

//! A persona's XDG scope: where their gateway registration and their
//! login live on this machine.
//!
//! `scripts/persona.sh` computes
//! `${OWL_PERSONA_ROOT:-${XDG_STATE_HOME:-$HOME/.local/state}/abds-owl}/oc-<persona>/config`
//! and exports it as `XDG_CONFIG_HOME` for one command. This builds the
//! same path as a value, so several of them can exist side by side in
//! one process -- see the crate docs for why that matters.
//!
//! The layout under it is OpenShell's own, not ours:
//! `openshell/gateways/<gateway>/{metadata.json,oidc_token.json,mtls/ca.crt}`.

use std::path::{Path, PathBuf};

use crate::error::{OwlAppError, Result};
use crate::persona::Persona;

/// The gateway OWL registers. `.env` sets `OPENSHELL_GATEWAY_NAME=owl`;
/// the default here matches so a laptop with no `.env` sourced still
/// finds it.
pub const DEFAULT_GATEWAY: &str = "owl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub persona: &'static Persona,
    /// What `persona.sh` would export as `XDG_CONFIG_HOME`.
    pub config_home: PathBuf,
    pub gateway: String,
}

impl Scope {
    /// Resolve `persona`'s scope from an environment lookup.
    ///
    /// The lookup is injected rather than read from
    /// `std::env` so a test can exercise this without touching process
    /// state -- test threads share one process, and a `set_var` in one
    /// races every other test. Same rule as `Config::resolve` and
    /// `resolve_bind_address` in `owl-core`.
    pub fn resolve(persona: &str, get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let persona = Persona::by_name(persona)?;
        let value = |key: &str| get(key).filter(|v| !v.trim().is_empty());

        let root = match value("OWL_PERSONA_ROOT") {
            Some(root) => PathBuf::from(root),
            None => match value("XDG_STATE_HOME") {
                Some(state) => PathBuf::from(state).join("abds-owl"),
                None => PathBuf::from(value("HOME").ok_or_else(|| OwlAppError::NoPersonaRoot {
                    persona: persona.name.to_string(),
                })?)
                .join(".local/state/abds-owl"),
            },
        };

        Ok(Self {
            persona,
            config_home: root.join(format!("oc-{}", persona.name)).join("config"),
            gateway: value("OPENSHELL_GATEWAY_NAME").unwrap_or_else(|| DEFAULT_GATEWAY.to_string()),
        })
    }

    /// Resolve from the real process environment. Not usable from a
    /// test, deliberately.
    pub fn from_env(persona: &str) -> Result<Self> {
        Self::resolve(persona, |k| std::env::var(k).ok())
    }

    pub fn gateway_dir(&self) -> PathBuf {
        self.config_home
            .join("openshell/gateways")
            .join(&self.gateway)
    }

    pub fn metadata_path(&self) -> PathBuf {
        self.gateway_dir().join("metadata.json")
    }

    pub fn oidc_token_path(&self) -> PathBuf {
        self.gateway_dir().join("oidc_token.json")
    }

    /// The gateway's own CA, written by `openshell gateway add`.
    ///
    /// Without it, a gateway whose server cert is signed by a private CA
    /// fails to connect with a bare `transport error` that names neither
    /// TLS nor the certificate. OWL's route is Let's Encrypt in the
    /// default `.env`, so this is usually absent -- which is correct, and
    /// why a missing file is `None` rather than an error.
    pub fn ca_cert_path(&self) -> PathBuf {
        self.gateway_dir().join("mtls/ca.crt")
    }

    pub(crate) fn ca_cert(&self) -> Option<Vec<u8>> {
        std::fs::read(self.ca_cert_path()).ok()
    }

    pub(crate) fn require(&self, path: PathBuf, kind: Missing) -> Result<PathBuf> {
        if path.exists() {
            return Ok(path);
        }
        Err(match kind {
            Missing::Gateway => OwlAppError::MissingGateway {
                persona: self.persona.name.to_string(),
                gateway: self.gateway.clone(),
                path,
            },
            Missing::Login => OwlAppError::NotLoggedIn {
                persona: self.persona.name.to_string(),
                gateway: self.gateway.clone(),
                path,
            },
        })
    }
}

pub(crate) enum Missing {
    Gateway,
    Login,
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path).map_err(|source| OwlAppError::ReadFile {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|source| OwlAppError::ParseFile {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn falls_back_to_home_the_way_persona_sh_does() {
        let scope = Scope::resolve("amaya", env(&[("HOME", "/Users/j2")])).unwrap();
        assert_eq!(
            scope.config_home,
            PathBuf::from("/Users/j2/.local/state/abds-owl/oc-amaya/config")
        );
        assert_eq!(
            scope.oidc_token_path(),
            PathBuf::from(
                "/Users/j2/.local/state/abds-owl/oc-amaya/config/openshell/gateways/owl/oidc_token.json"
            )
        );
    }

    #[test]
    fn xdg_state_home_wins_over_home() {
        let scope = Scope::resolve(
            "bruno",
            env(&[("HOME", "/Users/j2"), ("XDG_STATE_HOME", "/state")]),
        )
        .unwrap();
        assert_eq!(
            scope.config_home,
            PathBuf::from("/state/abds-owl/oc-bruno/config")
        );
    }

    #[test]
    fn owl_persona_root_wins_over_both() {
        let scope = Scope::resolve(
            "admin",
            env(&[
                ("HOME", "/Users/j2"),
                ("XDG_STATE_HOME", "/state"),
                ("OWL_PERSONA_ROOT", "/tmp/scene"),
            ]),
        )
        .unwrap();
        assert_eq!(
            scope.config_home,
            PathBuf::from("/tmp/scene/oc-admin/config")
        );
    }

    #[test]
    fn two_personas_resolve_to_different_scopes_in_one_process() {
        // The whole reason this is a value and not `XDG_CONFIG_HOME`.
        let lookup = env(&[("OWL_PERSONA_ROOT", "/tmp/scene")]);
        let amaya = Scope::resolve("amaya", &lookup).unwrap();
        let bruno = Scope::resolve("bruno", &lookup).unwrap();
        assert_ne!(amaya.config_home, bruno.config_home);
        assert_ne!(amaya.persona.sandbox, bruno.persona.sandbox);
    }

    #[test]
    fn an_empty_variable_is_not_a_value() {
        // `export OWL_PERSONA_ROOT=` in a shell leaves it set and empty;
        // taking that literally would root the scene at "/oc-amaya".
        let scope = Scope::resolve(
            "amaya",
            env(&[("OWL_PERSONA_ROOT", "  "), ("HOME", "/Users/j2")]),
        )
        .unwrap();
        assert_eq!(
            scope.config_home,
            PathBuf::from("/Users/j2/.local/state/abds-owl/oc-amaya/config")
        );
    }

    #[test]
    fn no_environment_at_all_is_an_error_not_a_relative_path() {
        assert!(Scope::resolve("amaya", |_| None).is_err());
    }
}
