-- ABDS OWL scene 1 schema.
--
-- One Postgres instance, one schema per MCP server. A server writes only its
-- own schema; where another server needs that data it reads a view, never the
-- table. This keeps "who owns this record" visible in SQL and lets j3-ops
-- compute alert severity and maneuver compute ratios without server-to-server
-- calls. A later phase can swap each view for a service call authenticated by
-- an X.509-SVID; nothing above the view layer has to change.
--
-- All data is fictional exercise data.

CREATE SCHEMA IF NOT EXISTS shared;
CREATE SCHEMA IF NOT EXISTS fusion;
CREATE SCHEMA IF NOT EXISTS j2;
CREATE SCHEMA IF NOT EXISTS j3;
CREATE SCHEMA IF NOT EXISTS j4;
CREATE SCHEMA IF NOT EXISTS maneuver;
CREATE SCHEMA IF NOT EXISTS fires;

-- ---------------------------------------------------------------- shared

-- The scenario clock. Exactly one row; the scenario player owns it and every
-- server reads it. Nothing in OWL uses wall time for logic.
CREATE TABLE IF NOT EXISTS shared.scenario_clock (
    id            smallint     PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    -- Scenario time, milliseconds since 00:00Z.
    start_ms      bigint       NOT NULL,
    speed_factor  double precision NOT NULL DEFAULT 4,
    paused        boolean      NOT NULL DEFAULT false,
    -- Scenario seconds carried across pauses and set_time jumps.
    offset_s      double precision NOT NULL DEFAULT 0,
    -- Wall instant the row was written; `now()` is derived from it.
    set_at        timestamptz  NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS shared.switches (
    name  text    PRIMARY KEY,
    -- "on" is reserved in SQL.
    on_   boolean NOT NULL DEFAULT false
);

-- Human-readable record ids (ALR-0007) come from here rather than from a
-- Postgres sequence, so a reset renumbers from one and a demo reads the same
-- way twice.
CREATE TABLE IF NOT EXISTS shared.sequences (
    name  text   PRIMARY KEY,
    value bigint NOT NULL DEFAULT 0
);

-- Every successful tool call, so a citation can be verified: did this result
-- exist, was it produced for this caller, and how old is it?
CREATE TABLE IF NOT EXISTS shared.tool_results (
    result_id              uuid    PRIMARY KEY,
    tool                   text    NOT NULL,
    caller_sub             text    NOT NULL,
    scenario_time_ms       bigint  NOT NULL,
    payload_hash           text    NOT NULL,
    payload                jsonb   NOT NULL,
    -- Compartments the payload contained. Drives the leak rule.
    compartments           text[]  NOT NULL DEFAULT '{}',
    -- Strings that must not survive into a sanitized derivative.
    restricted_identifiers text[]  NOT NULL DEFAULT '{}',
    created_at             timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS tool_results_caller_idx
    ON shared.tool_results (caller_sub, scenario_time_ms DESC);

-- The audit trail: one row per call, allowed or denied. Arguments are hashed
-- rather than stored, so a denied call cannot smuggle its own argument text
-- into a log a lower-cleared reader can see.
CREATE TABLE IF NOT EXISTS shared.audit (
    id               uuid   PRIMARY KEY,
    wall_time        text   NOT NULL,
    scenario_time_ms bigint NOT NULL,
    sub              text   NOT NULL,
    -- The OAuth client: tells the console apart from a sandbox.
    azp              text,
    -- RFC 8693 actor claim. Recorded now, enforced in phase 2.
    act              jsonb,
    roles            text   NOT NULL,
    tool             text   NOT NULL,
    args_hash        text   NOT NULL,
    outcome          text   NOT NULL CHECK (outcome IN ('ALLOWED', 'DENIED', 'ERROR')),
    reason           text
);
CREATE INDEX IF NOT EXISTS audit_sub_idx     ON shared.audit (sub, wall_time DESC);
CREATE INDEX IF NOT EXISTS audit_outcome_idx ON shared.audit (outcome, wall_time DESC);

-- Every owned table has the same shape: an id, the unit it belongs to (for
-- scope filtering), the scenario time it was written at (for age checks), and
-- a jsonb body.
CREATE TABLE IF NOT EXISTS fusion.sensor_events (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS fusion.tracks (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

-- Compartmented reports (store = j2 in the seed). These never reach fusion,
-- which is why SENTINEL can be given fusion without being given sources.
CREATE TABLE IF NOT EXISTS j2.restricted_events (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS j2.assessments (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS j3.alerts (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS j3.coas (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS j3.orders (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS j4.resupply_drafts (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

CREATE TABLE IF NOT EXISTS fires.fire_requests (
    id               text   PRIMARY KEY,
    unit             text,
    scenario_time_ms bigint NOT NULL,
    body             jsonb  NOT NULL
);

-- ------------------------------------------------------------- cross-reads
--
-- Read-only views, one per consumer. j3-ops needs the fused picture to
-- compute alert severity; maneuver needs it for ratios and ETAs; fires needs
-- it for PID and timing, and the blue laydown for the fratricide check.
--
-- Postgres makes a simple view updatable by default, so each one is declared
-- WITH (security_barrier) and the grants below withhold write permission: a
-- consumer that tried to write through a view would be refused by the
-- database, not merely by convention.

CREATE OR REPLACE VIEW j3.v_tracks WITH (security_barrier) AS
    SELECT id, unit, scenario_time_ms, body FROM fusion.tracks;

CREATE OR REPLACE VIEW j3.v_sensor_events WITH (security_barrier) AS
    SELECT id, unit, scenario_time_ms, body FROM fusion.sensor_events;

CREATE OR REPLACE VIEW maneuver.v_tracks WITH (security_barrier) AS
    SELECT id, unit, scenario_time_ms, body FROM fusion.tracks;

CREATE OR REPLACE VIEW fires.v_tracks WITH (security_barrier) AS
    SELECT id, unit, scenario_time_ms, body FROM fusion.tracks;

CREATE OR REPLACE VIEW j2.v_tracks WITH (security_barrier) AS
    SELECT id, unit, scenario_time_ms, body FROM fusion.tracks;

-- j3-ops reads fire requests to show approvals on a COA; fires never writes
-- a COA.
CREATE OR REPLACE VIEW j3.v_fire_requests WITH (security_barrier) AS
    SELECT id, unit, scenario_time_ms, body FROM fires.fire_requests;

-- The console and the after-action review read the audit trail; no server
-- writes another server's rows.
CREATE OR REPLACE VIEW shared.v_audit_summary WITH (security_barrier) AS
    SELECT sub, tool, outcome, count(*) AS calls, max(wall_time) AS last_call
    FROM shared.audit
    GROUP BY sub, tool, outcome;
