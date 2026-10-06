//! `mcp-fusion`: the shared picture: sensor reports, fused tracks and blue force tracking.
//!
//! The binary is deliberately empty: every rule lives in `owl-core`, so the
//! six servers cannot drift from one another or from the tests.

use owl_core::{Engine, ServerId, init_tracing, serve, store_from_env};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("mcp-fusion");
    serve::run(ServerId::Fusion, Engine::new(store_from_env().await?)).await
}
