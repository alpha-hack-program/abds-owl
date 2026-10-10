# Continue ABDS OWL

> A handoff prompt. Paste this whole file into a fresh session.
> Regenerated 2026-10-08. If the repository has moved on, trust the
> repository.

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
  lint (`audit-collector`, `audit-dashboard`, `owl`, `policies` —
  `helm/openshell` is a values overlay, not a chart, and `helm lint` on it
  correctly fails), 20 scripts parse. Every expected value in
  build-spec section 11 is
  a test, driven through `Engine::call` so each also exercises
  authorization, the result-id store and the audit trail.
- 12 crates: `owl-core` (every rule), six MCP servers, `owl-scenario-player`,
  `owl-sentinel-runner`, `owl-session-auditor`, `owl-console`, `owl-env`.
- `owl-env` — stash/switch which cluster everything points at. Exercised
  for real.
- **`openshell` 0.1.2 on PATH**, built from source because this is an
  Intel Mac and no such build is published. See step 2 below.
- Coexistence with the live `keycloak-oidc` demo on the same cluster:
  realm `owl`, namespace `owl`, cast `amaya`/`bruno`/`celia`/`diego`,
  SPIRE `owl-spire`. `scripts/00` checks it.

### Never run at all — *stale as of 2026-10-10*

This section said nothing on-cluster had ever run. That stopped being
true on sandbox341: fourteen images built and pushed, the platform
deployed, `PgStore` migrating and serving, Envoy 2/2, the console
rendering and signing people in, and all six switches run.

**[`UNVERIFIED.md`](../UNVERIFIED.md) is the current record — follow that,
not this page.**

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

Both open questions are now **answered**:

1. **The app does NOT replace the web console.** An earlier pass recorded
   that it did; that was wrong, and the reason is Celia.

   She and Diego hold no `openshell-user` role, no workspace and no
   sandbox. They authenticate straight to Keycloak through the
   `owl-console` public client, and the browser is the only way in they
   have. A GPUI app built on `openshell-sdk` drives *sandboxes* — which
   is exactly what the approver does not have.

   So the two surfaces split by role, not by generation:

   | | |
   |---|---|
   | **GPUI app** | the operator and the commander: the clock, the switches, the personas in parallel, Bruno's own decisions |
   | **owl-console** | the remote approver: Celia and Diego, from wherever they are, with nothing but a browser |

   Both are kept. The console is the surface the approval escape hatch in
   [`DECISIONS.md`](../DECISIONS.md) §6 gets built on, so it is load-bearing
   rather than legacy.
2. **Yes, build a Playwright harness** for the browser logins, under
   `abds-owl/`, mirroring upstream's
   `$HOME/.local/state/openshell-demos/playwright-scratch/`.

   **Done.** `playwright/keycloak-login.js` and `console-action.js`,
   driven by `scripts/headless-login.sh` and `scripts/demo-console.sh`.
   See [`HEADLESS.md`](HEADLESS.md).

The GPUI app has not been started.

### 2. Make the guide complete, and to the point — **mostly done**

`docs/RUN-THE-DEMO.md` is now **the** guide (1,183 lines) and `README.md`
is a front door (299, down from 578). Done in this pass:

- The split is decided and executed. README carries the *why* — the
  scene, the security story, the cast, the architecture, the acceptance
  values — and points at the runbook for every *how*. Nothing is
  duplicated, and every cross-anchor resolves.
- **"What this deploys"**, rendered from the charts rather than
  remembered: namespaces, the 9 Deployments / 9 Services / 6
  ServiceAccounts / 6 ConfigMaps / 1 Secret / 1 Route in `owl`, the
  cluster-scoped grants, the realm's 4 clients and 24 roles, the
  OpenShell workspaces, and the images.
- **The image count is fixed**: 11 for a default run, 14 in total. The
  old "eleven: nine OWL, two sandbox bases" was counting the minimum and
  calling it the whole.
- **Part III is a read-aloud script** — seven beats, each with what to
  say, what to do, what should appear and what it proves.
- **Every step ends with "Did it land?"**, including the thirty-second
  rehearsal that proves amaya cannot `exec` into `bruno-tf1`.
- **Resetting between runs**, and the three things `reset` does not
  touch.
- Switching clusters (`owl-env`) and getting the `openshell` CLI moved
  into the runbook, where an operator is actually standing.

Still open:

- `DECISIONS.md`, `UNVERIFIED.md`, `docs/SPIFFE.md` and
  `docs/SESSION-AUDITOR.md` have not been swept for stale facts.
- Nothing in the guide has been walked on a cluster, so every
  "Did it land?" is reasoned, not observed.

Judge every page by: *does this help someone deploy OWL and run the scene?*

---

## Immediate next steps on the cluster

The cluster is **sandbox341**; `.env` is already set for it.

1. **`oc login`** — still the blocker. The login does not persist between
   sessions; the kubeconfig current-context reverts to a dead
   `sandbox1346`, and the saved token in
   `~/.kube/config-35-agentops-openshell-admin` now returns
   `Unauthorized`. `owl-env` warns about exactly this.
   Target: `https://api.ocp.sandbox341.opentlc.com:6443` (DNS resolves).
2. ~~**Get `openshell` v0.1.2 on PATH**~~ — **done**, and it was not a
   download. There is **no Intel-Mac build**: v0.1.2 publishes
   `aarch64-apple-darwin` only, upstream's `install.sh` refuses
   x86_64 darwin outright, the Homebrew formula is `arch: :arm64`, and
   the `py3-none-any` wheel is the Python SDK, not the CLI. Built from
   source instead — `cargo build --release -p openshell-cli` at tag
   `v0.1.2`, toolchain 1.95.0, about six minutes — and installed to
   `~/bin/openshell`. `openshell --version` reports `0.1.2`.
   **This also answers the GPUI question**: `openshell-sdk` as a git dep
   will compile on this host, because the whole workspace just did.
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

**No `oc` at demo time.** `clock.sh`, `switch.sh`, `demo-approve.sh` and
`audit.sh` run inside the `owl-admin` sandbox and talk HTTP to in-cluster
Services. The scenario player has **no Route** on purpose: nothing an
agent can reach should move the scenario clock.

> **`switch-ddil.sh` is the one hole, found this pass.** It is uploaded
> into the admin sandbox by step 10 but cannot run there: it opens with
> `need helm openshell` and calls `openshell policy set`, and the sandbox
> image is the stock Claude Code image plus one `chmod` — no `helm`, no
> CLI. It dies on its first line. Run `ddil` from the laptop for now.
> `UNVERIFIED.md` §5a has three ways out; the appealing one is giving the
> player its own `ddil` switch so the sandbox can `POST` it and
> `clock.sh reset` can clear it.

**`persona.sh run` vs `persona.sh --`.** `run <cmd>` executes inside that
persona's sandbox; `-- <cmd>` executes on the laptop in their XDG scope.
The demo-time scripts need `OWL_ADMIN_TOKEN`, which exists only inside
the admin sandbox, so they need `run`. The guide used `--` for all of
them and every one of those commands would have died at
`OWL_ADMIN_TOKEN is not set`. Added `run`, and fixed the call sites.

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
