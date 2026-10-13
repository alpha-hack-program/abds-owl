// SPDX-License-Identifier: Apache-2.0

use std::path::PathBuf;

use thiserror::Error;

pub type Result<T> = std::result::Result<T, OwlAppError>;

/// Every failure here names the file or the command that fixes it.
/// "not logged in" with no instruction is what `persona.sh` refuses to
/// print, and this is the same contract in Rust.
#[derive(Debug, Error)]
pub enum OwlAppError {
    #[error("unknown persona '{0}'. The scene has: admin, amaya, bruno, sentinel")]
    UnknownPersona(String),

    #[error(
        "cannot resolve {persona}'s scope: neither OWL_PERSONA_ROOT, XDG_STATE_HOME nor HOME is set"
    )]
    NoPersonaRoot { persona: String },

    #[error(
        "no gateway '{gateway}' in {persona}'s scope ({path}).\nRun: scripts/persona.sh {persona} -- scripts/03-connect-gateway.sh"
    )]
    MissingGateway {
        persona: String,
        gateway: String,
        path: PathBuf,
    },

    #[error(
        "{persona} is not logged in to gateway '{gateway}' ({path} is missing).\nRun: scripts/headless-login.sh"
    )]
    NotLoggedIn {
        persona: String,
        gateway: String,
        path: PathBuf,
    },

    #[error(
        "{persona}'s stored login has no refresh token. Log in again with offline_access: scripts/headless-login.sh"
    )]
    NoRefreshToken { persona: String },

    #[error(
        "gateway '{gateway}' uses auth mode '{mode}'; this app speaks OIDC only (the SDK's transport has no mTLS)"
    )]
    UnsupportedAuthMode { gateway: String, mode: String },

    #[error("cannot rotate {persona}'s access token: {reason}\nIf it has lapsed entirely: scripts/headless-login.sh")]
    TokenRotation { persona: String, reason: String },

    #[error("{path}: {source}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{path} is not valid JSON: {source}")]
    ParseFile {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("OpenShell SDK: {0}")]
    Sdk(#[from] openshell_sdk::SdkError),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
