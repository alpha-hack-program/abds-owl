-- The run counter.
--
-- A sensor feed publishing into the scene needs to know that `POST /reset`
-- happened, so it can rewind its own cursor and republish. Nothing else can
-- tell it: after a reset the clock reads 05:12Z paused, which is also what it
-- reads before the scene has ever started.
--
-- Deliberately NOT in `shared` alongside the clock row, and deliberately not
-- cleared by `PgStore::reset`: a counter that reset to the same value after a
-- reset would be invisible to the thing it exists to inform. It only ever goes
-- up, so a generator can compare it with what it last saw and need no other
-- state.
CREATE TABLE IF NOT EXISTS shared.run_marker (
    id      smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    run_id  bigint   NOT NULL DEFAULT 1
);

INSERT INTO shared.run_marker (id, run_id) VALUES (1, 1)
ON CONFLICT (id) DO NOTHING;
