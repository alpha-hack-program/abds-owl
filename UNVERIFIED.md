# Unverified

What was built but never run, and why. Read this before trusting anything in
`helm/`, `scripts/`, `spire/`, `providers/` or `policies/`.

## What the build machine had

| Available | Not available |
|---|---|
| `cargo` 1.97.0-nightly, `rustc` 1.97.0-nightly | an OpenShift cluster |
| `helm` v4.2.2 | Docker, Podman — **both daemons down** |
| `jq`, `git`, `bash` | a Postgres server, local or remote |
| | `openshell` CLI |
| | `shellcheck` |
| | Keycloak, SPIRE |

So: everything that is pure Rust, YAML or JSON was run. Everything that
needs a cluster, a container runtime or a database was not.

---

## Verified

| Check | Result |
|---|---|
| `cargo build --workspace` | clean |
| `cargo test --workspace` | **147 passed, 0 failed** |
| `cargo clippy --workspace --all-targets` | clean, no warnings |
| Every expected value in build prompt section 11 | reproduced as a test — `crates/owl-core/tests/acceptance.rs` |
| Authorization, compartments, leak rule, citations, audit | `crates/owl-core/tests/security.rs` |
| Realm matches the code | `crates/owl-core/tests/realm.rs` reads `keycloak/realm-export.json` |
| `helm lint helm/owl` | passes |
| `helm template helm/owl` | renders, with and without `mcpGateway.enabled` |
| `helm lint policies` | passes (one expected warning: it renders a policy document, not a k8s manifest) |
| `helm template policies` | renders for `sentinel`, `staff`, and the `ddil` variant |
| `jq -e .` on both realm files and the seed | valid JSON |
| `bash -n` on all 17 scripts | all parse |

The acceptance tests go through `Engine::call`, not through the arithmetic
directly, so each one also exercises role checks, the result-id store and the
audit trail.

---

## Not verified

### 1. Container images — **nothing was ever built**

`Containerfile` and `scripts/build-images.sh` are written but have **never
been run**: both Podman and Docker were down. Expect to debug:

- The dummy-crate caching layer, which guesses which crates are libraries
  and which are binaries.
- `cargo fetch --locked` inside UBI, which needs network access at build
  time.
- Whether `ubi9/rust-toolset:latest` is new enough for `rust-version = 1.88`
  and edition 2024. If not, install a toolchain in the builder stage.
- Whether `ubi9/ubi-minimal` needs anything beyond `ca-certificates` for a
  rustls binary.

The nine binaries all build on the host, so this is packaging, not code.

### 2. Postgres — **`PgStore` has never touched a database**

`migrations/0001_owl_schemas.sql` has never been applied and `crates/owl-core/src/pg.rs`
has never run a query. Every test uses `MemStore`.

Likely first failures:

- Column type mismatches between the SQL and the `try_get::<T, _>` calls,
  especially `jsonb` → `serde_json::Value` and `text[]` → `Vec<String>`.
- `EXTRACT(EPOCH FROM (now() - set_at))::double precision` in
  `PgStore::now()`.
- The `ON CONFLICT (id) DO UPDATE` upserts, which assume `id` is the primary
  key on every record table (it is, in the migration).
- Whether `sqlx::migrate!` finds `../../migrations` from the crate root as
  the path in `pg.rs` assumes.

**To close this gap:** run a Postgres, set `DATABASE_URL`, and run the
acceptance suite against `Store::Pg` instead of `Store::memory()`. The only
change needed is in `crates/owl-core/src/testing.rs`.

### 3. The SPIFFE path — preview, and untested end to end

This is the largest unknown, and the build prompt said as much.

| Piece | Status |
|---|---|
| OpenShell `token_grant` credential (PR #1784, v0.1.2) | shipped; the field names in `providers/sentinel-spiffe-profile.yaml` are copied from `examples/spiffe-token-grant-demo/provider-profile.yaml`, never linted |
| Keycloak SPIFFE client authentication | **preview** in RHBK 26.6 |
| `clientAuthenticatorType: client-jwt-spiffe` | **guessed.** The exact authenticator id was not confirmed against the RHBK 26.6 docs — no access to them here. **Check this first.** |
| `spiffe.id` / `spiffe.trust.domain` client attributes | same: plausible, unconfirmed |
| The SPIFFE identity provider pointing at SPIRE's bundle endpoint | not created by any script; `docs/SPIFFE.md` describes it |
| `jwt_svid_audience` for Keycloak | set to the realm URL. Keycloak normally wants its token endpoint as the assertion audience; an SVID audience is a URI, so these may not be the same string. |
| The name of the Keycloak feature flag to enable | **not found.** The prompt asked for it; it could not be confirmed without the docs. |

Run `openshell provider profile lint -f providers/sentinel-spiffe-profile.yaml`
first. That is where this will break first, and it breaks cheaply.

**The hedge:** SPIRE's OIDC Discovery Provider is enabled in
`spire/values-spire-server.yaml`. Keycloak's support for client assertions
from an *ordinary external OIDC issuer* is GA, not preview, so pointing it at
SPIRE's JWKS may get JWT-SVIDs accepted on the supported path. Untested.

**The fallback works differently and is also untested**, but it uses only GA
features: `SENTINEL_AUTH=client-secret` with
`keycloak/realm-sentinel-client-secret.json` and
`providers/sentinel-client-secret-profile.yaml`. A test asserts both paths
grant identical roles and claims.

### 4. SPIRE deployment

`spire/values-spire-server.yaml` and `values-spire-agent.yaml` are drafts.
Every key is marked `[VERIFY]` in the files. In particular:

- The `k8sPsat` node attestor's `serviceAccountAllowList` assumes
  `owl:default`; confirm what the sandbox pods actually run as.
- The parent ID in `scripts/06-register-spire-entries.sh`
  (`.../spire/agent/k8s_psat/owl-cluster/spire-agent`) assumes a cluster name
  of `owl-cluster`.
- The pod-label selector `app.kubernetes.io/name: sentinel-tf1` assumes
  OpenShell labels sandbox pods that way. **It probably does not.** Inspect a
  real sandbox pod before registering anything.

Red Hat's Zero Trust Workload Identity Manager manages these charts on
OpenShift; its CRDs may expect a different shape entirely.

### 5. OpenShell CLI interactions

No `openshell` binary was available, so nothing in `scripts/` that calls it
has run. Unconfirmed:

- `openshell provider profile lint|create` flags and the profile schema.
- `openshell sandbox create --recipe --provider --policy --wait`.
- `openshell sandbox cp`, `exec --detach`, `logs -f`.
- `openshell policy set --policy --wait`, which is what the `ddil` switch
  depends on.
- Whether `--recipe claude-code` can run a non-Claude binary
  (`owl-sentinel-runner`) as its main process, which
  `scripts/08-provision-sentinel.sh` assumes.

Every call does carry `--workspace`, which is upstream's own hardest-won
lesson.

### 6. Envoy configuration

`helm template` renders it; Envoy has never parsed it. Watch for:

- The `jwt_authn` rule list: `/healthz` and `/readyz` are listed before the
  catch-all so probes need no token. Envoy matches rules in order, but
  confirm.
- The RBAC `health` policy, which must let an unauthenticated probe through
  while `role_check` still gates everything else.
- `timeout: 0s` on the route, needed for the long-lived SSE stream on
  `mcp-fusion`. Envoy treats `0s` as no timeout; confirm for your version.
- `envoyproxy/envoy:v1.31-latest` is a floating tag. Pin it.

### 7. The console in a browser

Never loaded. The Rust compiles and the PKCE S256 implementation is tested
against RFC 7636's worked example, but:

- The OIDC round trip against a real Keycloak is untested.
- The SVG map, the SSE subscription and the button flows have never rendered.
- The `owl-console` client's redirect URI in `keycloak/realm-export.json` is
  a placeholder; `scripts/02-deploy-owl.sh` prints the real one and
  **you must add it to Keycloak by hand**.

### 8. The `claude -p` invocation

`ClaudeInvoker` builds a command line with `--mcp-config`,
`--append-system-prompt` and `--allowed-tools`. The flags were not checked
against a Claude Code version, and the `mcp__fusion,mcp__j2_intel,...`
tool-name pattern in `--allowed-tools` is assumed, not confirmed.

Run with `OWL_SENTINEL_DRY_RUN=1` first: the loop then logs the command it
*would* run, so the pre-filter can be demonstrated end to end before any of
this matters.

### 9. `shellcheck`

Not installed. All 17 scripts pass `bash -n`, which catches syntax errors but
not quoting or word-splitting bugs. Run `shellcheck scripts/*.sh` when you
have it.

### 10. Upstream licence

`alpha-hack-program/openshell-demos` at `44b1312` has **no LICENSE file at
its root**. The build prompt said to keep the upstream licence; there was
none to keep. This repository is marked Apache-2.0 (matching
`NVIDIA/openshell`, whose example is also drawn on) and credits upstream in
the README. **Confirm the intended licence with the upstream maintainers
before publishing.**

---

## What to do first, in order

1. `cargo test --workspace` — should stay at 147 green.
2. Build one image: `podman build --build-arg BINARY=owl-mcp-fusion -f Containerfile .`
3. Run a Postgres and point the acceptance suite at `Store::Pg`.
4. `openshell provider profile lint` on both SENTINEL profiles.
5. Deploy with `SENTINEL_AUTH=client-secret` and `OWL_SENTINEL_DRY_RUN=1`.
   That exercises every GA path and leaves only the preview one open.
6. Then, and only then, try SPIFFE.
