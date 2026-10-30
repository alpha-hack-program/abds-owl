# Working in this repository

For an agent — or a person — picking this up. The guide is
[`docs/RUN-THE-DEMO.md`](docs/RUN-THE-DEMO.md); this page is about *how
to work here*, not what the demo does.

## Run it without a browser

[`docs/HEADLESS.md`](docs/HEADLESS.md) — how to get from `scripts/00` to
a running scene with nobody at a keyboard.

```bash
scripts/headless-login.sh        # admin, amaya and bruno, logged in
scripts/persona.sh list          # confirm who each scope is
```

Three OIDC browser logins are the only thing between a clean cluster and
an unattended run, and that script removes them. Use it rather than
asking someone to click through Keycloak: a guide that is only ever run
by hand is one whose breakage is discovered by the next person to follow
it, which is how most of the bugs fixed here were found.

## Act as somebody

Every identity has its own OpenShell workspace, sandbox and XDG scope.
Never run a bare `openshell` command and hope.

```bash
scripts/persona.sh amaya whoami              # confirm before acting
scripts/persona.sh amaya agent               # her STAFF agent
scripts/persona.sh admin run scripts/clock.sh state
scripts/persona.sh admin -- owl-env where
```

`run` executes **inside** that persona's sandbox; `--` executes **on
this machine** in their scope. The demo-time scripts need
`OWL_ADMIN_TOKEN`, which exists only inside the admin sandbox, so they
need `run`. See
[Per-persona terminals](docs/RUN-THE-DEMO.md#per-persona-terminals).

The **provisioning** scripts (`05`, `08`, `09`, `10`) also need a
persona: they create workspaces and add members, so they want a scope
with an active gateway and `openshell-admin`. Run them as
`scripts/persona.sh admin -- scripts/05-onboard-human.sh amaya`. Bare,
they use `~/.config/openshell`, where nothing registers a gateway.

## Two environments at once

`OWL_ENV_FILE` picks a different `.env`, which is how a 0.1.2 and a
0.1.4 environment run side by side on one cluster during an upgrade:

```bash
OWL_ENV_FILE=.env.owl-v4 PATH=~/.local/openshell/0.1.4/bin:$PATH \
  scripts/persona.sh admin whoami
```

Exporting the keys yourself does **not** work — `lib-owl.sh` does
`set -a; source .env`, and `source` overwrites. The file is the
override, not the environment. Give each one its own
`OWL_PERSONA_ROOT` so registering the second gateway does not evict the
first's logins, and back the working one up first with `owl-env save`.

## Before you commit

```bash
cargo test --workspace                       # 290, all green
cd apps && cargo test                         # 82 -- the desktop app is its own workspace
cargo clippy --workspace --all-targets -- -D warnings
for s in scripts/*.sh; do bash -n "$s"; done
for c in helm/audit-collector helm/audit-dashboard helm/audit-tempo helm/owl helm/garak-envoy policies; do helm lint "$c"; done
```

`helm/openshell` is a values overlay, not a chart — `helm lint` on it
fails correctly.

**`cd apps && cargo test` needs the Tauri system libraries**, because the
workspace build includes `owl-app-shell` even though every one of the 82
tests lives in `owl-app-core`, `-router` and `-probe`. On a fresh Fedora
the first failure is `libdbus-sys`, and installing only `dbus-devel`
moves it one crate along:

```bash
sudo dnf install -y dbus-devel gtk3-devel webkit2gtk4.1-devel \
  javascriptcoregtk4.1-devel libsoup3-devel atk-devel pango-devel \
  gdk-pixbuf2-devel glib2-devel libappindicator-gtk3-devel \
  librsvg2-devel openssl-devel
```

Without them, `cargo test -p owl-app-core -p owl-app-router -p
owl-app-probe` still runs all 82. Only the window needs the libraries.

**No test may read or write process environment.** That was a real bug,
fixed by injecting a lookup (`Config::resolve`, `TokenSource::resolve`,
`resolve_bind_address`). Sourcing `.env` before `cargo test` must not
change the result.

Commit messages say what changed and *why*, leading with whatever was
wrong. Use `git commit -F <file>` — backticks in a message hit command
substitution, and this repository has already been bitten by that in a
heredoc.

## Things that will waste your time

These each cost hours once. They are in the code's comments too, but
here is the index:

| | |
|---|---|
| A realm import carrying `clientScopes` **replaces** Keycloak's built-ins, including `roles` | `realm_sanitize` in `scripts/lib-owl.sh` |
| `--upload` cannot overwrite a file that already exists | standing orders are baked into the image instead |
| Sandbox pods are `imagePullPolicy: IfNotPresent` | change image content, change the tag |
| `mktemp --suffix` is GNU-only and silently falls back | use `owl_tmpfile` |
| `--credential` is keyed by env var, not credential name | `create_agent_provider` |
| The gateway needs its realm to exist *before* the chart | ordering in `scripts/02` |
| `providers_v2_enabled` was removed in 0.1.2 and stays removed | nothing to enable |
| `openshell` has no Intel-macOS build | build from source; [RUN-THE-DEMO](docs/RUN-THE-DEMO.md#getting-the-openshell-cli) |
| A new crate needs a line in `Containerfile` *and* `build-images.sh`, or it fails only in the image | `crates/owl-core/tests/packaging.rs` guards both |
| Two MQTT clients sharing a client id evict each other, silently | `feed.rs`, and `Recreate` on the generator |
| A sandbox stopped working after 4,096 execs on 0.1.2, and the symptom looked exactly like the `ddil` switch. **Fixed in 0.1.4** | [`docs/OPENSHELL-LIMITS.md`](docs/OPENSHELL-LIMITS.md) |
| A cluster-scoped name without the namespace in it lets a second environment overwrite the first | `CLUSTER_SPIFFEID_NAME` in `scripts/07` |
| `.env` is sourced over your environment, so `VAR=x scripts/...` is silently ignored | `OWL_ENV_FILE` in `scripts/lib-owl.sh` |
| `scripts/04-deploy-owl.sh`'s `helm upgrade` has no `--reuse-values`: any value not re-passed via `.env` (`OWL_INGEST=mqtt` for the sighting console, most visibly) silently reverts to the chart's default on the next redeploy, with no error and no code at fault | `OWL_INGEST` in `.env.example`, `scenarioPlayer.ingest`/`sensorFeed.enabled` in `helm/owl/values.yaml` |
| The provisioning scripts need `persona.sh admin --`; bare, they use a scope with no gateway | [step 6](docs/RUN-THE-DEMO.md#6-onboard-the-humans) |
| A hostname or SPIFFE path in the realm export that is not templated works until the namespace changes, then fails with no mention of the namespace | the `/ns/<namespace>/` substitution in `scripts/01` |
| SENTINEL's profile needs `binaries:` from 0.1.3, and that breaks `switch-ddil.sh` | [`docs/SPIFFE.md`](docs/SPIFFE.md#two-things-that-broke-it-on-014) |
| `STAFF_AUDIT_IMAGE`'s OTLP endpoint is compiled in per-namespace; reusing it after a namespace change fails silently -- the hook still exits 0, metrics just never arrive | rebuild with `OWL_OTLP_ENDPOINT` for the new namespace; `images/staff-audit/Containerfile` |
| Two copies of the agent's exec environment exist (`agent_env` in `scripts/lib-owl.sh`, `AgentSettings` in `apps/owl-app-core`) -- a turn started via `scripts/owl-app.sh window` gets neither `.env` nor `persona.sh`'s env vars unless `AgentSettings` was updated too | `docs/SESSION-AUDITOR.md`'s "Tracing env vars" section |

### Execs were a consumable, until 0.1.4

On v0.1.0–v0.1.2 a sandbox boundary admitted **4,096 execs in its
lifetime** and then refused more; completed processes never freed a
slot. When the budget was gone the sandbox still reported `Ready` while
nothing resolved, which is indistinguishable from `switch-ddil.sh`
being on for all six servers. Two sandboxes were lost to it.

**Gone on 0.1.4, and measured rather than assumed** — one cluster, one
day, the same probe against a throwaway sandbox:

| 0.1.2 | stopped at exec **4,096** |
| 0.1.4 | completed **4,100**, sandbox still healthy |

Run it yourself before trusting any future release note:

```bash
scripts/persona.sh admin -- scripts/exec-cap-probe.sh owl-admin <throwaway> 4100
```

The costs are unchanged as costs — an agent turn is 1 exec, an app tool
call 2, an idle app window about 0.7 a minute — they are just no longer
a budget. On an 0.1.2 sandbox the two-minute recovery still works
(suspend, wait for `Stopped`, `start`) and does reset the budget.

The measurements, the mechanism (why a sandbox resolves names through
a synthetic `198.18.0.0/15` address at all), the **two explanations
that were wrong**, the misleading error string the cap actually
produces, and the upstream issues:
[`docs/OPENSHELL-LIMITS.md`](docs/OPENSHELL-LIMITS.md).

## Do not break these

- **One workspace per identity.** A `user`-role member can `exec` into
  every sandbox in a workspace. Amaya and Bruno sharing one would let
  her act as him, and he holds `order-signer`. Check it with the two
  commands in [step 6](docs/RUN-THE-DEMO.md#6-onboard-the-humans).
- **No `oc` at demo time.** The scene runs from the admin sandbox over
  HTTP. `switch-ddil.sh` is the one documented exception.
- **Coexistence.** The `keycloak-oidc` demo runs on the same cluster.
  OWL owns realm `owl`, namespace `owl`, SPIRE namespace `owl-spire`.
  Never touch the `openshell` realm.
- **`"approver": "hq"`** in the seed is an echelon, not a person.
- Never commit `.env`, `keycloak/realm-export.rendered.json`, or
  anything under `~/.config/abds-owl`.

## Where things are

| | |
|---|---|
| [`docs/RUN-THE-DEMO.md`](docs/RUN-THE-DEMO.md) | the one doc: inventory, deploy, the scene (preflight, the four windows, the commands in order, the narration), the switches |
| [`docs/OPENSHELL-LIMITS.md`](docs/OPENSHELL-LIMITS.md) | what a sandbox costs, what runs out, and how to get one back |
| [`docs/HEADLESS.md`](docs/HEADLESS.md) | running it unattended |
| [`UNVERIFIED.md`](UNVERIFIED.md) | what has never been run, and in what order to attack it |
| [`DECISIONS.md`](DECISIONS.md) | choices made, and why |
| [`docs/scene1-design.md`](docs/scene1-design.md) | the scene's reasoning |
| [`docs/SPIFFE.md`](docs/SPIFFE.md) | the preview path |
| [`docs/SESSION-AUDITOR.md`](docs/SESSION-AUDITOR.md) | scoring an agent's turns, and the per-MCP-call trace graph alongside it |
| [`docs/MQTT.md`](docs/MQTT.md) | sensor reports over a feed, and why they are admitted on the scenario clock |
| [`docs/GARAK-REDTEAM.md`](docs/GARAK-REDTEAM.md) | red-teaming a staff sandbox with EvalHub + Garak -- design only, UNVERIFIED |
