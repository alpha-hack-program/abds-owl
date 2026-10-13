// SPDX-License-Identifier: Apache-2.0

//! The desktop app's engine: connect to the OpenShell gateway as one of
//! the scene's identities, see what that identity can see, and drive a
//! sandbox.
//!
//! This is `scripts/persona.sh` as a library. The script applies a
//! per-identity XDG scope per invocation because a shell forgets; this
//! crate carries the same scope in a [`Scope`] value because **one
//! process is several people at once**. Amaya drafting an assessment
//! while Bruno signs an order is the demo, not a convenience, and a
//! process-global `XDG_CONFIG_HOME` can only ever be one of them.
//!
//! That is also why nothing here calls `openshell_bootstrap`'s
//! path helpers (`load_gateway_metadata`, `load_oidc_token`, ...): they
//! all resolve from the process environment. We read the same files, in
//! the same on-disk layout, from an explicit directory instead.
//!
//! No UI dependency on purpose -- a frontend (GPUI, TUI, a test) renders
//! from these types.

pub mod agent;
pub mod auth;
pub mod client;
pub mod error;
pub mod exec;
pub mod gateway;
pub mod identity;
pub mod persona;
pub mod scope;

pub use agent::{AgentSettings, AuditorSettings, Harness, Transcript};
pub use auth::{access_token, unix_now};
pub use client::OwlClient;
pub use error::{OwlAppError, Result};
pub use exec::{ExecOutcome, ExecStream, StreamedExecOptions};
pub use gateway::GatewayContext;
pub use identity::Identity;
pub use persona::{Persona, PERSONAS};
pub use scope::Scope;

// Re-exported so a frontend can match on SDK errors and name sandbox
// phases without depending on `openshell-sdk` directly.
pub use openshell_sdk::{SandboxPhase, SandboxRef, SdkError, WorkspaceRef};
