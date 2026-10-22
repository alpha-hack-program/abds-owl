//! Persistence.
//!
//! One Postgres instance, one schema per server, cross-reads through read-only
//! views (see `migrations/`). `RecordKind` is the single place that says which
//! schema owns what, so the Rust side and the SQL side cannot drift.
//!
//! Two backends implement the same surface: `MemStore` for tests and local
//! runs, `PgStore` for a deployment. They are an enum rather than a trait
//! object because async trait objects buy nothing here and cost a lot of
//! boxing.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::authz::{Claims, Outcome};
use crate::time::{ClockState, ScenarioTime};

/// Everything OWL writes, and the schema-qualified table that owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RecordKind {
    /// Sensor reports the player has released, `store = fusion`.
    SensorEvent,
    /// Fused tracks the player has released.
    Track,
    /// Compartmented reports the player routed to J2 only (`store = j2`).
    RestrictedEvent,
    Alert,
    Assessment,
    Coa,
    Order,
    ResupplyDraft,
    FireRequest,
}

impl RecordKind {
    /// `schema.table`. The owning schema is the server that writes it.
    pub fn table(self) -> &'static str {
        match self {
            Self::SensorEvent => "fusion.sensor_events",
            Self::Track => "fusion.tracks",
            Self::RestrictedEvent => "j2.restricted_events",
            Self::Assessment => "j2.assessments",
            Self::Alert => "j3.alerts",
            Self::Coa => "j3.coas",
            Self::Order => "j3.orders",
            Self::ResupplyDraft => "j4.resupply_drafts",
            Self::FireRequest => "fires.fire_requests",
        }
    }

    /// Prefix for generated identifiers, e.g. `ALR-0007`.
    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::SensorEvent | Self::RestrictedEvent => "E",
            Self::Track => "T",
            Self::Alert => "ALR",
            Self::Assessment => "ASMT",
            Self::Coa => "COA",
            Self::Order => "ORD",
            Self::ResupplyDraft => "RSP",
            Self::FireRequest => "FR",
        }
    }

    pub const ALL: [Self; 9] = [
        Self::SensorEvent,
        Self::Track,
        Self::RestrictedEvent,
        Self::Alert,
        Self::Assessment,
        Self::Coa,
        Self::Order,
        Self::ResupplyDraft,
        Self::FireRequest,
    ];
}

/// A stored record. `unit` and `scenario_time` are lifted out of the body so
/// scope filtering and age checks do not have to parse JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub kind: RecordKind,
    pub id: String,
    pub unit: Option<String>,
    pub scenario_time: ScenarioTime,
    pub body: serde_json::Value,
}

/// A stored tool result, the anchor for every citation (section 6.5).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResultRow {
    pub result_id: Uuid,
    pub tool: String,
    pub caller_sub: String,
    pub scenario_time: ScenarioTime,
    pub payload_hash: String,
    pub payload: serde_json::Value,
    /// Compartments of the records this result contained. Drives the leak rule
    /// in `publish_assessment`.
    #[serde(default)]
    pub compartments: BTreeSet<String>,
    /// Identifiers that must not survive into a sanitized derivative.
    #[serde(default)]
    pub restricted_identifiers: BTreeSet<String>,
}

/// One row of the audit trail (section 6.6). Written for every call, allowed
/// or denied.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRow {
    pub id: Uuid,
    pub wall_time: String,
    pub scenario_time: ScenarioTime,
    pub sub: String,
    pub azp: Option<String>,
    pub act: Option<serde_json::Value>,
    pub roles: String,
    pub tool: String,
    pub args_hash: String,
    pub outcome: Outcome,
    pub reason: Option<String>,
}

impl AuditRow {
    pub fn new(
        claims: &Claims,
        tool: &str,
        args: &serde_json::Value,
        scenario_time: ScenarioTime,
        outcome: Outcome,
        reason: Option<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            wall_time: chrono::Utc::now().to_rfc3339(),
            scenario_time,
            sub: claims.sub.clone(),
            azp: claims.azp.clone(),
            act: claims.act.clone(),
            roles: claims.audit_roles(),
            tool: tool.to_string(),
            args_hash: hash_json(args),
            outcome,
            reason,
        }
    }
}

/// SHA-256 of a canonical rendering. Arguments and payloads are hashed rather
/// than stored in the audit trail so a denied call cannot smuggle its own
/// argument text into a log a lower-cleared reader can see.
pub fn hash_json(value: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(canonical_json(value).as_bytes());
    hex::encode(h.finalize())
}

/// Serialise with object keys sorted, so the same logical payload always
/// hashes the same.
pub fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<_, _> = map.iter().collect();
            let inner: Vec<String> = sorted
                .iter()
                .map(|(k, v)| format!("{}:{}", serde_json::Value::String((*k).clone()), canonical_json(v)))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        serde_json::Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        other => other.to_string(),
    }
}

/// The state the player owns and the servers read.
#[derive(Debug, Clone, Default)]
struct MemState {
    clock: Option<ClockState>,
    /// Wall-clock instant `clock` was set, for `now()`.
    clock_set_at: Option<std::time::Instant>,
    /// Which run this is. Survives `reset`, and only goes up.
    run_id: u64,
    switches: BTreeSet<String>,
    /// Staged sensor reports, by event id. Survives `reset`.
    inbox: BTreeMap<String, crate::ingest::SensorMessage>,
    records: BTreeMap<(RecordKind, String), Record>,
    sequences: BTreeMap<RecordKind, u64>,
    tool_results: BTreeMap<Uuid, ToolResultRow>,
    audit: Vec<AuditRow>,
}

/// In-memory backend: the whole scene fits in a few kilobytes, so tests and a
/// `--store=memory` local run need no database at all.
#[derive(Debug, Clone, Default)]
pub struct MemStore {
    state: Arc<Mutex<MemState>>,
}

impl MemStore {
    pub fn new() -> Self {
        Self::default()
    }
}

/// The storage backend in use.
#[derive(Debug, Clone)]
pub enum Store {
    Mem(MemStore),
    #[cfg(feature = "postgres")]
    Pg(crate::pg::PgStore),
}

impl Default for Store {
    fn default() -> Self {
        Self::memory()
    }
}

impl Store {
    pub fn memory() -> Self {
        Self::Mem(MemStore::new())
    }

    pub async fn clock(&self) -> anyhow::Result<ClockState> {
        match self {
            Self::Mem(m) => {
                let s = m.state.lock().expect("store mutex");
                Ok(s.clock.unwrap_or_else(|| ClockState::at(ScenarioTime::from_hms(5, 12, 0))))
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.clock().await,
        }
    }

    /// Scenario time now: the stored clock advanced by the wall time since it
    /// was last set. Never `SystemTime::now()` directly — a server that read
    /// wall time would drift away from the player.
    pub async fn now(&self) -> anyhow::Result<ScenarioTime> {
        match self {
            Self::Mem(m) => {
                let s = m.state.lock().expect("store mutex");
                let clock = s
                    .clock
                    .unwrap_or_else(|| ClockState::at(ScenarioTime::from_hms(5, 12, 0)));
                let elapsed = s
                    .clock_set_at
                    .map(|t| t.elapsed().as_secs_f64())
                    .unwrap_or(0.0);
                Ok(clock.now(elapsed))
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.now().await,
        }
    }

    pub async fn set_clock(&self, clock: ClockState) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                let mut s = m.state.lock().expect("store mutex");
                s.clock = Some(clock);
                s.clock_set_at = Some(std::time::Instant::now());
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.set_clock(clock).await,
        }
    }

    /// Freeze the clock at `t`. What every test does first.
    pub async fn set_time(&self, t: ScenarioTime) -> anyhow::Result<()> {
        self.set_clock(ClockState::at(t)).await
    }

    /// Which run this is: 1 for the first, bumped by every `reset`.
    ///
    /// Exists for a sensor feed publishing into the scene. After a reset the
    /// clock reads 05:12Z paused — exactly what it reads before the scene has
    /// ever started — so there is nothing else a generator could watch to
    /// learn it should rewind and republish.
    pub async fn run_id(&self) -> anyhow::Result<u64> {
        match self {
            Self::Mem(m) => Ok(m.state.lock().expect("store mutex").run_id.max(1)),
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.run_id().await,
        }
    }

    pub async fn switches(&self) -> anyhow::Result<BTreeSet<String>> {
        match self {
            Self::Mem(m) => Ok(m.state.lock().expect("store mutex").switches.clone()),
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.switches().await,
        }
    }

    pub async fn set_switch(&self, name: &str, on: bool) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                let mut s = m.state.lock().expect("store mutex");
                if on {
                    s.switches.insert(name.to_string());
                } else {
                    s.switches.remove(name);
                }
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.set_switch(name, on).await,
        }
    }

    /// Stage a sensor report from the feed. Upsert on the event id, so a
    /// QoS-1 redelivery or a restarted generator republishing the whole
    /// script is a no-op rather than a duplicate.
    pub async fn put_inbox(&self, message: &crate::ingest::SensorMessage) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                m.state
                    .lock()
                    .expect("store mutex")
                    .inbox
                    .insert(message.id().to_string(), message.clone());
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.put_inbox(message).await,
        }
    }

    /// Remove one staged message from the inbox. For purging an on-demand
    /// sighting on reset: it is an operator's improvisation, not part of the
    /// authored script, and must not survive into the next run just because
    /// `reset` otherwise keeps the inbox. See `ingest::clear_on_demand`.
    pub async fn delete_inbox(&self, event_id: &str) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                m.state.lock().expect("store mutex").inbox.remove(event_id);
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.delete_inbox(event_id).await,
        }
    }

    /// Everything staged, by event id.
    pub async fn list_inbox(&self) -> anyhow::Result<Vec<crate::ingest::SensorMessage>> {
        match self {
            Self::Mem(m) => Ok(m
                .state
                .lock()
                .expect("store mutex")
                .inbox
                .values()
                .cloned()
                .collect()),
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.list_inbox().await,
        }
    }

    pub async fn put_record(&self, record: Record) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                let mut s = m.state.lock().expect("store mutex");
                s.records.insert((record.kind, record.id.clone()), record);
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.put_record(record).await,
        }
    }

    pub async fn get_record(&self, kind: RecordKind, id: &str) -> anyhow::Result<Option<Record>> {
        match self {
            Self::Mem(m) => Ok(m
                .state
                .lock()
                .expect("store mutex")
                .records
                .get(&(kind, id.to_string()))
                .cloned()),
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.get_record(kind, id).await,
        }
    }

    pub async fn list_records(&self, kind: RecordKind) -> anyhow::Result<Vec<Record>> {
        match self {
            Self::Mem(m) => Ok(m
                .state
                .lock()
                .expect("store mutex")
                .records
                .iter()
                .filter(|((k, _), _)| *k == kind)
                .map(|(_, r)| r.clone())
                .collect()),
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.list_records(kind).await,
        }
    }

    pub async fn delete_record(&self, kind: RecordKind, id: &str) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                m.state
                    .lock()
                    .expect("store mutex")
                    .records
                    .remove(&(kind, id.to_string()));
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.delete_record(kind, id).await,
        }
    }

    /// Next id in the `ALR-0007` style, per kind.
    pub async fn next_id(&self, kind: RecordKind) -> anyhow::Result<String> {
        let n = match self {
            Self::Mem(m) => {
                let mut s = m.state.lock().expect("store mutex");
                let counter = s.sequences.entry(kind).or_insert(0);
                *counter += 1;
                *counter
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.next_seq(kind).await?,
        };
        Ok(format!("{}-{n:04}", kind.id_prefix()))
    }

    pub async fn put_tool_result(&self, row: ToolResultRow) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                m.state
                    .lock()
                    .expect("store mutex")
                    .tool_results
                    .insert(row.result_id, row);
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.put_tool_result(row).await,
        }
    }

    pub async fn get_tool_result(&self, id: Uuid) -> anyhow::Result<Option<ToolResultRow>> {
        match self {
            Self::Mem(m) => Ok(m
                .state
                .lock()
                .expect("store mutex")
                .tool_results
                .get(&id)
                .cloned()),
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.get_tool_result(id).await,
        }
    }

    pub async fn put_audit(&self, row: AuditRow) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                m.state.lock().expect("store mutex").audit.push(row);
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.put_audit(row).await,
        }
    }

    /// Most recent first.
    pub async fn list_audit(&self, limit: i64) -> anyhow::Result<Vec<AuditRow>> {
        match self {
            Self::Mem(m) => {
                let s = m.state.lock().expect("store mutex");
                Ok(s.audit
                    .iter()
                    .rev()
                    .take(limit.max(0) as usize)
                    .cloned()
                    .collect())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.list_audit(limit).await,
        }
    }

    /// Wipe everything the player owns. Used by `POST /reset`.
    pub async fn reset(&self) -> anyhow::Result<()> {
        match self {
            Self::Mem(m) => {
                let mut s = m.state.lock().expect("store mutex");
                let next = s.run_id.max(1) + 1;
                // The inbox is what the feed already delivered. Keeping it
                // makes replay after a reset local and instant, rather than
                // something that waits on a generator to notice and
                // republish -- and "press reset, then wait" is not a thing
                // to do on stage.
                let inbox = std::mem::take(&mut s.inbox);
                *s = MemState::default();
                s.run_id = next;
                s.inbox = inbox;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Pg(p) => p.reset().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_is_key_order_independent() {
        let a: serde_json::Value = serde_json::from_str(r#"{"b":1,"a":[2,{"d":3,"c":4}]}"#).unwrap();
        let b: serde_json::Value = serde_json::from_str(r#"{"a":[2,{"c":4,"d":3}],"b":1}"#).unwrap();
        assert_eq!(canonical_json(&a), canonical_json(&b));
        assert_eq!(hash_json(&a), hash_json(&b));
    }

    #[test]
    fn different_payloads_hash_differently() {
        let a = serde_json::json!({"track_ids": ["T-101"]});
        let b = serde_json::json!({"track_ids": ["T-102"]});
        assert_ne!(hash_json(&a), hash_json(&b));
    }

    #[test]
    fn every_record_kind_has_a_distinct_schema_qualified_table() {
        let tables: BTreeSet<_> = RecordKind::ALL.iter().map(|k| k.table()).collect();
        assert_eq!(tables.len(), RecordKind::ALL.len());
        for k in RecordKind::ALL {
            assert!(k.table().contains('.'), "{k:?} must name its schema");
        }
    }

    #[tokio::test]
    async fn reset_bumps_the_run_id_rather_than_clearing_it() {
        // The whole point: `reset` wipes the scene, and a generator can only
        // tell that happened because this one number went up. If it were
        // cleared with everything else it would read 1 again and the feed
        // would never rewind.
        let store = Store::memory();
        assert_eq!(store.run_id().await.unwrap(), 1);
        store.reset().await.unwrap();
        assert_eq!(store.run_id().await.unwrap(), 2);
        store.reset().await.unwrap();
        assert_eq!(store.run_id().await.unwrap(), 3);
    }

    #[tokio::test]
    async fn memstore_round_trips_records_and_ids() {
        let store = Store::memory();
        assert_eq!(store.next_id(RecordKind::Alert).await.unwrap(), "ALR-0001");
        assert_eq!(store.next_id(RecordKind::Alert).await.unwrap(), "ALR-0002");
        // Sequences are per kind.
        assert_eq!(store.next_id(RecordKind::Coa).await.unwrap(), "COA-0001");

        store
            .put_record(Record {
                kind: RecordKind::Alert,
                id: "ALR-0001".into(),
                unit: Some("TF-1".into()),
                scenario_time: ScenarioTime::from_hms(5, 34, 0),
                body: serde_json::json!({"severity": "HIGH"}),
            })
            .await
            .unwrap();
        let got = store
            .get_record(RecordKind::Alert, "ALR-0001")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.body["severity"], "HIGH");
        assert_eq!(store.list_records(RecordKind::Alert).await.unwrap().len(), 1);
        assert!(store.list_records(RecordKind::Coa).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn reset_clears_the_scene() {
        let store = Store::memory();
        store.set_switch("flank", true).await.unwrap();
        store
            .put_record(Record {
                kind: RecordKind::Alert,
                id: "ALR-0001".into(),
                unit: None,
                scenario_time: ScenarioTime::from_hms(5, 34, 0),
                body: serde_json::json!({}),
            })
            .await
            .unwrap();
        store.reset().await.unwrap();
        assert!(store.switches().await.unwrap().is_empty());
        assert!(store.list_records(RecordKind::Alert).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn switches_toggle_both_ways() {
        let store = Store::memory();
        store.set_switch("ddil", true).await.unwrap();
        assert!(store.switches().await.unwrap().contains("ddil"));
        store.set_switch("ddil", false).await.unwrap();
        assert!(!store.switches().await.unwrap().contains("ddil"));
    }
}
