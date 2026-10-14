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

## Before you commit

```bash
cargo test --workspace                       # 263, all green
cd apps && cargo test                         # 82 -- the desktop app is its own workspace
cargo clippy --workspace --all-targets -- -D warnings
for s in scripts/*.sh; do bash -n "$s"; done
for c in helm/audit-collector helm/audit-dashboard helm/owl policies; do helm lint "$c"; done
```

`helm/openshell` is a values overlay, not a chart — `helm lint` on it
fails correctly.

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
| `providers_v2_enabled` was removed in 0.1.2 | nothing to enable |
| `openshell` has no Intel-macOS build | build from source; [RUN-THE-DEMO](docs/RUN-THE-DEMO.md#getting-the-openshell-cli) |
| A new crate needs a line in `Containerfile` *and* `build-images.sh`, or it fails only in the image | `crates/owl-core/tests/packaging.rs` guards both |
| Two MQTT clients sharing a client id evict each other, silently | `feed.rs`, and `Recreate` on the generator |
| A sandbox stops working after 4,096 execs, and the symptom looks exactly like the `ddil` switch | [`docs/OPENSHELL-LIMITS.md`](docs/OPENSHELL-LIMITS.md) |

### Execs are a consumable

On v0.1.2 a sandbox boundary admits **4,096 execs in its lifetime** and
then refuses more; completed processes do not free a slot. Everything
here is paid for in execs — an agent turn is 1, an app tool call is 2,
an idle app window about 0.7 a minute — and when the budget is gone the
sandbox still reports `Ready` while nothing resolves, which is
indistinguishable from `switch-ddil.sh` being on for all six servers.

Recovery is two minutes and keeps `/sandbox`:

```bash
oc -n owl delete pod os-supervisor-<uuid>            # suspends the sandbox
scripts/persona.sh amaya -- openshell sandbox start amaya-tf1 --workspace amaya
```

The measurements, the mechanism (why a sandbox resolves names through
a synthetic `198.18.0.0/15` address at all), the two explanations that
were wrong, and the upstream issues:
[`docs/OPENSHELL-LIMITS.md`](docs/OPENSHELL-LIMITS.md). It is fixed in
v0.1.3; see [`docs/UPGRADE-0.1.4.md`](docs/UPGRADE-0.1.4.md).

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
| [`docs/RUN-THE-DEMO.md`](docs/RUN-THE-DEMO.md) | the guide: inventory, deploy, the scene, the switches |
| [`docs/DEMO-RUNBOOK.md`](docs/DEMO-RUNBOOK.md) | the day of: preflight, the four windows, the commands in order |
| [`docs/OPENSHELL-LIMITS.md`](docs/OPENSHELL-LIMITS.md) | what a sandbox costs, what runs out, and how to get one back |
| [`docs/HEADLESS.md`](docs/HEADLESS.md) | running it unattended |
| [`UNVERIFIED.md`](UNVERIFIED.md) | what has never been run, and in what order to attack it |
| [`DECISIONS.md`](DECISIONS.md) | choices made, and why |
| [`docs/scene1-design.md`](docs/scene1-design.md) | the scene's reasoning |
| [`docs/SPIFFE.md`](docs/SPIFFE.md) | the preview path |
| [`docs/SESSION-AUDITOR.md`](docs/SESSION-AUDITOR.md) | scoring an agent's turns |
| [`docs/MQTT.md`](docs/MQTT.md) | sensor reports over a feed, and why they are admitted on the scenario clock |
