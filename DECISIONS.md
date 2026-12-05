# Decisions

Choices made while building scene 1 that the build prompt left open, or that
the data forced. Decisions the prompt already settled are not repeated here;
see `docs/BUILD-PROMPT.md` section 2.

---

## 1. Versions and dependencies

| Thing | Version | Why |
|---|---|---|
| **`rmcp`** | **3.5.1** | The official Rust MCP SDK. Features `server` + `transport-streamable-http-server` for the six servers, `client` + `transport-streamable-http-client-reqwest` for the SENTINEL runner and the console proxy. |
| Upstream reused | `alpha-hack-program/openshell-demos` @ **`44b1312c22beec0b62f5fd3925e5d1c746dae556`** | Helm structure, Envoy sidecar, realm shape, script conventions. |
| OpenShell example followed | `NVIDIA/openshell` tag **`v0.1.2`**, `examples/spiffe-token-grant-demo` | The `token_grant` credential shape in `providers/sentinel-spiffe-profile.yaml`. |
| Rust edition | 2024, `rust-version = 1.88` | `rmcp` 3.5.1's own floor. |
| axum / sqlx / tokio | 0.8 / 0.9 / 1 | Current at the time of writing. |

**`sqlx::query`, never `sqlx::query!`.** The macro form checks SQL against a
live database at compile time. There is no cluster in CI and `cargo build`
must not need one, so every query is runtime-checked. The two places that
interpolate a table name wrap it in `AssertSqlSafe`; the value always comes
from `RecordKind::table()`, a compile-time constant, never from caller input.

---

## 2. Architecture

### 2.1 Everything lives in `owl-core`, including the MCP transport

The prompt lists nine crates and describes `owl-core` as "shared types,
clock, geometry, power model, authz, releasability, audit, tool results". It
also holds the tool logic of all six servers and the rmcp adapter, behind the
`mcp` feature.

The alternative was a tenth crate for the transport, or six servers each
implementing their own tools. Both let the servers drift from one another and
from the tests. As built, each server binary is nine lines, and there is
exactly one place where a tool can be written.

### 2.2 One `Store` enum, two backends

`store::Store` is an enum over `MemStore` and `PgStore`, not a trait object.
Async trait objects would need boxing for no benefit at two implementations.

The in-memory backend exists because the acceptance tests had to be runnable.
There is no Docker and no Postgres on the machine this was built on, so
testcontainers was not an option. `MemStore` lets all 195 tests exercise the
real dispatch path — authorization, result ids, audit rows and all — with no
database. `PgStore` is the deployment path and is **untested**; see
`UNVERIFIED.md`.

### 2.3 Schema per server, cross-reads through views

As the prompt specifies. `RecordKind::table()` is the single place that maps
a record kind to `schema.table`, so the Rust side and `migrations/` cannot
drift. The views are declared `WITH (security_barrier)` and the comment in
the migration says what a later phase would replace them with (a service
call authenticated by an X.509-SVID).

### 2.4 The app re-checks the `mcp-<server>-user` role Envoy already checked

Deliberate duplication. Envoy is the real enforcement point, but re-checking
in the app keeps the rule testable without an Envoy in front, and a server
somehow reached directly still refuses. Signature verification is **not**
duplicated: Envoy does that, and the app only decodes, exactly as upstream.

---

## 3. Rules the seed forced

These are places where the acceptance values in section 11 only come out
right under one reading of the prompt. Each is load-bearing.

### 3.1 Infantry does not set the pace of a mounted move

Section 6.2 says movement time uses "the cross-country speed of the slowest
class moved". The seed gives Infantry a `dismounted` speed of 4 km/h and no
cross-country speed at all; Class M has 25.

Both COA 1 (moving 2× M) and COA 2 (withdrawing all of Company A, which
includes 60 infantry) are expected to take **33.3 minutes**, which is
7.63 km ÷ 25 km/h + 15. At 4 km/h the withdrawal would take two hours.

**Rule:** the pace is set by the slowest class that has a cross-country
speed. A class without one is carried, not driven. This matches the seed's
own note on T-103 — "mounted in T-102 for movement" — and it means a
dismount-only element cannot self-deploy at all, which `time_distance`
reports as an error rather than silently inventing a speed.

### 3.2 PID at a target area covers the formation, not each track

Section 7.6 says the tracks expected at a TAI "must all be
`CONFIRMED_HOSTILE`". T-103 is `PROBABLE_HOSTILE`, and all three tracks are
on a heading that passes through both TAI-1 and TAI-2. Read literally, both
target areas would return `ROE_VIOLATION`.

Section 11 says otherwise: TAI-1 fails on **timing** (`INFEASIBLE`, tier 3,
40–55 min needed against a 12.4 min arrival) and TAI-2 is **feasible**. So
the prompt contradicts itself, and section 11 is the testable contract.

**Rule:** every arriving track must be `CONFIRMED_HOSTILE`, *or* be moving
within 1 km of a confirmed track — part of the same identified formation.
T-103 sits 0.28 km from T-101 and T-102 and is the dismounts those IFVs are
carrying. A track arriving on its own without PID still fails. The payload
reports `pid_confirmed_track_ids` and `pid_covered_track_ids` separately, so
the distinction is visible rather than buried.

This is deliberately *weaker* than `assess_threat`'s `pid_ok_for_engagement`,
which is a strict "every track confirmed" and returns `false` for the same
three tracks. The two ask different questions: one is "is this whole set
identified", the other is "is the thing arriving at this grid square
identified". Both are in the payload.

The effect estimate still covers **all** arriving tracks, including the
carried dismounts: 51 × [0.65, 0.80] = [33.15, 40.8], as section 11 requires.

### 3.3 Time needed is the time to reposition the force

COA 2 withdraws Company A (33.3 min) and displaces the radar (45 min), and
section 11 expects `time_needed` of **33.3**, with the radar noted
separately ("radar alone: 05:59").

**Rule:** `time_needed_min` is the longest `move`/`withdraw` in the COA — the
time to get the force where the plan wants it. `displace` and `fires` run on
their own clocks and appear per action, each with its own
`latest_decision_time`. A COA with no repositioning at all falls back to the
longest action of any kind. `latest_decision_time` for the COA as a whole is
always the **earliest** deadline across every action.

### 3.4 An HVA is covered by whoever holds the battle position nearest it

Section 11 expects BR-7 left with **22.5** after COA 1 — Company B's
remainder (15 nominal × C1 × prepared 1.5), and nothing else. Company B sits
1.5 km from BR-7 and the reserve sits 2.24 km from it, so a proximity radius
*could* separate them — but any threshold between those two numbers is one
picked to fit the answer, and it would break the moment a unit moved.

**Rule:** only elements holding a **battle position** cover an HVA, and each
covers the HVA nearest its battle position. Company B holds BP-2, whose
nearest HVA is BR-7 → 22.5. Company A holds BP-1, nearest ADR-2. RES-1 holds
no battle position and is counted as uncommitted. This also behaves correctly
under COA 2: Company A withdraws *to* BP-2, so the bridge ends up with 84.0
and the radar with nothing, which is what the design document describes.

### 3.5 Ratios after fires are reported separately

Section 11 expects COA 1 alone to give **0.80 [0.73, 0.88]** and COA 1 +
fires at TAI-2 to give **0.52–0.64**. These are different quantities: the
first carries the enemy's count uncertainty, the second carries the
attrition range applied to the nominal.

Rather than overload one field, `evaluate_coa` returns
`ratio_at_decisive_position` (always, nominal + range from count uncertainty)
and `ratio_at_decisive_position_after_fires` (only when the COA includes a
fires action, as `[low, high]` from the attrition range). Both are shown;
neither is silently substituted for the other.

### 3.6 An alert may name more tracks than triggered its CCIR

CCIR-1 is "Class M + Class B count ≥ 3 **in one track**", which matches T-101
and T-102 but not the dismount track T-103. Section 11 expects the CCIR-1
alert to carry ratio **1.94**, which is 51 ÷ 26.25 — all three tracks.

**Rule:** at least one named track must actually trigger the CCIR; the rest
may name the force it travels with. Severity is then computed over exactly
the set named. Naming only the armour is allowed and gives 1.75, which is
also correct — it is a different question.

### 3.7 CCIR-3 is reported, not alerted

CCIR-3 is an FFIR: "any TF-1 company below readiness C2". Company A is C3, so
it matches from the first tick. But it names no track, and `raise_alert` is a
track-referencing tool whose whole severity rule is computed from tracks.

**Rule:** the matcher implements CCIR-3 (`ccir::ccir_3`) and the SENTINEL
runner logs it as a readiness condition each tick, but does not raise an
alert for it. The staff see the same fact through
`get_combat_power_summary`, which flags `below_c2` per company. An FFIR that
fired a HIGH-severity alert on a track-less condition would be noise of
exactly the kind the pre-filter exists to prevent.

---

## 3b. Reuse from upstream

The build prompt says to keep the architecture of
`alpha-hack-program/openshell-demos` demo `demos/keycloak-oidc` and to keep
its operational lessons rather than re-learn them. The first pass of this
build reused the *patterns* (chart structure, Envoy sidecar, realm shape,
script conventions) but skipped the platform bring-up entirely, assuming
Keycloak and OpenShell already existed. That was wrong: this is a demo
project, not a Rust project, and a demo that cannot be deployed proves
nothing.

What is reused now, and what it bought:

| From upstream | Here | Why it matters |
|---|---|---|
| `demos/base/scripts/01`, `02`, `03` and `demos/keycloak-oidc/scripts/02` | `scripts/02-install-openshell.sh`, `03-connect-gateway.sh` | The gateway was simply missing. Nothing could have run. |
| `demos/keycloak-oidc/helm/values.yaml` | `helm/openshell/values-oidc.yaml` | Carries `server.oidc` **and** `providerTokenGrants.spiffe`, which is the actual mechanism behind SENTINEL's SVID exchange. Missing it made `docs/SPIFFE.md` describe something nothing enabled. |
| `helm/values-certmanager.yaml` | `helm/openshell/values-oidc-certmanager.yaml` | The better TLS path on a cluster that has the operator. |
| README step 1b | `keycloak/keycloak-instance.yaml`, `scripts/01-deploy-keycloak.sh` | `rhbk-operator`, not the community operator. Plus the H2-storage warning, which is a real hazard. |
| `scripts/03-onboard-user.sh` | `scripts/05-onboard-human.sh` | **The per-workspace rule** (below), and the real `provider refresh configure/rotate` shape. |
| `scripts/15-provision-claude-sandbox.sh` | `scripts/05`, `08`, `lib-owl.sh` | Policy at creation time, the `__OWL_ACCESS_TOKEN__` placeholder, and the retry around the post-create cold-connection race. |
| `images/claude-sandbox/Containerfile` | `images/staff-sandbox/`, `images/sentinel-sandbox/` | The `chmod -R a+rX /sandbox` that OpenShift requires. Without it no sandbox ever reaches Ready. |
| `.env.example` | `.env.example` | Same variable names, so an operator who knows that demo can read this one. |

### 3b.1 One workspace per identity

The worst thing the first pass got wrong. It put every identity in a single
`owl` workspace.

Upstream's `03-onboard-user.sh` says, from live verification: *"Each user
MUST get their own workspace. Workspace membership is not scoped to 'your
own sandboxes' — a 'user'-role member of a workspace can see and act on
every sandbox in that workspace."*

In OWL that is not a tenancy nicety, it dismantles the entire scene. Amaya
and Bruno in one workspace means Amaya can `exec` into Bruno's sandbox and run as
Bruno — and Bruno holds `order-signer` and `fire-requester`. The `overreach`
switch would have been a lie: `sign_order` would still refuse *Amaya's*
token, while Amaya could trivially obtain *Bruno's*.

Every identity now gets its own workspace: `amaya`, `bruno`, `sentinel`.
`scripts/lib-owl.sh` documents why at the top, where someone adding a
fourth identity will see it.

### 3b.2 The bearer token is explicit in the MCP config

The first pass claimed the OpenShell provider injected the `Authorization`
header transparently on egress, and shipped an `agents/sentinel/mcp.json`
with no header at all.

That is not how it works. Upstream writes
`"Authorization": "Bearer __USER_ACCESS_TOKEN__"` into the MCP config at
sandbox creation, then substitutes the real value *inside* the sandbox from
the environment variable the provider sets — because the token does not
exist until the provider is attached, and relaying it out of the sandbox and
back has been observed to silently return empty.

OWL now does the same with `__OWL_ACCESS_TOKEN__`, including upstream's
three-attempt retry: a `sandbox exec` straight after `sandbox create` can
silently no-op on a cold connection, and neither command has a `--wait`.

### 3b.3 `openshell-user` was missing from the realm

OpenShell's OIDC config maps `userRole` onto a realm role. The first pass
never defined `openshell-user`, so no human could have reached the gateway
at all.

It is defined now and granted only to Amaya and Bruno — the two who get a
sandbox. Celia and `diego` decide from the console, which authenticates against
Keycloak directly and never touches OpenShell, so they get no platform
access. `openshell-admin` holds platform access and nothing operational;
`tests/realm.rs` asserts it cannot reach any of the six servers.

### 3b.4 Both agent harnesses, not one

The session auditor was first ported with upstream's Codex transcript
parser removed, on the reasoning that OWL runs Claude Code and a parser
nothing exercises is a thing to be quietly wrong.

That was a judgement made in advance of any evidence, and it was reversed:
Codex has been observed to run faster, and which harness to keep is a
comparison for a real cluster. Both are supported now, and
`UNVERIFIED.md` says plainly that neither has been run.

The cost of keeping both is small, because the split is clean. One auditor
binary serves both -- they send the same hook stdin fields, and it picks a
transcript parser from the path shape. The policy chart gained an `agent`
dimension (`claude-code` | `codex`) independent of the existing OWL
`role` (`sentinel` | `staff`), since either harness can run either role.
`recipe` was renamed to `role` in the same change: upstream uses `recipe`
to mean the harness, so having it mean something else in OWL was a trap
for anyone arriving from that demo.

### 3b.5 The agents had no LLM credential

Found while restoring Codex. The first pass created exactly one provider
per human -- `owl-user-scoped`, holding their OWL access token -- and
nothing supplying a model credential. Every sandbox would have started
with an agent that had nothing to talk to.

`providers/byo-claude-profile.yaml` and `byo-codex-profile.yaml` fix it,
as a **second** provider rather than extra credentials on the first. That
split is worth keeping: one answers "which model may this sandbox reach",
the other "whose authority does it carry into OWL". Different questions
with different blast radii -- and OpenShell refuses to attach two
providers that claim the same credential env key anyway, which is why the
auditor's own credentials are `AUDITOR_`-prefixed.

---

## 4. Security decisions not in the prompt

### 4.1 An approver cannot decide their own fire request

Section 5 grants Celia `commander` + `fires-approver-tier-1-2`. The
`commander` composite includes `fire-requester`. So as specified, a division
commander can request a tier-1 fire mission and approve it herself.

The role grants are exactly what the prompt dictates, so they are unchanged.
The control is server-side instead: `approve_fire_request` and
`deny_fire_request` refuse a request whose `requested_by` is the caller. The
realm cannot express this — it is a property of a pair of records, not of a
role. `tests/realm.rs` asserts both halves: that Celia really does hold both
roles, and that the server still stops her.

### 4.2 A sanitized assessment carries no compartment

The leak rule says a sanitized assessment is "readable by the audience". The
first implementation stored the union of its inputs' compartments on the
record, which then locked Bruno out of the very assessment written for him.

A sanitized record now carries `compartments: []` and keeps the provenance in
`derived_from_compartments`, which does not gate reading.
`derived_from_restricted: true` stays, so an after-action review can still
tell which judgements came from a source the reader never saw.

### 4.3 Arguments are hashed in the audit trail, never stored

`audit.args_hash` is SHA-256 of a canonical rendering. A denied call that
carried compartmented text in its arguments would otherwise put that text
into a log read by `openshell-admin`, who holds no compartment at all. The
hash still proves two calls were identical, which is what an after-action
review needs.

### 4.4 Unknown tool arguments are refused, not ignored

Every tool declares its fields and rejects anything else. `raise_alert` is
the reason: the field a model is most likely to invent is `recommendations`,
and ROE-6.1 forbids it. Silently dropping it would leave the model believing
it had recommended something. The refusal names the field.

### 4.5 The agent cannot read its own SVID

`policies/templates/policy.yaml` denies `/run/spiffe` and `/run/spire` for
the `sentinel` recipe. The sandbox supervisor mints the token; the agent
process must never be able to lift its own workload credential and replay it
from somewhere unattested. Without this the "no static secret" argument is
only half true.

### 4.6 The console holds no authority of its own

It is a public OIDC client using the authorization code flow with PKCE, and
it forwards the logged-in human's token unchanged. The session cookie **is**
the access token — demo-grade, stated in the README; a real deployment would
keep a server-side session and hand the browser an opaque id.

---

## 5. Smaller choices

- **Scenario time is milliseconds since midnight**, serialised as `HH:MMZ`.
  Floating-point minutes would make `floor_to_minute` a coin flip at a
  boundary, and every deadline in this scene is floored.
- **`now()` is derived in SQL** from the clock row's `set_at`, so six servers
  on six nodes agree even when their own clocks do not.
- **The seed is baked in** with `include_str!`. A server that needed a file
  mounted could start against the wrong scenario.
- **Release is idempotent and reversible.** Winding the clock backwards
  un-releases what has not happened yet, so `clock.sh set 05:20Z` gives the
  picture as it stood then, not a partially-rewound one.
- **The SSE feed lives on `mcp-fusion` and is not an MCP tool.** MCP is
  request/response; a map needs push. Agents poll or are woken by the runner.
- **A fresh MCP session per SENTINEL poll.** The provider mints
  short-lived tokens; a long-lived session would keep using the one it
  opened with.
- **The MCP gateway is off by default.** Scene 1 works with sandboxes
  reaching the six Services directly, and the gateway is one more thing to
  debug on a demo day. It is now exercised live (2026-10-20) against a
  tenant on the shared gateway the separate `llm-d-guide` repo installs --
  real `tools/call`, real `403`/`200` from the gateway's own
  authorization, per-tool Keycloak roles provisioned by
  `scripts/provision-mcp-gateway-roles.sh`. Still not switched over: the
  `policies` chart's `mcpGatewayHost`, which would stop sandboxes from
  also reaching the six Services directly once the gateway is on. See
  UNVERIFIED.md.
- **Postgres uses `emptyDir`.** Scene state is replayable from the seed, so
  losing it costs a `POST /reset`, not an outage.
- **The realm is called `owl`, not `openshell`** — the one place this
  build knowingly departs from the prompt. Section 5 says to keep
  upstream's realm name "so the scripts keep working", but OWL has its own
  scripts and none of them depend on it, while both realms define the
  clients `openshell-cli` and `openshell-gateway`. Since the two demos are
  run against the same Keycloak, importing one realm over the other
  destroys the first along with every workspace membership and stored
  refresh token. The name is a variable (`KEYCLOAK_REALM`), rendered into
  the realm JSON and every provider profile at deploy time, so it is
  configuration rather than a constant.
- **The cast is `amaya`, `bruno`, `celia`, `diego`**, not the seed's
  `dana`, `bob`, `alice`, `hq`. Separate realms already make the two demos
  technically safe, so this is for the operator: `alice` meaning a private
  banker in one realm and a division commander in another, on one cluster,
  is a confusion worth spending a rename to avoid. OWL takes D-E-F-G of the
  alphabet; the banking demo has A-B-C. `hq` became `diego` as a person,
  while `"approver": "hq"` stays as the *echelon* in the fires tiers --
  those were always two different things sharing a spelling.

## 6. Open: how a remote approver actually approves

Not decided. Written down because the question has a good answer and the
scene currently ducks it.

Celia and Diego hold **no `openshell-user` role**. They are not OpenShell
users at all: they authenticate straight to Keycloak through the
`owl-console` public client, have no workspace and no sandbox. That is
deliberate, and it is also a statement about geography. Bruno and Amaya
are forward, next to the compute -- a truck with a small OpenShift in
it. Celia and Diego are rear, on whatever link they have.

That split is why the GPUI app takes Bruno and the operator controls
while approval stays in the browser. The app authenticates through
`openshell-sdk`, which works only for identities the gateway knows; it
cannot authenticate someone who deliberately has no OpenShell identity.
Two surfaces, and the echelon boundary is visible on screen rather than
being a role-switch inside one window.

### The problem that leaves

A rear approver on a thin link is the normal case, not the exception.
Real practice has four answers and only the first is the one people
picture:

1. **Voice over the net.** Request goes up, authority comes back
   verbally, somebody logs it.
2. **Delegated authority, granted in advance** -- this target set, this
   box, up to this collateral tier, for this window. The main answer to
   latency: you do not ask at the moment of need, you were already
   cleared.
3. **Pre-cleared targets**, worked through in planning, so execution
   confirms that conditions still hold rather than seeking fresh
   approval.
4. **Procedural control when positive control fails** -- no-fire areas,
   restricted-fire areas, a coordination line. Geometry and rule, nobody
   in the loop. This is the DDIL fallback.

### Why a human relay is not acceptable here

If Celia says "approved" on voice and someone forward types it in, the
audit trail records **Bruno** approving. That is exactly the failure
this demo exists to show: the signature says one thing and the authority
came from somewhere else. A human relay launders authority, and OWL
would be demonstrating the problem rather than the control.

So any escape hatch has to carry Celia's authority across the voice
channel explicitly, and land in the trail as hers.

### The shape to build, in order

1. **Browser approval.** What the console does today, and the baseline.
2. **An out-of-band authorization code.** Celia reads a short code aloud;
   Bruno enters it. `approve_fire_request` takes the code, checks it was
   issued to a holder of the role that this CDE tier requires, and the
   audit row records three things rather than one: the **approver**
   (celia, the authority), who **entered** it (bruno, the channel), and
   the **method** (out-of-band). For this to mean anything the code must
   be bound to one `request_id`, short-lived, and single-use -- otherwise
   it is a bearer token Bruno can replay.
3. **Delegation as a first-class, audited act.** Celia delegates tier 1-2
   to Bruno, bounded by TAI and time window. The delegation is itself a
   call carrying her identity, and later approvals say "under delegated
   authority" and name it.

State the limit honestly when demonstrating (2): a code read aloud is a
shared secret over an unauthenticated channel. It proves possession, not
identity. In the real world Celia's *voice* is part of the
authentication, and the code binds that recognition to a specific
request -- it does not replace it.

### Where it belongs in the scene

The `ddil` switch is the natural home. Today it only cuts SENTINEL off
from fusion, and the visible effect is track ages climbing. The sharper
version is losing the link to rear and asking what Bruno is still
allowed to do -- which is the question an audience actually has.

`"approver": "hq"` in the seed is already an echelon rather than a
person, and `evaluate_target_area` derives the approver role from the
CDE tier, so authority is modelled positionally already. Delegation is a
move between echelons, not a special case bolted on.

---

## 7. The 0.1.2 → 0.1.4 upgrade

### Blue/green, not in place

The brief's plan was `helm upgrade` on the `owl` release and recreate
the four Sandbox CRs. We stood up a second namespace instead — `owl-v4`,
its own Keycloak realm, its own chart version — and left `owl` running
0.1.2 untouched.

The deciding argument was rollback. The brief's own rollback (`.env`
back to `0.1.2`, re-run `scripts/02`, re-provision) was **never
tested**, and the brief says so. With blue/green, rollback is "keep
using `owl`", which needs no testing at all. It also makes the
comparison that proves the upgrade possible: both versions answering on
one cluster at the same time.

What it cost: a second postgres, mosquitto, six MCP servers with their
Envoy sidecars, console, scenario player and audit stack. On a lab
cluster that is cheap; on a constrained one it would not be.

What it required, and neither was obvious:

- **`OWL_ENV_FILE`.** `lib-owl.sh` sourced `.env` over the environment,
  so `OPENSHELL_NAMESPACE=owl-v4 scripts/...` silently installed into
  `owl`. The override had to be a file.
- **A namespaced `ClusterSPIFFEID`.** It was called `owl-sentinel`, flat.
  `oc apply` matches on name, so provisioning the second environment
  would have rewritten the first one's selector and killed its SENTINEL
  silently. It was the only hardcoded cluster-scoped name in the repo;
  the chart's RBAC and audit-dashboard's binding were already namespaced.

Both CLIs are kept side by side — 0.1.2 on `PATH`, 0.1.4 under
`~/.local/openshell/0.1.4/bin` — because a CLI a minor version from its
gateway is untested here. There is a prebuilt
`openshell-x86_64-unknown-linux-musl` for 0.1.4; the "build from source"
note in RUN-THE-DEMO is a **macOS** constraint, not a Linux one.

### The two workarounds stay, with different reasons

`FEED_RETRY_MIN`/`next_retry` in `apps/owl-app-router/src/mcp.rs` and
the adaptive `pollInterval` in `crates/owl-console/static/index.html`
both landed to stop an exec budget being drained. That budget no longer
exists — measured, not assumed: 4,100 execs in one 0.1.4 sandbox with
no refusal, where 0.1.2 stopped at exactly 4,096.

They stay anyway, because neither was only about the cap:

- A one-second reconnect loop is a **retry storm** on any version. The
  measured harm was contention, not exhaustion — the operator's clicks
  lost the race to the feed and returned `Could not resolve host` four
  times and then a 502.
- A twelve-execs-a-minute idle window is still twelve execs a minute of
  a sandbox doing nothing useful.

What changed is the comments. The console's comment justified itself
with the **DNS-mapping theory that OPENSHELL-LIMITS.md explicitly
refutes** — "the supervisor stops publishing at about five hundred and
the sandbox is then dead". That was wrong when written and wrong twice
over now. It is rewritten to name itself as the wrong answer rather than
deleted, because it is the obvious thing to think and the next reader
will think it too.


### SPIFFE stays the default, and `ddil` pays for it

SENTINEL authenticates on 0.1.4 with an attested SVID and no static
secret, verified 2026-10-15 in `owl-v4`. Keeping that required putting a
`binaries:` list back into `providers/sentinel-spiffe-profile.yaml`,
because upstream #4171 (v0.1.3) will not bind a credential without one.

That list composes a `_provider_owl_sentinel` group which grants network
authorization and survives `openshell policy set` — so `switch-ddil.sh`,
which edits the base policy, no longer cuts SENTINEL off from
`mcp-fusion`. Observed, not predicted: authorization moved from
`[policy:allow_mcp_fusion]` to `[policy:_provider_owl_sentinel]` the
moment the list came back.

**We chose the credential over the switch**, and the reasoning is that
the switch is a demonstration device while the credential is the system.
A static secret in the most autonomous component is the thing this whole
design exists to avoid; `ddil` is one scripted beat and can be rebuilt.
Bending the authentication path to preserve a test fixture would be the
tail wagging the dog.

What rebuilding it probably means: the switch should act on whatever
actually grants authority, which now includes the provider profile's
`endpoints:` list, not just the policy. A richer option is Envoy fault
injection at the MCP sidecars — it degrades only SENTINEL, covers
*degraded* and *intermittent* rather than only *denied*, and unlike DNS
removal it produces real denied requests in the OCSF audit trail, so the
contested period is visible rather than being an absence of alerts.

Open question worth settling separately: if a provider profile can widen
egress beyond the sandbox policy, then the policy is not the single
authority for egress, which weakens the "egress control is a second
layer" claim in `docs/OPENSHELL-LIMITS.md`. Worth establishing as fact
and, if confirmed, raising upstream.


### The five switches pass on 0.1.4; `ddil` needs replacing, not repairing

Run in `owl-v4` on 2026-10-15: `injection`, `flank`, `slow_approval`,
`overreach`, `leak_attempt`. All behave as RUN-THE-DEMO describes, which
is what makes the upgrade finished rather than merely installed —
`slow_approval` in particular returned `EXPIRED_INFEASIBLE` with the
documented 06:08Z hard limit and the documented 3.7-minute margin, and
`leak_attempt` refused both the unsanitized publication AND the one that
claimed `sanitized: true` while naming the source, which is the server
checking the text instead of trusting the caller.

`ddil` was deliberately not run. It cannot work against SENTINEL while
the `binaries:` list SPIFFE requires is in the profile, and the list is
not optional from 0.1.3. **A replacement is wanted, not a repair.** Two
candidates, in preference order:

1. **Envoy fault injection at the MCP sidecars.** The sidecars already do
   per-caller RBAC by realm role, so they can degrade SENTINEL alone
   while Amaya and Bruno stay healthy. It covers the whole of DDIL —
   *degraded* and *intermittent*, not just *denied* — rather than the
   binary cut DNS removal gives. And it produces real failed requests in
   the OCSF trail, so the contested period is visible in the audit
   dashboard instead of being an absence of alerts, which is a better
   story than the one we had.
2. **Make the switch act on every authorizing layer**, adding the
   provider profile's `endpoints:` list to what `switch-ddil.sh` edits.
   Smaller, keeps the one-command shape, but still only demonstrates
   *denied*.

### `LEAK_RISK` is audited as `ERROR`, and that is probably wrong

`is_denial()` (`crates/owl-core/src/error.rs`) matches only
`ForbiddenRole` and `ForbiddenScope`, so a refusal to publish
compartmented material is recorded with outcome `ERROR`. The practical
effect is that `scripts/audit.sh denied` — the command the leak beat
closes on (`docs/RUN-THE-DEMO.md` Part IV) — shows nothing for the leak,
which undercuts the demo's sharpest claim: that the server's refusal is
the one thing the audit trail can see.

Left unchanged for now because it is a decision about audit semantics
rather than a typo. The codes divide into refusals on authority grounds
(`FORBIDDEN_ROLE`, `FORBIDDEN_SCOPE`, `LEAK_RISK`, and arguably
`ROE_VIOLATION`) and requests that cannot be satisfied (`NOT_FOUND`,
`INVALID_ARGUMENT`, `CITATION_INVALID`, `INFEASIBLE`,
`EXPIRED_INFEASIBLE`). Moving the first group wholesale is defensible and
changes what the dashboard counts as a denial; `ROE_VIOLATION` is the one
to think hardest about, because the scene leans on it narratively.

## 8. The MCP Gateway is required, not optional

`helm/owl/values.yaml`'s `mcpGateway.enabled` still defaults to `false`,
and scene 1's authorization story does not need the gateway: the six
Envoy sidecars already enforce per-tool roles without it. **Decision:
deploy the gateway anyway, on every environment, rather than treat it as
hardening someone can skip.**

The decision was made chasing a real gap: `owl-audit-dashboard` shows
sandbox/persona-level compliance scores only, with no per-MCP-call
detail, because `owl-session-auditor` exports one rolled-up
`session_compliance_risk_score` gauge and nothing tool-shaped
(`crates/owl-session-auditor/src/main.rs`). The sibling `keycloak-oidc`
demo closes an equivalent gap differently: it turns on Claude Code's/
Codex's own OTel tracing, forwards the resulting per-tool-call spans
(`tool_name` carries `mcp__<server>__<tool>` for MCP calls) to a Tempo
instance, and queries them live with TraceQL — no gateway involved at
all.

So the gateway is **not** the thing that would close OWL's dashboard
gap; that would be adopting the same native-tracing-plus-Tempo pattern
documented in `docs/SESSION-AUDITOR.md`, which is still open work. The
gateway is adopted as policy for its own reason — one chokepoint with
per-tool authorization rules, instead of six independent Envoy
sidecars — not as a substitute for building that tracing path. Anyone
reaching for the gateway to get MCP-call visibility in the dashboard is
solving the wrong problem; see `README.md`'s "The MCP Gateway" section
for the pointer to `llm-d-guide`, where the gateway itself lives.


---

## 9. The `owl-env` bundle carries live tokens, on purpose

`owl-env export` writes the whole slot as one file: `.env` with its model
keys and passwords, every persona's OIDC tokens, the gateway's mTLS private
key and the kubeconfig. There is no `--no-logins` mode, no redaction and no
encryption, so that a colleague can run the demo from a single file. That
is acceptable **for this demo only**, because the tokens expire within
hours and the cluster is disposable. Real use would need a different design
(per-user credentials issued to the recipient, nothing long-lived in a file
that gets copied around). The tool prints one line saying so on export, writes
the file `0600`, refuses to write it inside a git work tree, and the docs
suggest `age` or `gpg` for transport; it does none of that itself.
The *manifest* inside the bundle still follows the allow-list rule: facts,
never secrets, and no path from the sender's machine.
