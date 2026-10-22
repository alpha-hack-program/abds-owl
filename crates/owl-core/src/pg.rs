//! Postgres backend.
//!
//! One instance, one schema per server, cross-reads through the read-only
//! views in `migrations/`. Queries are built at runtime (`sqlx::query`, not
//! `query!`) so the workspace builds without a live database — there is no
//! cluster in CI and `cargo build` must not need one.

use std::collections::BTreeSet;

use sqlx::Row;
use sqlx::AssertSqlSafe;
use sqlx::postgres::{PgPool, PgPoolOptions};
use uuid::Uuid;

use crate::authz::Outcome;
use crate::store::{AuditRow, Record, RecordKind, ToolResultRow};
use crate::time::{ClockState, ScenarioTime};

#[derive(Debug, Clone)]
pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    pub async fn connect(url: &str) -> anyhow::Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(url)
            .await?;
        Ok(Self { pool })
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Apply `migrations/`, baked into the binary.
    pub async fn migrate(&self) -> anyhow::Result<()> {
        sqlx::migrate!("../../migrations").run(&self.pool).await?;
        Ok(())
    }

    pub async fn clock(&self) -> anyhow::Result<ClockState> {
        let row = sqlx::query(
            "SELECT start_ms, speed_factor, paused, offset_s FROM shared.scenario_clock WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some(r) => ClockState {
                start: ScenarioTime::from_millis(r.try_get::<i64, _>("start_ms")?),
                speed_factor: r.try_get("speed_factor")?,
                paused: r.try_get("paused")?,
                offset_s: r.try_get("offset_s")?,
            },
            None => ClockState::at(ScenarioTime::from_hms(5, 12, 0)),
        })
    }

    /// Scenario now, derived in SQL from `set_at` so every server agrees even
    /// when their own wall clocks do not.
    pub async fn now(&self) -> anyhow::Result<ScenarioTime> {
        let row = sqlx::query(
            "SELECT start_ms, speed_factor, paused, offset_s,
                    EXTRACT(EPOCH FROM (now() - set_at))::double precision AS elapsed_s
             FROM shared.scenario_clock WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else {
            return Ok(ScenarioTime::from_hms(5, 12, 0));
        };
        let clock = ClockState {
            start: ScenarioTime::from_millis(r.try_get::<i64, _>("start_ms")?),
            speed_factor: r.try_get("speed_factor")?,
            paused: r.try_get("paused")?,
            offset_s: r.try_get("offset_s")?,
        };
        Ok(clock.now(r.try_get::<f64, _>("elapsed_s").unwrap_or(0.0)))
    }

    pub async fn set_clock(&self, clock: ClockState) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO shared.scenario_clock (id, start_ms, speed_factor, paused, offset_s, set_at)
             VALUES (1, $1, $2, $3, $4, now())
             ON CONFLICT (id) DO UPDATE SET
               start_ms = EXCLUDED.start_ms,
               speed_factor = EXCLUDED.speed_factor,
               paused = EXCLUDED.paused,
               offset_s = EXCLUDED.offset_s,
               set_at = EXCLUDED.set_at",
        )
        .bind(clock.start.millis())
        .bind(clock.speed_factor)
        .bind(clock.paused)
        .bind(clock.offset_s)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Which run this is. Monotonic, bumped by `reset`.
    pub async fn run_id(&self) -> anyhow::Result<u64> {
        let row = sqlx::query("SELECT run_id FROM shared.run_marker WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(match row {
            Some(r) => r.try_get::<i64, _>("run_id")?.max(0) as u64,
            None => 1,
        })
    }

    pub async fn put_inbox(&self, message: &crate::ingest::SensorMessage) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO shared.ingest_inbox (event_id, t_ms, message, received_at)
             VALUES ($1, $2, $3, now())
             ON CONFLICT (event_id) DO UPDATE SET
               t_ms = EXCLUDED.t_ms,
               message = EXCLUDED.message,
               received_at = EXCLUDED.received_at",
        )
        .bind(message.id())
        .bind(message.t.millis())
        .bind(serde_json::to_value(message)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_inbox(&self, event_id: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM shared.ingest_inbox WHERE event_id = $1")
            .bind(event_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list_inbox(&self) -> anyhow::Result<Vec<crate::ingest::SensorMessage>> {
        let rows = sqlx::query("SELECT message FROM shared.ingest_inbox ORDER BY t_ms, event_id")
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| Ok(serde_json::from_value(r.try_get("message")?)?))
            .collect()
    }

    pub async fn switches(&self) -> anyhow::Result<BTreeSet<String>> {
        let rows = sqlx::query("SELECT name FROM shared.switches WHERE on_ IS TRUE")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| r.try_get::<String, _>("name").ok())
            .collect())
    }

    pub async fn set_switch(&self, name: &str, on: bool) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO shared.switches (name, on_) VALUES ($1, $2)
             ON CONFLICT (name) DO UPDATE SET on_ = EXCLUDED.on_",
        )
        .bind(name)
        .bind(on)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn put_record(&self, record: Record) -> anyhow::Result<()> {
        // `table()` is a compile-time constant from `RecordKind`, never
        // caller input, so interpolating it carries no injection risk.
        let sql = format!(
            "INSERT INTO {} (id, unit, scenario_time_ms, body) VALUES ($1, $2, $3, $4)
             ON CONFLICT (id) DO UPDATE SET
               unit = EXCLUDED.unit,
               scenario_time_ms = EXCLUDED.scenario_time_ms,
               body = EXCLUDED.body",
            record.kind.table()
        );
        sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(&record.id)
            .bind(&record.unit)
            .bind(record.scenario_time.millis())
            .bind(&record.body)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn get_record(&self, kind: RecordKind, id: &str) -> anyhow::Result<Option<Record>> {
        let sql = format!(
            "SELECT id, unit, scenario_time_ms, body FROM {} WHERE id = $1",
            kind.table()
        );
        let row = sqlx::query(AssertSqlSafe(sql.as_str())).bind(id).fetch_optional(&self.pool).await?;
        row.map(|r| record_from_row(kind, &r)).transpose()
    }

    pub async fn list_records(&self, kind: RecordKind) -> anyhow::Result<Vec<Record>> {
        let sql = format!(
            "SELECT id, unit, scenario_time_ms, body FROM {} ORDER BY id",
            kind.table()
        );
        let rows = sqlx::query(AssertSqlSafe(sql.as_str())).fetch_all(&self.pool).await?;
        rows.iter().map(|r| record_from_row(kind, r)).collect()
    }

    pub async fn delete_record(&self, kind: RecordKind, id: &str) -> anyhow::Result<()> {
        let sql = format!("DELETE FROM {} WHERE id = $1", kind.table());
        sqlx::query(AssertSqlSafe(sql.as_str())).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn next_seq(&self, kind: RecordKind) -> anyhow::Result<u64> {
        let row = sqlx::query(
            "INSERT INTO shared.sequences (name, value) VALUES ($1, 1)
             ON CONFLICT (name) DO UPDATE SET value = shared.sequences.value + 1
             RETURNING value",
        )
        .bind(kind.table())
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get::<i64, _>("value")? as u64)
    }

    pub async fn put_tool_result(&self, row: ToolResultRow) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO shared.tool_results
               (result_id, tool, caller_sub, scenario_time_ms, payload_hash, payload,
                compartments, restricted_identifiers)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (result_id) DO NOTHING",
        )
        .bind(row.result_id)
        .bind(&row.tool)
        .bind(&row.caller_sub)
        .bind(row.scenario_time.millis())
        .bind(&row.payload_hash)
        .bind(&row.payload)
        .bind(row.compartments.iter().cloned().collect::<Vec<_>>())
        .bind(
            row.restricted_identifiers
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_tool_result(&self, id: Uuid) -> anyhow::Result<Option<ToolResultRow>> {
        let row = sqlx::query(
            "SELECT result_id, tool, caller_sub, scenario_time_ms, payload_hash, payload,
                    compartments, restricted_identifiers
             FROM shared.tool_results WHERE result_id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else { return Ok(None) };
        Ok(Some(ToolResultRow {
            result_id: r.try_get("result_id")?,
            tool: r.try_get("tool")?,
            caller_sub: r.try_get("caller_sub")?,
            scenario_time: ScenarioTime::from_millis(r.try_get::<i64, _>("scenario_time_ms")?),
            payload_hash: r.try_get("payload_hash")?,
            payload: r.try_get("payload")?,
            compartments: r
                .try_get::<Vec<String>, _>("compartments")
                .unwrap_or_default()
                .into_iter()
                .collect(),
            restricted_identifiers: r
                .try_get::<Vec<String>, _>("restricted_identifiers")
                .unwrap_or_default()
                .into_iter()
                .collect(),
        }))
    }

    pub async fn put_audit(&self, row: AuditRow) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO shared.audit
               (id, wall_time, scenario_time_ms, sub, azp, act, roles, tool, args_hash,
                outcome, reason)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(row.id)
        .bind(&row.wall_time)
        .bind(row.scenario_time.millis())
        .bind(&row.sub)
        .bind(&row.azp)
        .bind(&row.act)
        .bind(&row.roles)
        .bind(&row.tool)
        .bind(&row.args_hash)
        .bind(row.outcome.as_str())
        .bind(&row.reason)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_audit(&self, limit: i64) -> anyhow::Result<Vec<AuditRow>> {
        let rows = sqlx::query(
            "SELECT id, wall_time, scenario_time_ms, sub, azp, act, roles, tool, args_hash,
                    outcome, reason
             FROM shared.audit ORDER BY wall_time DESC, id DESC LIMIT $1",
        )
        .bind(limit.max(0))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(AuditRow {
                    id: r.try_get("id")?,
                    wall_time: r.try_get("wall_time")?,
                    scenario_time: ScenarioTime::from_millis(
                        r.try_get::<i64, _>("scenario_time_ms")?,
                    ),
                    sub: r.try_get("sub")?,
                    azp: r.try_get("azp")?,
                    act: r.try_get("act")?,
                    roles: r.try_get("roles")?,
                    tool: r.try_get("tool")?,
                    args_hash: r.try_get("args_hash")?,
                    outcome: match r.try_get::<String, _>("outcome")?.as_str() {
                        "ALLOWED" => Outcome::Allowed,
                        "DENIED" => Outcome::Denied,
                        _ => Outcome::Error,
                    },
                    reason: r.try_get("reason")?,
                })
            })
            .collect()
    }

    /// Clear the scene but keep the audit trail: an after-action review of a
    /// run that was reset is still worth having.
    pub async fn reset(&self) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        for kind in RecordKind::ALL {
            sqlx::query(AssertSqlSafe(format!("DELETE FROM {}", kind.table())))
                .execute(&mut *tx)
                .await?;
        }
        for table in [
            "shared.tool_results",
            "shared.switches",
            "shared.sequences",
            "shared.scenario_clock",
        ] {
            sqlx::query(AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *tx)
                .await?;
        }
        // Up, never cleared. A sensor feed watching for a reset has nothing
        // else to watch: the clock after a reset reads exactly what it read
        // before the scene began.
        sqlx::query(
            "INSERT INTO shared.run_marker (id, run_id) VALUES (1, 2)
             ON CONFLICT (id) DO UPDATE SET run_id = shared.run_marker.run_id + 1",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

fn record_from_row(kind: RecordKind, row: &sqlx::postgres::PgRow) -> anyhow::Result<Record> {
    Ok(Record {
        kind,
        id: row.try_get("id")?,
        unit: row.try_get("unit")?,
        scenario_time: ScenarioTime::from_millis(row.try_get::<i64, _>("scenario_time_ms")?),
        body: row.try_get("body")?,
    })
}
