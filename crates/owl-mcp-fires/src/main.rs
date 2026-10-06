//! `mcp-fires`: fire support evaluation, requests and tier-based approvals.
//!
//! The binary is deliberately empty: every rule lives in `owl-core`, so the
//! six servers cannot drift from one another or from the tests.

use owl_core::{Engine, ServerId, init_tracing, serve, store_from_env};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("mcp-fires");
    serve::run(ServerId::Fires, Engine::new(store_from_env().await?)).await
}
