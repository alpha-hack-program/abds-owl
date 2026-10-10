-- The sensor feed's staging area.
--
-- A report arriving over MQTT is written here and nowhere else. It becomes
-- part of the picture only when `admit_due` finds the scenario clock has
-- reached its `t` -- never on arrival. That indirection is the whole reason
-- a live feed can exist without making the scene depend on broker timing.
--
-- Keyed by event id alone, so a QoS-1 redelivery or a restarted generator
-- republishing the whole script upserts instead of duplicating.
--
-- Not cleared by `PgStore::reset`: the inbox is what the feed already
-- delivered, and keeping it lets a reset replay the scene immediately
-- instead of waiting for a generator to notice and publish again.
CREATE TABLE IF NOT EXISTS shared.ingest_inbox (
    event_id     text        PRIMARY KEY,
    -- Scenario time of the observation, milliseconds since 00:00Z. Admission
    -- compares this with the clock.
    t_ms         bigint      NOT NULL,
    -- The whole SensorMessage, topic and gating switch included.
    message      jsonb       NOT NULL,
    -- Wall instant it arrived. Diagnostics only: nothing in the scene reads
    -- it, and anything that did would reintroduce wall-clock dependence.
    received_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS ingest_inbox_t_idx ON shared.ingest_inbox (t_ms);
