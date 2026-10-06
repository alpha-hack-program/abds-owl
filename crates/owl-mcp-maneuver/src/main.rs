//! `mcp-maneuver`: movement, combat-power arithmetic and course-of-action evaluation.
//!
//! The binary is deliberately empty: every rule lives in `owl-core`, so the
//! six servers cannot drift from one another or from the tests.

use owl_core::{Engine, ServerId, init_tracing, serve, store_from_env};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("mcp-maneuver");
    serve::run(ServerId::Maneuver, Engine::new(store_from_env().await?)).await
}
