//! Helpers for tests and local runs.
//!
//! Compiled into the library (not just `cfg(test)`) so the integration tests
//! in `tests/` and the scenario player's `--store=memory` mode can use them.

use crate::authz::{Claims, demo_claims};
use crate::engine::{Engine, ServerId};
use crate::error::{ErrorCode, OwlError};
use crate::player::release_due;
use crate::seed::seed;
use crate::store::Store;
use crate::time::ScenarioTime;
use crate::world::World;

/// A store wound to `at` with everything due released, switches applied.
pub async fn store_with(at: &str, switches: &[&str]) -> Store {
    let store = Store::memory();
    for s in switches {
        store.set_switch(s, true).await.expect("set switch");
    }
    store
        .set_time(ScenarioTime::parse(at).expect("valid scenario time"))
        .await
        .expect("set clock");
    release_due(seed(), &store).await.expect("release");
    store
}

pub async fn store_at(at: &str) -> Store {
    store_with(at, &[]).await
}

/// An engine over a store wound to `at`.
pub async fn engine_with(at: &str, switches: &[&str]) -> Engine {
    Engine::new(store_with(at, switches).await)
}

pub async fn engine_at(at: &str) -> Engine {
    engine_with(at, &[]).await
}

pub async fn world_with(at: &str, switches: &[&str]) -> World {
    let store = store_with(at, switches).await;
    World::load(seed(), &store).await.expect("load world")
}

pub async fn world_at(at: &str) -> World {
    world_with(at, &[]).await
}

/// Claims for one of the scene identities. Panics on an unknown name so a
/// typo in a test fails loudly.
pub fn who(name: &str) -> Claims {
    demo_claims(name).unwrap_or_else(|| panic!("no demo identity called {name}"))
}

/// Advance (or rewind) a store's clock and re-run the player.
pub async fn set_time(store: &Store, at: &str) {
    store
        .set_time(ScenarioTime::parse(at).expect("valid scenario time"))
        .await
        .expect("set clock");
    release_due(seed(), store).await.expect("release");
}

/// Call a tool and expect it to succeed.
pub async fn ok(
    engine: &Engine,
    server: ServerId,
    tool: &str,
    args: serde_json::Value,
    claims: &Claims,
) -> serde_json::Value {
    engine
        .call(server, tool, args, claims)
        .await
        .unwrap_or_else(|e| panic!("{}.{tool} should have succeeded: {e}", server.name()))
}

/// Call a tool and expect a specific error code.
pub async fn err(
    engine: &Engine,
    server: ServerId,
    tool: &str,
    args: serde_json::Value,
    claims: &Claims,
    expected: ErrorCode,
) -> OwlError {
    match engine.call(server, tool, args, claims).await {
        Ok(v) => panic!(
            "{}.{tool} should have failed with {} but returned {v}",
            server.name(),
            expected.as_str()
        ),
        Err(e) => {
            assert_eq!(
                e.code,
                expected,
                "{}.{tool} failed with the wrong code: {e}",
                server.name()
            );
            e
        }
    }
}

/// `f64` out of a payload, by JSON pointer.
pub fn num(value: &serde_json::Value, pointer: &str) -> f64 {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_f64)
        .unwrap_or_else(|| panic!("no number at {pointer} in {value:#}"))
}

/// `&str` out of a payload, by JSON pointer.
pub fn text<'a>(value: &'a serde_json::Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| panic!("no string at {pointer} in {value:#}"))
}

/// `[min, max]` out of a payload, by JSON pointer.
pub fn pair(value: &serde_json::Value, pointer: &str) -> [f64; 2] {
    let arr = value
        .pointer(pointer)
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| panic!("no array at {pointer} in {value:#}"));
    assert_eq!(arr.len(), 2, "{pointer} is not a pair in {value:#}");
    [
        arr[0].as_f64().expect("number"),
        arr[1].as_f64().expect("number"),
    ]
}

/// The `result_id` a call returned, for citing it in the next one.
pub fn result_id(value: &serde_json::Value) -> String {
    text(value, "/result_id").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_helpers_produce_the_reference_picture() {
        let w = world_at("05:33Z").await;
        assert_eq!(w.now, ScenarioTime::parse("05:33Z").unwrap());
        assert_eq!(w.tracks.len(), 3);
    }

    #[tokio::test]
    async fn switches_reach_the_world() {
        let w = world_with("05:50Z", &["flank"]).await;
        assert!(w.switch_on("flank"));
        assert!(w.tracks.iter().any(|t| t.id() == "T-104"));
    }

    #[test]
    #[should_panic(expected = "no demo identity called nobody")]
    fn an_unknown_identity_is_a_loud_failure() {
        who("nobody");
    }
}
