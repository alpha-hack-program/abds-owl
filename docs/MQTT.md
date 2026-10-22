# Sensor data over MQTT

Today nothing generates anything. `seed/scene1-seed.json` authors eight
sensor events, and `release_due` writes each one into the store when the
scenario clock passes its `t`. There is no feed, no broker and no
simulator — which is what makes the scene reproducible, and what this
document proposes to change *without losing that*.

The question this answers is the one on [`TODO.md`](../TODO.md): generate
MQTT data to an endpoint that receives sensor data, with a generator that
follows a script, and rewind meaning replay.

## The invariant it must not break

> Nothing reads wall time. `now()` is the scenario clock the player owns.

Every number the demo quotes — the 1.94 ratio, 104.3 minutes to the
objective, `EXPIRED_INFEASIBLE` at 3.7 minutes — falls out of that. 205
tests assert them. A feed that admitted events on *arrival* time would
make all of it depend on broker scheduling, and the first flaky run would
be unexplainable on stage.

So: **messages carry scenario time, and are admitted on the scenario
clock, not on arrival.**

## Two lanes

They differ in whether MQTT is the *transport* or the *source*.

| | Lane B — transport | Lane C — source |
|---|---|---|
| What publishes | the authored E1–E9 | anything, including real sensors |
| Event ids | known to the seed | unknown |
| `world.rs` | unchanged | must become body-sourced |
| Acceptance values | identical, provably | new scene, new numbers |

Lane B first, and it is not throat-clearing: it builds the broker, the
script, the generator, the inbox, admission and replay. Lane C is then
one change — `world.rs` resolving from the record body instead of the
baked seed — plus a scene to put through it.

**Why `world.rs` is the whole of Lane C.** `World::load` resolves every
field of an event from the `include_str!`-baked seed, keyed by id, and
`filter_map` *silently drops* ids it does not recognise. A real sensor's
report would vanish without an error. That is the one structural
assumption MQTT-as-source has to undo.

## The acceptance criterion for Lane B

Not "messages appear on a topic". This:

> With `OWL_INGEST=mqtt`, the picture at 05:33Z is identical to the
> picture with `OWL_INGEST=seed`.

That makes the transport load-bearing rather than decorative. It also
rules out the lazy version where both `release_due` and the ingest path
write the same records and race each other, idempotently but pointlessly:
with `mqtt`, `release_due` **stops releasing sensor events** and they
arrive only through the broker. Tracks stay seed-released in Lane B.

## The pieces

### 1. Broker

Mosquitto, a Deployment and a Service in `helm/owl`, installed by
`scripts/04`. **No Route.** Nothing outside the cluster may inject sensor
data; that would be a far larger hole than the one `ddil` dramatizes.

### 2. The script, generated from the seed

`owl-sensor-gen --emit-script` walks the seed — baseline events plus
`switch_data.flank` — and writes NDJSON to `seed/scene1-script.ndjson`,
one message per line, ordered by `t`. Checked in, with a test asserting
it round-trips against the seed.

Generated, never hand-written. The seed stays the source of truth, and a
hand-edited script would silently disagree with it the moment either
moved.

### 3. Generator

A Deployment in `owl`, up from the moment the platform is, polling the
player's `/state` at 1 Hz:

```
loop at 1 Hz:
    state = GET /state              # now, run_id
    if state.run_id != my_run_id:   # a reset happened
        rewind cursor; my_run_id = state.run_id
    publish every unsent message with t <= state.now
```

**Deriving the gaps from the clock rather than sleeping them** is what
makes `pause`, `set` and `speed` work for free: at 4× the messages come
four times faster because the clock does, not because anything multiplied
a delay. A `sleep(delta / speed)` generator keeps publishing into a
paused scene, and the scene *starts* paused at 05:12Z.

It never writes the clock. The clock has one writer: the operator,
through `clock.sh`. A second hand on the dial and `pause` stops meaning
anything.

Nothing in the runbook changes. `clock.sh start` is still the one command
that opens the scene.

### 4. Inbox

The player subscribes (it already owns the clock and the store, and has
no Route, so no agent can reach it) and writes **only** to a staging
table — `migrations/0003_ingest_inbox.sql`:

```sql
shared.ingest_inbox(event_id PRIMARY KEY, t_ms, message jsonb, received_at)
```

Upsert on the key, QoS 1. Duplicates are no-ops, which is what makes the
generator restart-safe: one that dies at 05:40 and comes back republishes
everything due in a burst, out of order, and the resulting picture is
identical to the uninterrupted run.

**Keyed by `event_id` alone, not by `(run_id, event_id)`.** Putting the
run in the key would keep every run's copy, and — worse — a reset that
bumped `run_id` would orphan the rows already delivered, so replay would
have to wait for the generator to notice and publish again. `run_id`
informs the *generator*; the inbox does not need it.

`received_at` is diagnostics only. Anything that read it would put wall
time back into the scene.

### 5. Admission

```rust
ingest::admit_due(seed, store)          // the feed's half
player::release_tracks_only(seed, store) // tracks stay authored
ingest::advance(seed, store, ingest)     // what the player actually calls
```

`advance` is the single entry point, so the three places that have to
stay in step — the 500 ms release loop, `POST /clock` and
`POST /switches/{name}` — cannot drift apart.

`admit_due` is deterministic in the same sense `release_due` is: same
inbox and same `now`, same rows. It mirrors `release_due` exactly,
including the part that is easy to forget —

**It must withdraw on rewind.** `release_due` deletes a record whose `t`
is now in the future, so `clock.sh set 05:20Z` gives the picture as it
stood then rather than a partially-rewound one. `admit_due` has to do the
same or `set` backwards breaks under MQTT and not under the seed.

Called from the same three places `release_due` already is — the 500 ms
`release_loop`, and synchronously inside `POST /clock` and
`POST /switches/{name}` so a `set_time` followed by a tool call sees the
right picture.

**The injection switch stays server-side.** The generator publishes the
event as authored, `injection_variant_text` included; the player picks
which text at admission, from its own switch state. Severity is still
computed server-side from track ids. The demo's argument is unchanged —
and it would be quietly destroyed by a generator that decided.

### 6. Reset and rewind

`run_id` on the clock state, bumped by `POST /reset`. The inbox is
**kept**; admission re-runs from 05:12. So rewind needs no generator at
all — and `set 05:20Z`, which keeps the switches on, is the cheap rewind
the guide already uses.

The generator notices `run_id` changed and rewinds its own cursor, so a
`reset` mid-run republishes cleanly.

## Decisions worth recording

**Config, not a seventh switch.** `OWL_INGEST=seed|mqtt`. The demo's
argument is six switches and one clock command; a seventh muddies it, and
anything that adds a step to the runbook is a step that can be forgotten
on stage.

**Correlation stays authored.** `associated_reports` *overlap* — E5, E6
and E7 belong to both T-101 and T-102 — and nearest-neighbour assigns
each measurement to exactly one track. A live correlator would therefore
produce a different, worse picture than the one `scene1-design.md`
deliberately authored. If association should be demonstrated, the honest
version is a read-only `fusion.check_association` that verifies the
authored answer rather than replacing it.

**No high-water mark in the real case.** With real sensors you can never
know you have everything. That is not a gap to paper over: it is exactly
the condition `ddil` exists to dramatize, and the growing uncertainty
circles are the honest answer to it. For Lane B the script is finite, so
the generator can publish one.

## Running it

```bash
OWL_INGEST=mqtt scripts/04-deploy-owl.sh      # broker + generator + player
scripts/persona.sh admin run scripts/clock.sh start
```

Nothing else in the runbook changes. The generator comes up with the
platform, publishes nothing while the clock is paused at 05:12Z, and
starts when the clock does.

To see the script the seed implies, or to regenerate it after editing
the seed:

```bash
cargo run -p owl-sensor-gen -- emit seed/scene1-script.ndjson
```

A test fails if the checked-in copy and the seed disagree.

## State of it

| | |
|---|---|
| `run_id`, `/state`, bumped by `/reset` | done |
| `owl-sensor-gen emit` + `seed/scene1-script.ndjson` | done |
| inbox, `admit_due`, `advance`, migrations 0002–0003 | done |
| generator loop | done |
| Mosquitto + both Deployments in `helm/owl` | done, **never run on a cluster** |
| acceptance: `mqtt` reproduces the seed picture | done, as a test |
| on-demand sightings: seed section, `owl-sighting-console`, Helm | done, **never run on a cluster** |

Proven locally against a real Mosquitto: the player subscribed, the
generator published E1 only while paused at 05:12Z, `set 05:33Z` admitted
E2–E8, winding back to 05:18Z withdrew E3–E8, `reset` bumped `run_id` to
2, the generator rewound, and the replay was identical.

Not yet proven: any of it on a cluster, and `Store::Pg` — the inbox and
the run counter have only ever run against `Store::memory()`. See
[`UNVERIFIED.md`](../UNVERIFIED.md).

## On-demand sightings

A fourth piece, alongside the broker, the script and the generator: a small
console an operator opens during a live demo to trigger one of a handful of
pre-authored vehicles at a position they choose on the map, instead of
running a script or memorising an event id.

It changes neither lane above. `on_demand_events` is a third seed section,
separate from `sensor_events` and `switch_data`: `ingest::script(seed)`
never reads it, so a clock-paced `owl-sensor-gen run` never fires any of it
on its own. Each entry pairs an authored `SensorEvent` with a `TrackSeed` the
same way `switch_data.flank` pairs E9 with T-104 — sensor, intelligence
discipline, classification and track composition are all authored and not
operator-editable. The one thing an operator chooses is *where* a known
vehicle is sighted, never *what* it is: the id still has to be in the seed,
the same invariant Lane B already enforces and this feature does not relax.
That is **Correlation stays authored**, unchanged — see "Decisions worth
recording" above.

`owl-sighting-console` is a fourth MQTT publisher, next to `owl-sensor-gen`
and the player's own subscriber: the same broker, the same wire format
(`ingest::SensorMessage`), the same `topic_for`. It serves a page that lists
the available vehicles, draws the same 40 km map `owl-console` does, and
lets an operator click a position, confirm, and send — which publishes the
chosen vehicle's authored event with only `t` (the scenario clock's current
time, read from `/state`, the same way `owl-sensor-gen` reads it) and `pos`
overridden.

Admission needed one small, bounded extension — not Lane C, which stays out
of scope entirely. A sighting's track has no authored release time to
schedule against: it exists only from the moment an operator sends it, so
`admit_due` admits and withdraws an on-demand vehicle's paired track in
lockstep with its one report, rather than `player::release` scheduling it
against a fixed scenario time the way it schedules T-104. And because a
report's position had always been identical between the seed and the wire
until now — the baseline script *is* the seed — nothing had ever needed to
carry it through admission. Now `admit_due` and `player::release` both carry
a report's `pos` in the record body, and `World::load` takes a position from
the body when one is there, falling back to the seed's otherwise — the same
pattern `released_text` already uses for the `injection` switch. Every other
field still comes from the seed untouched, and a sighting's track
dead-reckons at `speed_kmh: 0.0`, authored, so it never drifts from wherever
the operator put it.

The console is a trusted in-cluster relay, the same architecture
`crates/owl-console` already uses for MCP calls: the browser speaks plain
HTTP to it, and it alone holds the real MQTT connection to
`owl-mosquitto`'s Service — same as `owl-sensor-gen`. The broker's own
exposure is unchanged: still no Route, still nothing outside the cluster can
reach it. The one new externally-reachable thing is the console's own Route,
because a presenter has to be able to open it — same as `owl-console`'s, and
on by default (`sightingConsole.enabled: true`), the same way the ops
console is.

Only meaningful under `OWL_INGEST=mqtt`: a sighting's event sits in the
inbox until something runs `admit_due` over it, and `release_due` (the
`seed` path) never does.

**Bearing and speed are the other thing an operator can choose**, alongside
position, left blank by default. `SensorEvent.heading_deg`/`speed_kmh` were
already optional fields — E5 and E6 use them — so the sighting console
carries whatever the operator typed on the published event, `admit_due`
carries both through to the record body the same way it already carries
`pos`, and `World::load` takes a track's heading and speed from the body
when present, same pattern again. A sighting with neither set dead-reckons
at `0.0`, authored, and sits exactly where it was placed; one with both set
moves like any other track, because by this point it *is* any other track —
nothing downstream branches on where a track's numbers came from.

**A reset drops every on-demand sighting for good.** `Store::reset` keeps
the inbox so the *authored* script replays locally and instantly with no
generator to wait on — but an on-demand sighting is an operator's
improvisation, not part of that script, and the scene resetting to H-hour is
supposed to mean starting over, not quietly replaying whatever was
improvised last time the clock passed that point. `POST /clock`'s reset
handler calls `ingest::clear_on_demand` right after `store.reset()`, which
deletes each on-demand vehicle's inbox entry; the sighting console notices
the same way `owl-sensor-gen` notices a reset — watching `run_id`, since the
clock alone cannot say so — and clears its own "sent this session" log to
match.

## Lane C, when it comes

One change, plus a scene: `World::load` resolving each event from the
record body instead of the baked seed, and `filter_map` becoming
something that complains. Everything else here already works for
unknown ids.
