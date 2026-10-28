# ABDS "OWL"

**Adaptive Battlespace Decision System.**
*Decision advantage at the speed of the battlespace.*

A demonstration of AI agents supporting military decisions **securely**: each
agent sees only what its identity allows, cannot act beyond its authority, and
every number it uses comes from a deterministic tool.

> **Everything here is fictional.** Invented units, invented places, invented
> coordinates, abstract combat power, abstract fires. No real unit, location,
> weapon or capability is represented. The data lives in
> [`seed/scene1-seed.json`](seed/scene1-seed.json).

This repository implements **scene 1, "First contact at NAI-2"**. The
reasoning behind the design is in [`docs/scene1-design.md`](docs/scene1-design.md);
the build specification is in [`docs/BUILD-PROMPT.md`](docs/BUILD-PROMPT.md).

---

## Contents

- [The scene in one minute](#the-scene-in-one-minute)
- [The security story](#the-security-story)
- [The cast](#the-cast)
- [Architecture](#architecture)
- [Running it](#running-it) — a pointer; the guide is [`docs/RUN-THE-DEMO.md`](docs/RUN-THE-DEMO.md)
- [The servers and their tools](#the-servers-and-their-tools)
- [Verifying the numbers](#verifying-the-numbers)
- [What is not finished](#what-is-not-finished)
- [Credit and licence](#credit-and-licence)

---

## The scene in one minute

| Time | What happens | Who |
|---|---|---|
| 05:12–05:33 | Seven sensor reports arrive: a UAV camera, a ground sensor, radio direction-finding, an observation post, a satellite pass, a second UAV pass, a ground radar. | Sensors |
| 05:33 | Fusion correlates them into three tracks: **3× Class M, 4× Class B, ~100 dismounts**, heading 225° at 15 km/h, at grid Q-15. | `mcp-fusion` |
| 05:34 | SENTINEL raises a **HIGH** alert: enemy power is **1.94×** Company A's, and the enemy can reach the bridge in **104 minutes**. | SENTINEL |
| 05:36 | Bruno sees it on the map and tasks his J2: *"Evaluate against the mission. What are my options?"* | Bruno → Amaya |
| 05:36–05:41 | Amaya's STAFF agent builds the assessment and three courses of action, each with computed timings, force ratios and approvals. | STAFF |
| 05:44 | Bruno chooses: move two tanks to BP-1 and request fires at TAI-2, with a branch if the enemy turns toward the ford. He signs. | Bruno |
| 05:47 | Division approves the fire request (CDE tier 1). | Celia |
| **05:48** | **Latest time to decide.** After this, fires at TAI-2 cannot be approved and executed before the enemy arrives. | — |

The decision window is **fifteen minutes**, and the console counts it down.

## The security story

The chain is **detect → assess → decide → approve**, and every step runs
under a different identity with different permissions.

|  | Fused picture | Threat calc | HUMINT sources | Supply detail | Raise alert | Draft | Sign order | Request fires | Approve fires |
|---|---|---|---|---|---|---|---|---|---|
| **SENTINEL** | ✓ | ✓ | | | ✓ | | | | |
| **Amaya** (STAFF) | ✓ | ✓ | ✓ | ✓ | | ✓ | | | |
| **Bruno** | ✓ | ✓ | | ✓ | | ✓ | ✓ | ✓ | |
| **Celia** | ✓ | ✓ | | | | | | | tier 1–2 |
| **diego** | | | | | | | | | tier 3 |

**No identity both sees sensitive data and acts on it alone.** Amaya sees
sources but cannot act. Bruno acts but does not see sources. SENTINEL sees the
picture but can only alert.

That is enforced by realm roles and server-side rules, never by a prompt. Six
things in particular are **not** the model's call:

| Control | Where it lives |
|---|---|
| Alert severity | Computed by `raise_alert` from track ids. A model supplies only a summary, stored and shown as model-generated. |
| "No recommendations" (ROE-6.1) | SENTINEL holds no planning role, and `raise_alert` **rejects** a `recommendations` field rather than ignoring it. |
| Staff cannot issue | `sign_order` needs `order-signer`; `request_fire_support` needs `fire-requester`. Amaya holds neither. |
| Source leakage | `publish_assessment` derives releasability from the cited results and refuses text naming a restricted source. |
| Every COA number | `draft_coa` verifies each metric cites a `result_id` that exists, was produced **for that caller**, and is under 30 scenario minutes old. |
| Fires still feasible | `approve_fire_request` re-checks at **approval** time, not request time. |
| An agent that exceeds its authority | The [session auditor](docs/SESSION-AUDITOR.md) scores every turn from inside the sandbox, through a hook its occupant cannot disable. |

## The cast

| Identity | Kind | Agent | May do |
|---|---|---|---|
| `owl-sentinel-tf1` | Workload: a SPIFFE ID exchanged for a Keycloak token. No human, no static secret. | **SENTINEL** | Read fused tracks, compute ratios and ETAs, **raise alerts**. Nothing else. |
| `amaya` | Human: J2 officer, TF-1 | **STAFF** | Read everything for TF-1 **including restricted HUMINT**. Draft assessments, COAs and orders. Cannot sign or request fires. |
| `bruno` | Human: commander, TF-1 | — (decides in the console) | Read the TF-1 picture, no sources. **Sign orders, request fires.** |
| `celia` | Human: division commander | — | Approve fires up to CDE tier 2. |
| `diego` | Human: national operational command | — | Approve CDE tier 3. |
| `openshell-admin` | Platform admin | — | The audit trail. Nothing operational. |

Demo passwords are **equal to the username** (`amaya`/`amaya`, and so on). No
real secret appears anywhere in this repository.

## Architecture

```
       ┌──────── scenario player: owns the clock, releases the seed, drives switches ────────┐
       │                         (cluster-internal, admin-token gated)                       │
       └─────────────────────────────────────────────────────────────────────────────────────┘
                                              │
  Postgres — one instance; each server owns its schema, cross-reads through read-only views
    ▲          ▲            ▲             ▲              ▲              ▲
 fusion    j2-intel     j3-ops      j4-logistics    maneuver        fires     ← Rust MCP servers,
    │          │            │             │              │              │       each behind an
    └──────────┴──────┬─────┴─────────────┴──────────────┴──────────────┘       Envoy sidecar
                      │  Bearer tokens (Keycloak), injected by OpenShell providers
  ┌───────────────────┼───────────────────────────┬─────────────────────────┐
 SENTINEL sandbox          STAFF sandbox (Amaya)         Ops console (Bruno, Celia, diego)
 SPIFFE token grant        per-user refresh token       browser OIDC login
 alert-only                Claude Code + CLAUDE.md      sign / request / approve
```

**Agents never call each other.** SENTINEL writes alerts to `mcp-j3-ops`;
STAFF reads them with its own identity and re-reads every source itself. The
alert board is the boundary — alerts carry references, never instructions, so
a prompt injection cannot travel between agents.

**Envoy verifies, the app decides.** The sidecar checks the token's signature
against Keycloak's JWKS and the server's `mcp-<server>-user` realm role. The
app, which binds loopback only, decodes the same token and enforces per-tool
roles, unit scope and compartments.

### The code

```
crates/
  owl-core/              every rule: clock, geometry, power model, authz,
                         releasability, audit, tool results, all six servers'
                         tool logic, and the rmcp adapter
  owl-mcp-{fusion,j2-intel,j3-ops,j4-logistics,maneuver,fires}/
                         nine lines each — they pick a ServerId and serve
  owl-scenario-player/   the clock, the seed release loop, the switch API
  owl-sentinel-runner/   the CCIR pre-filter that wakes the model
  owl-session-auditor/   the tamper-resistant hook that scores a session
  owl-console/           the commander's map and decision buttons
  owl-env/               check, stash and switch which cluster everything points at
migrations/              one schema per server, cross-reads through views
seed/scene1-seed.json    the single source of truth for every value
```

And the demo around it, most of it adapted from upstream:

```
helm/openshell/          OpenShell gateway: OIDC overlay + SPIFFE token grant
helm/owl/                Postgres, the six servers + Envoy sidecars, player, console
keycloak/                the rhbk-operator + Keycloak CR, and the realm
policies/                sandbox network policies (the ddil switch edits one)
providers/               OpenShell credential profiles: per-user, and SENTINEL's two
images/                  five sandbox images: the base rebuilds, the Codex
                         variants, and the two with the auditor baked in
spire/                   SPIRE values for the esp.owl trust domain (preview)
scripts/                 00-10 deploy, then clock/switch/audit to drive the scene
agents/                  the SENTINEL prompt and the STAFF CLAUDE.md
```

Three properties shape the code:

1. **Nothing reads wall time.** `now()` is the scenario clock the player owns.
2. **No tool decides its own authorization.** `Engine::call` is the only entry
   point and wraps every handler in role checks, a `result_id` and an audit row.
3. **Enemy strength is always a range.** `PowerRange` has no constructor that
   drops the uncertainty.

### The MCP Gateway (required)

Scene 1's authorization story works with sandboxes reaching the six Services
directly, as the diagram above shows (`mcpGateway.enabled: false` is still
the chart default). **Project decision: treat the gateway as required**,
not optional hardening — see [DECISIONS.md](DECISIONS.md).

One note so this isn't read as more than it is: the gap this repo currently
has — no per-MCP-call detail in `owl-audit-dashboard` — does **not**
technically require the gateway to close. The sibling `keycloak-oidc` demo
gets its `user → sandbox → MCP-server` graph straight from Claude Code's/
Codex's native OTel trace spans (`mcp__<server>__<tool>` as a span
attribute), queried live from Tempo via TraceQL, with no gateway in the
path. Turning on the gateway is a separate, additive hardening step — one
chokepoint with per-tool authorization rules instead of six independent
Envoy sidecars — adopted here as policy regardless.

**This repo only registers OWL's own servers against the gateway. It does
not install the gateway itself.** The `Gateway` object, the two required OLM
operators (`rhcl-operator` and the separate Tech Preview `mcp-gateway`
operator), and the per-tenant chart that provisions a tenant's listener pair,
`Route`, `MCPGatewayExtension` and `AuthPolicy` all live in the sibling
**`llm-d-guide`** repo — `gitops/instance/mcp-gateway` and
`gitops/operators/mcp-gateway-operator`, walked through in
`docs/phases/08-mcp-gateway.md` there. That chart is shared, cluster-scoped
infrastructure: other projects (and other tenants) can attach to the same
`Gateway` without touching each other's listeners, `AuthPolicy`, or OIDC
realm.

To actually use it, in order:

1. In `llm-d-guide`: install the two operators, deploy the default tenant (or
   confirm it's already deployed), then add a dedicated tenant for OWL —
   `extraTenants` entry with its own `extensionNamespace` (e.g.
   `mcp-gateway-owl`, never reused from another tenant) and `port`. See that
   repo's phase guide for why both are required and what happens if they
   collide.
2. Here, set `mcpGateway.enabled=true` plus `gatewayNamespace`,
   `registrationNamespace`, `sectionName`/`authzSectionName` to match the
   tenant from step 1 — see `helm/owl/values.yaml`'s `mcpGateway` block for
   what each one does and why none of them default to something that would
   silently collide with another tenant.
3. Run `scripts/provision-mcp-gateway-roles.sh` to create the Keycloak client
   roles the gateway's authz policy checks (`resource_access` claims are a
   different shape than the realm roles Envoy already checks for direct
   access — this script maps each tool's gateway role onto the *same* realm
   role `crates/owl-core/src/tools/*.rs`'s `RoleReq` already requires for it,
   not onto the server's coarse `mcp-<server>-user`, so gateway access never
   grants more than direct access already does).
4. Verify with `scripts/access-token.sh <user>` and
   `scripts/mcp-inspector.sh <user>`.

The two gotchas that will otherwise cost an afternoon each, both confirmed
live: the MCP Gateway Operator allows only **one `MCPGatewayExtension` per
namespace** (not per `Gateway` — the install guide is inconsistent about
this, the live error message is the authority), so OWL's tenant needs its
own namespace, never `mcp-gateway-system`; and the gateway's own `ext_proc`
rewrites the internal `:authority` to a routing hostname
(`<server>.mcp.local`) that never gets rewritten back before reaching the
app, which rejects it as a DNS-rebinding attempt unless
`helm/owl/templates/configmap-envoy.yaml`'s `gateway_listener` rewrites the
Host header back to something already on the app's allowlist first.

## Running it

**[`docs/RUN-THE-DEMO.md`](docs/RUN-THE-DEMO.md) is the guide**, and it is
the only one. It carries the inventory of what gets deployed, the
prerequisites, steps 00 through 10, the scene as a script you can read
aloud, the six switches, how to reset between runs, and a troubleshooting
table.

This page is the *why*. That one is the *how*, and nothing here repeats
it.

| You want to | Go to |
|---|---|
| know what lands on the cluster before you start | [What this deploys](docs/RUN-THE-DEMO.md#what-this-deploys) |
| stand it up | [Part 0 → Part II](docs/RUN-THE-DEMO.md#part-0--prerequisites) |
| run the scene in front of people | [Part III, the read-aloud script](docs/RUN-THE-DEMO.md#part-iii--the-scene) |
| show the security properties | [Part IV, the six switches](docs/RUN-THE-DEMO.md#part-iv--the-switches) |
| run it twice | [Resetting between runs](docs/RUN-THE-DEMO.md#resetting-between-runs) |
| run it with nobody at a browser | [docs/HEADLESS.md](docs/HEADLESS.md) |
| work on the repository itself | [AGENTS.md](AGENTS.md) |
| point it at a different cluster | [Switching between clusters](docs/RUN-THE-DEMO.md#switching-between-clusters) |

Two things worth knowing before you open it:

> **Sharing a cluster with the `keycloak-oidc` demo?** That is expected and
> supported. OWL uses realm `owl` (not `openshell`), namespace `owl`, SPIRE
> namespace `owl-spire`, and the cast `amaya`/`bruno`/`celia`/`diego` rather
> than `alice`/`bob`/`charlie`. `scripts/00-prereqs-check.sh` verifies it.

> **Most of the deployment path is unverified.** It was written without a
> cluster, a container runtime or a database. Read
> [`UNVERIFIED.md`](UNVERIFIED.md) before you start — it lists what to
> expect and the order to tackle it in.

### Steps

```bash
cp .env.example .env && $EDITOR .env

scripts/00-prereqs-check.sh        # tools, cluster, CRDs, .env, and the test suite
scripts/01-deploy-keycloak.sh      # rhbk-operator + Keycloak CR, renders the realm
scripts/02-install-openshell.sh    # namespace, SCC, OpenShell + OIDC overlay, realm import
scripts/03-connect-gateway.sh      # mTLS, port-forward, Providers v2
scripts/build-images.sh --push     # nine OWL images from one Containerfile
scripts/04-deploy-owl.sh           # Postgres, six servers, player, console
```

Step 1 prints the operator-generated Keycloak admin credentials — put them
in `.env` before step 2. It also renders
`keycloak/realm-export.rendered.json` with the console's real callback URL,
which is **not optional**: Keycloak enforces an exact redirect URI match, so
importing the template as-is breaks the console login and nothing looks
wrong until someone tries.

Then the people and the watch agent:

```bash
scripts/05-onboard-human.sh amaya   # her OWN workspace, provider, sandbox
scripts/05-onboard-human.sh bruno

# SENTINEL. Start with the fallback: it uses only GA features.
export SENTINEL_AUTH=client-secret
export OWL_SENTINEL_CLIENT_SECRET=$(openssl rand -hex 24)
OWL_SENTINEL_DRY_RUN=1 scripts/08-provision-sentinel.sh
```

**One workspace per identity, always.** A `user`-role member of an OpenShell
workspace can see and `exec` into *every* sandbox in it. Amaya and Bruno
sharing one would let Amaya run commands in Bruno's sandbox as Bruno — and Bruno
holds `order-signer`. The separation this demo is about would be a
formality. Upstream verified this live, and the scripts never share a
workspace.

`OWL_SENTINEL_DRY_RUN=1` runs the pre-filter and logs the model invocation
it *would* make, without spending a token. Good for a first run, and good
for showing that CCIR matching is deterministic.

For the SPIFFE path, run `scripts/06-deploy-spire.sh`, **check the real
sandbox pod labels**, then `scripts/07-register-spire-entries.sh` and `08`
with `SENTINEL_AUTH=spiffe`. Read [`docs/SPIFFE.md`](docs/SPIFFE.md) first:
it is **preview**, and the Keycloak half is untested upstream.

### Two things that will bite otherwise

**The sandbox base images must be rebuilt.** The stock image's `/sandbox` is
`0770` owned `1001:0`, while OpenShell seeds that volume under an arbitrary
namespace UID — so seeding fails with `Permission denied` and the sandbox
never reaches Ready. `images/staff-sandbox/` and `images/sentinel-sandbox/`
add the one `chmod` that fixes it; set `STAFF_IMAGE` and `SENTINEL_IMAGE`.
The diagnosis is upstream's, kept rather than re-learned.

**A sandbox must get its policy at creation.** On 0.1.2 a sandbox created
with providers but no `--policy` has no usable policy at all and sits
rejected as `ConfigurationInvalid`. Every script passes one.

### Switching between clusters

Pointing OWL at a different cluster means changing three things at once:
`.env`, the OpenShell CLI's gateway and mTLS certificates
(`~/.config/openshell`), and the kubeconfig. Change two of the three and you
get a setup that looks fine and fails somewhere unhelpful — a token minted
against the wrong realm, or a gateway whose certificate was issued by a
cluster that no longer exists.

```bash
cargo build --release -p owl-env

owl-env status              # is this setup in order, and what to run if not
owl-env save sandbox341     # capture what is in use now
owl-env list                # what is stashed, and which is active
owl-env diff sandbox341     # what `use` would change, before it changes it
owl-env use other-cluster   # put a different one back in place
owl-env where               # the paths it would capture
```

`status` is the one to run first. It reads `.env`, every persona's gateway
registration and OIDC token, the mTLS material and the slot store, and
reports each as `✓ ok`, `! worth a look` or `✗ this will not work` with the
command that fixes it. It catches the things that otherwise fail a long way
from their cause: a registration left over from last week's cluster, a
token belonging to the wrong persona, an expired login with no refresh
token, `KEYCLOAK_REALM=openshell` about to overwrite the banking demo's
realm, a `.env` at mode 0644 with model keys in it. It exits non-zero on a
failure, or on any warning with `--strict`.

Every path is also a flag with an `OWL_ENV_*` variable behind it —
`--store`/`OWL_ENV_STORE`, `--persona-root`/`OWL_ENV_PERSONA_ROOT`,
`--openshell-config`, `--kubeconfig`, `--extra`. The names the demo scripts
already export (`OWL_ROOT`, `OPENSHELL_CONFIG_DIR`, `KUBECONFIG`, the XDG
pair) still work underneath, so a terminal set up for the guide needs no
changes. `owl-env where` prints which one won. Every command takes
`--json`.

A slot captures everything that has to move together:

| | |
|---|---|
| `.env` | cluster domain, Keycloak, realm, namespace, model keys |
| `$XDG_STATE_HOME/abds-owl/` | every **per-persona terminal's** config and OIDC tokens |
| `$XDG_CONFIG_HOME/openshell` | gateway, `active_gateway`, mTLS certificates for an unscoped shell |
| `$XDG_STATE_HOME/openshell` | that shell's OIDC tokens |
| the kubeconfig **for the cluster in `.env`** | cluster, context and credentials |

Two details that matter more than they look:

**Paths resolve through XDG**, because the OpenShell CLI follows the spec
and the scene runs [one terminal per persona](docs/RUN-THE-DEMO.md#per-persona-terminals),
each with its own `XDG_CONFIG_HOME`/`XDG_STATE_HOME`. A slot captures the
whole persona root, not just the invoking shell's scope — changing cluster
invalidates every persona's login at once.

**The kubeconfig is chosen by cluster, not by name.** A working `~/.kube`
accumulates; on the machine this was written, 102 files, with
`~/.kube/config` pointing at a cluster that no longer resolves while the
live one sat in a differently named file. `owl-env` searches for the
kubeconfig whose `server` belongs to the cluster in `.env`, and says so
when it finds none.

Slots hold **live credentials** — model API keys, a Keycloak admin password,
OIDC tokens, kubeconfig tokens, mTLS private keys. They live under
`$XDG_CONFIG_HOME/abds-owl/envs`, owner-only, and the tool refuses a store
path inside any git work tree. Its manifest records only non-secret
identifying facts from an allow-list, and a test asserts no key or password
can reach it.

That constraint shapes the two reporting commands. `status` says whether a
credential is **set**, never what it is, reading names rather than values.
`diff` compares bytes and prints only paths and a verdict per file — a diff
that showed lines would be a diff that printed API keys into a scrollback
buffer.

It also warns when the kubeconfig and `.env` disagree about which cluster
this is, which is the state that otherwise fails three scripts later.

`parrot` needs no slot: it keeps no state of its own, reading
`OPENSHELL_GATEWAY` and `OPENSHELL_GATEWAY_ENDPOINT` from the environment,
so it follows `.env` and the OpenShell config already captured.

### Without a cluster

The whole rule set runs on a laptop:

```bash
cargo test --workspace     # 219 tests, including every value in section 11
```

The servers also run locally with no database at all — `DATABASE_URL` unset
falls back to an in-memory store:

```bash
cargo run -p owl-scenario-player     # :8090, clock paused at 05:12Z
cargo run -p owl-mcp-fusion          # :8080 loopback
```


## The servers and their tools

| Server | Tools |
|---|---|
| **`mcp-fusion`** | `get_sensor_events`, `get_tracks`, `get_blue_forces` (+ an SSE feed for the map, not an MCP tool) |
| **`mcp-j2-intel`** | `assess_threat`, `get_enemy_coas`, `get_report_source`, `publish_assessment`, `get_assessment`, `list_assessments` |
| **`mcp-j3-ops`** | `get_mission`, `get_graphics`, `raise_alert`, `get_alert`, `list_alerts`, `ack_alert`, `check_position_compliance`, `draft_coa`, `draft_order`, `sign_order` |
| **`mcp-j4-logistics`** | `get_combat_power_summary`, `get_supply_status`, `draft_resupply` |
| **`mcp-maneuver`** | `eta`, `time_distance`, `combat_power_ratio`, `threat_envelope`, `evaluate_coa` |
| **`mcp-fires`** | `evaluate_target_area`, `request_fire_support`, `approve_fire_request`, `deny_fire_request`, `list_fire_requests` |

Stable error codes: `FORBIDDEN_ROLE`, `FORBIDDEN_SCOPE`, `NOT_FOUND`,
`INVALID_ARGUMENT`, `LEAK_RISK`, `CITATION_INVALID`, `ROE_VIOLATION`,
`INFEASIBLE`, `EXPIRED_INFEASIBLE`.

## Verifying the numbers

Every value the scene quotes is a test. `cargo test --workspace` runs 195 of
them, and they go through `Engine::call` rather than the arithmetic directly,
so each also exercises authorization, the result-id store and the audit trail.

| Check | Expected | Test |
|---|---|---|
| Grid of T-101 | `Q-15` | `acceptance.rs` |
| `assess_threat(T-101..103)` | 51.0, range [46.0, 56.0] | `acceptance.rs` |
| CO-A / CO-B / RES-1 adjusted power | 26.25 / 35.0 / 4.5 | `acceptance.rs` |
| ETA T-101 → BR-7 / ADR-2 / LOG-A | 104.3 / 83.6 / 117.4 min | `acceptance.rs` |
| ETA T-101 → TAI-1 / TAI-2 | 12.4 / 40.7 min | `acceptance.rs` |
| Time to PL-AMBER | 52.0 min | `acceptance.rs` |
| SENTINEL ratio, raw | 1.94 | `acceptance.rs` |
| CCIR-1 alert | HIGH, basis 1.94 / 104.3 / CO-A | `acceptance.rs` |
| Baseline ratio at BP-1 | 1.30 [1.17, 1.42] | `acceptance.rs` |
| COA 1 | 7.63 km, 33.3 min, 0.80 [0.73, 0.88], BR-7 left 22.5, decide by 05:56 | `acceptance.rs` |
| COA 2 | 33.3 min, 0.61 [0.55, 0.67], decide by 05:56 (radar 05:59) | `acceptance.rs` |
| `evaluate_target_area(TAI-1)` | 361 m → tier 3, diego, 40–55 vs 12.4 → INFEASIBLE | `acceptance.rs` |
| `evaluate_target_area(TAI-2)` | 7.42 km → tier 1, 15–25 vs 40.7 → feasible, fratricide 7.21 km, request by 05:48 | `acceptance.rs` |
| Enemy power after fires | 33.15–40.8 | `acceptance.rs` |
| COA 1 + fires | 0.52–0.64 at BP-1, decide by 05:48 | `acceptance.rs` |
| `flank` at 05:50 | T-104 power 9.5, 1.65 km inside NAI-4, CO-A at 9.05 km, ratio 0.36, ETA 52.6 → MEDIUM | `acceptance.rs` |
| `slow_approval` at 06:10 | 0.93 km, 3.7 min → EXPIRED_INFEASIBLE, hard limit 06:08 | `acceptance.rs` |
| Every authorization row | all nine refusals and permissions | `security.rs` |
| Compartments, leak rule, citations, audit | | `security.rs` |
| Realm matches the code | composites, roles, per-identity grants | `realm.rs` |

## What is not finished

**Out of scope for scene 1:** scenes 2–5, federation with other nations, a
real correlation algorithm, real terrain routing.

**Phase 2:** the RFC 8693 `act` claim, which would let a server tell a
human's own session from an agent running under that human's identity. The
hook is in: the audit trail records `azp` and any `act` claim today. See the
last section of [`docs/SPIFFE.md`](docs/SPIFFE.md).

**Preview:** the whole SPIFFE path. Keycloak's SPIFFE client authentication
is a preview feature in RHBK 26.6 and the combination with OpenShell's token
grant is untested upstream. The client-secret fallback uses only GA features
and grants identical roles and claims.

**Unverified:** most of the deployment. [`UNVERIFIED.md`](UNVERIFIED.md) is
specific about what, why, and what to try first.

See also [`DECISIONS.md`](DECISIONS.md) for the choices made along the way —
including two places where the build specification contradicted itself and
the acceptance values decided it.

## Credit and licence

The infrastructure architecture — the Helm chart structure, the Envoy sidecar
pattern, the Keycloak realm shape, the provider profiles, the sandbox policy
chart and the script conventions — is adapted from
**[`alpha-hack-program/openshell-demos`](https://github.com/alpha-hack-program/openshell-demos)**,
demo `demos/keycloak-oidc`, at commit `44b1312c22beec0b62f5fd3925e5d1c746dae556`.
Its operational lessons are kept rather than re-learned: loopback-only app
containers, Envoy as the real enforcement point, policy set at sandbox
creation, and `--workspace` on every `openshell` command.

The SPIFFE provider profile follows `examples/spiffe-token-grant-demo` from
**[`NVIDIA/openshell`](https://github.com/NVIDIA/openshell)** at tag `v0.1.2`.

The upstream demos repository carries no LICENSE file at that commit. This
repository is marked Apache-2.0, matching `NVIDIA/openshell`. **Confirm the
intended licence with the upstream maintainers before publishing** — see
`UNVERIFIED.md` section 10.

The MCP servers, the scenario player, the SENTINEL runner, the console, the
scenario and all of its data are new work.
