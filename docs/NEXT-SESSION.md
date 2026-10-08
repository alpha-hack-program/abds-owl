# Continue ABDS OWL

> A handoff prompt. Paste this whole file into a fresh session.
> Regenerated 2026-10-08 against commit `352e04b`. If the repository has
> moved on, trust the repository.

Repo: `/Users/cvicensa/Projects/openshift/alpha-hack-program/abds-owl`
Remote: `git@github.com:alpha-hack-program/abds-owl.git`, `main` @ `352e04b`
(20 commits, clean, pushed)
Upstream to reuse from: `../openshell-demos` @ `44b1312`, demo
`demos/keycloak-oidc` — and its `util/parrot`, which is the model for the
GPUI app below.

---

## The framing — read this first

**This is OWL, not an OpenShell demo space.** The whole effort goes to one
thing: *deploy it, run the scene, make the system work*. OpenShell,
Keycloak, SPIRE and the MCP gateway are plumbing OWL stands on — they get
exactly as much documentation as it takes to stand OWL up, and not a
paragraph more. If a section reads like a platform tutorial, it is in the
wrong repository.

**The demo runs from a GPUI Rust app**, which drives sandboxes through
`openshell-sdk`. Everything the scene does — the clock, the switches, the
agents, the after-action review — happens inside sandboxes. **No `oc` at
demo time.** Setup may use `oc`; running the scene may not. Browser logins
(Keycloak, OpenShell, the onboarding refresh token) are done by hand, or
automated with Playwright for an unattended test run.

---

## Where things stand

### Done and verified on this machine

- **195 tests** (`cargo test --workspace`), clippy clean, 4 Helm charts
  lint, 19 scripts parse. Every expected value in build-spec section 11 is
  a test, driven through `Engine::call` so each also exercises
  authorization, the result-id store and the audit trail.
- 12 crates: `owl-core` (every rule), six MCP servers, `owl-scenario-player`,
  `owl-sentinel-runner`, `owl-session-auditor`, `owl-console`, `owl-env`.
- `owl-env` — stash/switch which cluster everything points at. Exercised
  for real.
- Coexistence with the live `keycloak-oidc` demo on the same cluster:
  realm `owl`, namespace `owl`, cast `amaya`/`bruno`/`celia`/`diego`,
  SPIRE `owl-spire`. `scripts/00` checks it.

### Never run at all

Everything on-cluster. No image has been built, `PgStore` has never
touched a database, Envoy has never parsed its config, the console has
never rendered. `UNVERIFIED.md` is accurate and ordered — **follow it.**

---

## The two jobs

### 1. The GPUI app — the main remaining build

Nothing of it exists yet. It is what makes the demo runnable the way it
should be.

**Model it on `../openshell-demos/util/parrot`**, which already does this:

- `parrot-core` + `parrot-gpui`, `gpui = "0.2"` (0.2.2 on crates.io).
- `openshell-sdk` and `openshell-bootstrap` as **git deps, tag `v0.1.2`**
  (`https://github.com/NVIDIA/OpenShell`). Not the CLI.
- `OpenShellClient::connect` / `exec` is buffered; parrot drives the
  streaming `exec_sandbox` RPC through `raw_grpc()` and demuxes into
  stdout/stderr/outcome channels — read `parrot-core/src/exec.rs`, it
  explains why.
- The SDK has OIDC built in (`auth.rs`, `oidc.rs`, `refresh.rs`), so the
  app logs itself in. A laptop needs no cluster credentials.

What it drives, all of which already exists and is `oc`-free:

| Sandbox | Workspace | For |
|---|---|---|
| `owl-admin` | `owl-admin` | `scripts/{clock,switch,switch-ddil,demo-approve,audit}.sh` |
| `amaya-tf1` | `amaya` | the STAFF agent |
| `bruno-tf1` | `bruno` | the commander's own agent, if used |
| `sentinel-tf1` | `sentinel` | the watch loop |

The app should also support what `scripts/persona.sh` now does for
shells: **several characters acting in parallel against one shared
clock**, each in its own workspace, sandbox and XDG scope. That is a
property of the demo, not a convenience.

Two open questions the user has not answered — **ask before building the
UI**:

1. Does the app **replace the web console** (`owl-console`: Bob's map,
   sign / request fires / approve) or sit beside it?
2. Should there be a **Playwright harness** for the browser logins, under
   `abds-owl/`, mirroring upstream's
   `$HOME/.local/state/openshell-demos/playwright-scratch/`?

### 2. Make the guide complete, and to the point

~2,846 lines across `README.md` (578), `docs/RUN-THE-DEMO.md` (468),
`DECISIONS.md`, `UNVERIFIED.md`, `docs/SPIFFE.md`,
`docs/SESSION-AUDITOR.md`, plus the given `docs/scene1-design.md` and
`docs/BUILD-PROMPT.md`. Upstream's equivalent is a 3,967-line README plus
18 `docs/` deep-dives — OWL should be as *complete* and far more direct.

Known problems:

- **README and RUN-THE-DEMO overlap and compete.** Neither is clearly
  *the* guide. Decide which is the single authoritative path.
- **Facts go stale as the build grows.** Both still say "eleven images:
  nine OWL, two sandbox bases" — it is **14** now (9 service binaries plus
  5 sandbox images in `images/`). Sweep for others.
- **No "what this deploys" inventory**, which is the first thing an
  operator wants.
- **No scene script you can read aloud** — what to say, what to click,
  what should appear, what it proves.
- Thin operational depth: verifying each step landed, resetting between
  runs, what "working" looks like at each stage.

Judge every page by: *does this help someone deploy OWL and run the scene?*

---

## Immediate next steps on the cluster

The cluster is **sandbox341**; `.env` is already set for it.

1. **`oc login`** — the login does not persist between sessions; the
   kubeconfig current-context reverts to a dead `sandbox1346`.
   `owl-env` will warn about exactly this.
   Target: `https://api.ocp.sandbox341.opentlc.com:6443`.
   The matching kubeconfig is `~/.kube/config-35-agentops-openshell-admin`.
2. **Get `openshell` v0.1.2 on PATH** — it is missing, and steps 03+ need it.
3. Build and push **14 images**: `scripts/build-images.sh --push` for the
   9 service binaries, then the 5 in `images/` by hand. None has ever been
   built; expect the `Containerfile` dummy-crate cache layer and the UBI
   rust-toolset version to need work. **Build the sandbox images first** —
   they are one `chmod` each, so a failure there means something else is
   wrong.
4. `scripts/00` → `10` in order. First run with
   `SENTINEL_AUTH=client-secret` and `OWL_SENTINEL_DRY_RUN=1` (already set
   in `.env`): that exercises every GA path and leaves only SPIFFE open.
5. First real test of `PgStore` and the migrations. Point the acceptance
   suite at `Store::Pg` as an early check.

Fix what breaks, in code and docs. Record anything unverifiable in
`UNVERIFIED.md` rather than leaving it quiet.

---

## Invariants — do not break these

**Coexistence.** The `keycloak-oidc` demo is *running* on this cluster.

| | keycloak-oidc | OWL |
|---|---|---|
| Namespace | `keycloak-oidc-demo` | `owl` |
| Keycloak realm | `openshell` | `owl` |
| Cast | alice, bob, charlie | **amaya** (J2), **bruno** (TF‑1 cdr), **celia** (div), **diego** (national) |
| SPIRE ns / trust domain | `spire` / `openshell.demo` | `owl-spire` / `esp.owl` |
| OTel collector | `audit` | `owl-audit` |

`"approver": "hq"` in the seed is the **echelon**, not a person. Never
rename it.

**No `oc` at demo time.** `clock.sh`, `switch.sh`, `switch-ddil.sh`,
`demo-approve.sh`, `audit.sh` run inside the `owl-admin` sandbox and talk
HTTP to in-cluster Services. The scenario player has **no Route** on
purpose: nothing an agent can reach should move the scenario clock.

**One workspace per identity.** A `user`-role member of an OpenShell
workspace can `exec` into every sandbox in it. Sharing one would let amaya
run as bruno, who holds `order-signer` — the `overreach` switch would be a
lie.

**Per-persona XDG.** One terminal per identity, scoped with
`XDG_CONFIG_HOME`/`XDG_STATE_HOME` under `$HOME/.local/state/abds-owl/`.
`owl-env` captures the whole root. Use `scripts/persona.sh <who> -- <cmd>`
rather than exporting: shell state does not survive between an agent's
commands, so the scope must be applied per invocation. Only the `admin`
persona drives the clock; only one session writes to the repository; and
`owl-env use` must not run while other sessions are live.

**Sandbox base images must be the rebuilds** in `images/` — the stock
image's `/sandbox` is `0770` owned `1001:0` while OpenShell seeds it under
an arbitrary namespace UID, so no sandbox reaches Ready without the
`chmod`.

**A sandbox gets its policy at creation.** On 0.1.2 there is no built-in
default; one created without `--policy` sits rejected as
`ConfigurationInvalid`.

---

## Conventions

- Keep 195 tests green, clippy clean, charts linting, scripts parsing.
- **No test may read or write process environment.** That bug was found
  and fixed by injecting a lookup (`Config::resolve`, `TokenSource::resolve`,
  `resolve_bind_address`); do not reintroduce it. Sourcing `.env` before
  `cargo test` must not change the result.
- Never commit `.env`, `keycloak/realm-export.rendered.json`, or anything
  under `~/.config/abds-owl`.
- Reuse from `../openshell-demos` rather than re-deriving. Its comments
  record failures confirmed live, and those are worth more than its code.
- Commit messages: what changed and *why*, leading with anything that was
  wrong. End with
  `Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>`.
  Use `git commit -F <file>` — backticks in a message hit command
  substitution.

---

## Open threads

- **Licence.** `LICENSE` says Apache-2.0 to match `NVIDIA/openshell`, but
  `openshell-demos` has no LICENSE file at `44b1312`, and much of `helm/`,
  `policies/`, `providers/`, `keycloak/` and `scripts/` is adapted from
  it. Confirm with the upstream maintainers. `UNVERIFIED.md` §10.
- **SPIFFE is preview throughout.** `clientAuthenticatorType:
  "client-jwt-spiffe"` is a **guess** — the RHBK 26.6 docs were not
  reachable. Check it first; `docs/SPIFFE.md` describes a GA hedge via
  SPIRE's OIDC Discovery Provider.
- **Codex is kept deliberately**, unverified, pending a real comparison
  against Claude Code. It has been observed to run faster. Do not drop it
  on reasoning alone.
- **The audit dashboard** reuses upstream's published image
  (`quay.io/atarazana/audit-dashboard:0.1.13`), pinned. OWL does not
  control its release cadence.

Start by re-establishing cluster access and telling me what you find.
