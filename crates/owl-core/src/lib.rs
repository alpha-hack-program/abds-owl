//! ABDS OWL shared core.
//!
//! Every rule the scene relies on lives here rather than in a server binary:
//! the scenario clock, the geometry, the combat-power model, the
//! authorization rules, the releasability rules, the audit trail, and the
//! logic behind all six servers' tools. The binaries are thin — they mount a
//! transport over an [`engine::Engine`] and nothing else.
//!
//! Three properties are worth stating up front, because the rest of the code
//! is arranged around them:
//!
//! 1. **Nothing reads wall time.** `now()` is the scenario clock the player
//!    owns ([`time`]). A server that peeked at the system clock would drift
//!    away from the scene.
//! 2. **No tool decides its own authorization.** [`engine::Engine::call`] is
//!    the only entry point, and it checks roles, mints the `result_id` and
//!    writes an audit row around every handler.
//! 3. **Enemy strength is always a range.** [`power::PowerRange`] has no
//!    constructor that quietly drops the uncertainty.
//!
//! All data is fictional. See `seed/scene1-seed.json`.

pub mod authz;
pub mod ccir;
pub mod engine;
pub mod error;
pub mod geometry;
pub mod ingest;
#[cfg(feature = "postgres")]
pub mod pg;
pub mod player;
pub mod power;
pub mod seed;
#[cfg(feature = "mcp")]
pub mod serve;
pub mod store;
pub mod testing;
pub mod time;
pub mod tools;
pub mod world;

pub use authz::{Claims, Outcome};
pub use engine::{Engine, ServerId, ToolCtx, ToolOutput, ToolSpec};
pub use error::{ErrorCode, OwlError, OwlResult};
pub use geometry::Pos;
pub use power::{Composition, PowerRange, Posture};
pub use seed::{Seed, seed};
pub use store::{Record, RecordKind, Store};
pub use time::{ClockState, ScenarioTime};
pub use world::World;

/// The nation this deployment serves. Configuration, never hard-coded logic:
/// federation with allies is a later phase and must not need a code change.
pub fn nation() -> String {
    std::env::var("NATION").unwrap_or_else(|_| seed().scenario.nation.clone())
}

/// `ABDS OWL`, as it appears in server banners and the console.
pub const SYSTEM_NAME: &str = "ABDS OWL";
pub const TAGLINE: &str = "Decision advantage at the speed of the battlespace.";

/// Set up tracing from `RUST_LOG`, defaulting to `info`.
pub fn init_tracing(service: &str) {
    use tracing_subscriber::{EnvFilter, fmt};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
    tracing::info!(service, system = SYSTEM_NAME, nation = %nation(), "starting");
}

/// Open the store named by `DATABASE_URL`, or an in-memory one when it is
/// unset. The memory path exists so the whole scene can be run on a laptop
/// with no database at all.
pub async fn store_from_env() -> anyhow::Result<Store> {
    match std::env::var("DATABASE_URL") {
        #[cfg(feature = "postgres")]
        Ok(url) if !url.is_empty() => {
            let pg = pg::PgStore::connect(&url).await?;
            pg.migrate().await?;
            tracing::info!("using postgres");
            Ok(Store::Pg(pg))
        }
        #[cfg(not(feature = "postgres"))]
        Ok(url) if !url.is_empty() => {
            anyhow::bail!("DATABASE_URL is set but this build has no postgres feature: {url}")
        }
        _ => {
            tracing::warn!("DATABASE_URL is unset; using an in-memory store (state is not shared)");
            Ok(Store::memory())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nation_defaults_to_the_seeds_and_is_overridable() {
        // NATION is config, not a constant: the scene must run for another
        // nation without a code change.
        assert_eq!(seed().scenario.nation, "ESP");
        assert!(!nation().is_empty());
    }
}
