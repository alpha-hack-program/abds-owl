# Upgrading OpenShell 0.1.2 → 0.1.4

The brief for this branch, written *before* the work.

> **Status, 2026-10-14.** Done as **blue/green** rather than in place:
> namespace `owl-v4`, realm `owl-v4`, OpenShell 0.1.4, standing beside
> the 0.1.2 `owl` environment, which is still running. Rollback is "keep
> using `owl`" — which matters, because this page's own rollback plan
> was never tested.
>
> **The central claim is proven:** 0.1.2 stopped at exactly 4,096 execs,
> 0.1.4 completed 4,100. See [`OPENSHELL-LIMITS.md`](OPENSHELL-LIMITS.md).
>
> Three corrections to this page, each found by doing it:
>
> - **The proof loop below cannot work as written.** It says "a throwaway
>   sandbox, not amaya's" but spells `scripts/owl-app.sh amaya --`, and
>   that maps persona to sandbox through a compile-time table — `amaya`
>   is always `amaya-tf1`. Use `scripts/exec-cap-probe.sh`.
> - **The predicted error string is wrong.** Not "boundary generation
>   exec request limit reached" but `exec relay closed before the command
>   reported an exit status`, under `The service is currently
>   unavailable` — which names neither execs nor a limit.
> - **The chart upgrade is cluster-scoped but cannot collide.** Its only
>   cluster-scoped objects are a ClusterRole/Binding named for the
>   namespace, and it ships no CRDs. The real risk was ours: a flat
>   `ClusterSPIFFEID` name, now fixed.
>
> What is still not done is in [`UNVERIFIED.md`](../UNVERIFIED.md) —
> chiefly the six switches.

## Why

[`OPENSHELL-LIMITS.md`](OPENSHELL-LIMITS.md) in full. In one line: a
sandbox boundary on v0.1.0–v0.1.2 admits **4,096 execs in its
lifetime** and then refuses more, completed processes do not free a
slot, and there is no configuration knob. Fixed by
[#4105](https://github.com/NVIDIA/OpenShell/pull/4105) — *"replace
lifetime exec cap with retry deadlines"* — which shipped in **v0.1.3**
(2026-10-09). **v0.1.4** is current (2026-10-13) and is the target.

Both charts exist and are pullable — checked 2026-10-14, so this is
not blocked on a release:

```console
$ helm show chart oci://ghcr.io/nvidia/openshell/helm-chart --version 0.1.4
version: 0.1.4   appVersion: 0.1.4
```

Everything in this demo is paid for in execs: an agent turn is 1, an
app tool call is 2, an idle desktop window about 0.7 a minute. Two
sandboxes were spent on 2026-10-13 and the symptom — sandbox `Ready`,
nothing resolves — is indistinguishable from the `ddil` switch. The
workarounds are in (`FEED_RETRY_MIN` in
`apps/owl-app-router/src/mcp.rs`, `pollInterval` in
`crates/owl-console/static/index.html`); the upgrade removes the need
for them.

Secondary, from the same release range: [#4319](https://github.com/NVIDIA/OpenShell/issues/4319)
(FD exhaustion preparing the Landlock baseline — execs fail while the
sandbox stays `Ready`) is also fixed in v0.1.3.

## Where the version is pinned

```bash
grep -rn "0\.1\.2" .env .env.example scripts/ docs/ helm/ --include='*.sh' \
     --include='*.yaml' --include='*.md' --include='.env*'
```

Known, at the time of writing:

| | |
|---|---|
| `.env` / `.env.example` | `OPENSHELL_CHART_VERSION=0.1.2` — **no `v` prefix** |
| `scripts/02-install-openshell.sh` | consumes it: `helm upgrade --install openshell oci://ghcr.io/nvidia/openshell/helm-chart --version "${OPENSHELL_CHART_VERSION}"` |
| the CLI | `openshell 0.1.2`, installed per [RUN-THE-DEMO](RUN-THE-DEMO.md#getting-the-openshell-cli). **No Intel-macOS build — build from source** |
| the supervisor image | `ghcr.io/nvidia/openshell/supervisor:0.1.2`, chosen by the chart, not pinned here |
| prose | `AGENTS.md` ("`providers_v2_enabled` was removed in 0.1.2"), `DECISIONS.md`, `docs/*.md` |

Gateway and CLI should move together. A CLI that is a minor version
behind its gateway has not been tested here.

## What to watch for

Each of these is a thing this repository has already been bitten by;
the upgrade is where they would bite again.

- **The realm must exist before the chart.** Ordering in
  `scripts/02-install-openshell.sh`. A `helm upgrade` in place may not
  re-run whatever depended on that ordering.
- **Re-importing a realm orphans every workspace membership**, because
  they are keyed by Keycloak subject UUID. If the upgrade touches
  Keycloak at all, re-run `scripts/05-onboard-human.sh` for amaya and
  bruno and confirm with `scripts/persona.sh list`.
- **`clientScopes` in a realm import replaces Keycloak's built-ins**,
  including `roles`. `realm_sanitize` in `scripts/lib-owl.sh` exists
  for this.
- **Sandbox pods are `imagePullPolicy: IfNotPresent`.** Change image
  content, change the tag.
- **Existing sandboxes keep their old boundary.** The four Sandbox CRs
  (`owl-admin`, `amaya-tf1`, `bruno-tf1`, `sentinel-tf1`) were created
  by 0.1.2. Expect to recreate them, and check whether the suspend/
  start cycle in `OPENSHELL-LIMITS.md` is enough — if it is, say so
  there.
- **Coexistence.** The `keycloak-oidc` demo shares this cluster and
  also runs OpenShell. OWL owns realm `owl`, namespace `owl`, SPIRE
  namespace `owl-spire`. **The chart upgrade may be cluster-scoped** —
  check before assuming the other demo is unaffected, and tell whoever
  owns it. v0.1.3 includes "make cluster-scoped RBAC optional", which
  is worth reading in that light.
- **SPIFFE.** SENTINEL authenticates to Keycloak with an attested
  SVID and no static secret, through `providerTokenGrants.spiffe`.
  Check the 0.1.3/0.1.4 notes for changes to provider token grants
  before assuming step 08 still works. See [`SPIFFE.md`](SPIFFE.md).

## Done looks like

Not "the chart installed". The six switches are the test, because
they are the only thing that exercises authority end to end.

1. `cargo test --workspace` 263, `cd apps && cargo test` 82, clippy
   clean on both, `bash -n` over `scripts/*.sh`, `helm lint` on the
   four charts.
2. `scripts/headless-login.sh` then `scripts/persona.sh list` — three
   people logged in as themselves.
3. [`RUN-THE-DEMO.md`](RUN-THE-DEMO.md#before-the-audience-arrives)'s
   preflight passes, including the exec-budget check (`401` from Envoy).
4. An agent turn with its MCP tools: `scripts/persona.sh amaya agent
   "say ready"`, and the desktop app's panel reporting **6 servers**.
5. All six switches, per [Part IV](RUN-THE-DEMO.md#part-iv--the-switches).
6. **The exec cap is gone.** This is the point of the branch, so prove
   it rather than assuming the release notes:

   ```bash
   # 4,097 execs. On 0.1.2 this fails near the end with
   # "boundary generation exec request limit reached".
   for i in $(seq 1 4100); do
     scripts/owl-app.sh amaya -- /usr/bin/true >/dev/null 2>&1 || { echo "failed at $i"; break; }
   done
   ```

   Do this in a throwaway sandbox, not amaya's. Expect it to complete.
7. Then undo the workarounds, or decide to keep them and say why in
   `DECISIONS.md`. They are not wrong on 0.1.4 — a one-second
   reconnect loop is still a retry storm and a 15-second poll is still
   a poll — but their *justification* changes, and a comment that
   cites a limit that no longer exists is a comment that will mislead
   someone.
8. Update: `.env.example`, `AGENTS.md`, `DECISIONS.md`,
   `OPENSHELL-LIMITS.md` (say which versions the finding applies to,
   in the past tense), `RUN-THE-DEMO.md`, and `UNVERIFIED.md` with
   whatever this branch did not get to.

## Rolling back

`.env` back to `0.1.2`, re-run `scripts/02-install-openshell.sh`, and
re-provision the sandboxes. Worth confirming early that this works
rather than discovering it is needed and untested.
