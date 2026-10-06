//! `mcp-j4-logistics`: readiness ratings and supply status.
//!
//! The binary is deliberately empty: every rule lives in `owl-core`, so the
//! six servers cannot drift from one another or from the tests.

use owl_core::{Engine, ServerId, init_tracing, serve, store_from_env};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("mcp-j4-logistics");
    serve::run(ServerId::J4Logistics, Engine::new(store_from_env().await?)).await
}
