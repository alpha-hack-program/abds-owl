//! Tool logic for the six MCP servers.
//!
//! Each module owns its server's tools and nothing else. Shared arithmetic
//! lives in `geometry`, `power` and `ccir`; shared *rules* that two servers
//! need (the fires evaluation `evaluate_coa` calls, the compliance check it
//! runs on every destination) are public functions here rather than
//! server-to-server calls.

pub mod fires;
pub mod fusion;
pub mod j2_intel;
pub mod j3_ops;
pub mod j4_logistics;
pub mod maneuver;
