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
cargo test --workspace                       # 242, all green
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
| A sandbox stops working after a few thousand execs, and the symptom looks exactly like the `ddil` switch | below |

### Execs are a consumable, and a spent sandbox looks like DDIL

Symptom: every call out of one sandbox fails with

```text
curl: (6) Could not resolve host: mcp-fusion.owl.svc.cluster.local
```

100% of the time, while another sandbox is fine and the pod still
reports `Ready`. It reads as cluster DNS. It is not — and it reads
even more like `switch-ddil.sh`, because **degradation in this demo
is implemented as DNS removal**: take a host out of the sandbox
policy and the name stops resolving. A spent sandbox is
indistinguishable from the ddil switch being on for all six servers
at once, which is how this was misdiagnosed twice.

**The cap is on execs, not on names.** OpenShell v0.1.0 through
**v0.1.2 — which is what this cluster runs** — retains every admitted
exec request id for the life of the sandbox boundary and rejects new
work after 4,096. Completed processes do not free a slot. Upstream
[NVIDIA/OpenShell#4103](https://github.com/NVIDIA/OpenShell/issues/4103),
fixed by
[#4105](https://github.com/NVIDIA/OpenShell/pull/4105) ("replace
lifetime exec cap with retry deadlines"), which shipped in **v0.1.3**
on 2026-10-09. There is no knob: the fix is the upgrade.

So count execs, because everything here is paid for in them:

| | execs |
|---|---|
| one agent turn (`claude -p …`) | **1** |
| one MCP tool call from the app | **2** — initialize, then the call |
| the SSE feed | 1 per 300s generation |
| a visible app window, idle | ~0.7 a minute, since `pollInterval` |

A window polling at the old 15s/30s was 6 execs a minute, or 4,096 in
about eleven hours. The feed's old flat one-second reconnect was one a
second — the whole budget in **68 minutes**, which is what happened on
2026-10-13.

**What is NOT the problem,** having cost an hour to get wrong: the
supervisor republishing a DNS mapping it already has. Each publication
carries a new `mapping_id` for an unchanged name and synthetic
address, which looks like a leak and is specified behaviour — policy
DNS mappings expire (30s) and a re-resolution publishes a replacement,
with "an opaque mapping ID and generation distinct from policy
generation"
([#2712](https://github.com/NVIDIA/OpenShell/issues/2712)). Counting
`CONFIG:PUBLISHED` tells you how busy a sandbox has been, not how much
life it has left.

**Recovery, about two minutes, keeping `/sandbox`, the uploads and the
OpenShell registration:**

```bash
oc -n owl delete pod os-supervisor-<uuid>            # suspends the sandbox
scripts/persona.sh amaya -- openshell sandbox start amaya-tf1 --workspace amaya
```

The name is positional; `-n` is not accepted by `start`. Deleting only
the supervisor takes the sandbox pod with it and leaves the `Sandbox`
CR in `SandboxSuspended` — expected, and `start` brings both back with
the same UUIDs.

Related upstream faults in the same subsystem, all worth recognising
because they present as "sandbox is Ready and nothing works":
[#3642](https://github.com/NVIDIA/OpenShell/pull/3642) (stalled relays
exhaust the shared HTTP/2 connection window and DNS answers stop —
merged before v0.1.2, so we have it),
[#4319](https://github.com/NVIDIA/OpenShell/issues/4319) (FD
exhaustion preparing the Landlock baseline, fixed 2026-10-09),
[#3577](https://github.com/NVIDIA/OpenShell/issues/3577) (an unlisted
hostname kills the policy boundary; still open).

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
| [`docs/HEADLESS.md`](docs/HEADLESS.md) | running it unattended |
| [`UNVERIFIED.md`](UNVERIFIED.md) | what has never been run, and in what order to attack it |
| [`DECISIONS.md`](DECISIONS.md) | choices made, and why |
| [`docs/scene1-design.md`](docs/scene1-design.md) | the scene's reasoning |
| [`docs/SPIFFE.md`](docs/SPIFFE.md) | the preview path |
| [`docs/SESSION-AUDITOR.md`](docs/SESSION-AUDITOR.md) | scoring an agent's turns |
| [`docs/MQTT.md`](docs/MQTT.md) | sensor reports over a feed, and why they are admitted on the scenario clock |
