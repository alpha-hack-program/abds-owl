# Token exchange on the MCP Gateway

Confirmed live on sandbox341, 2026-11-04. This is additive hardening on top
of the gateway's own per-tool authz (`docs/RUN-THE-DEMO.md`'s "The MCP
Gateway (required)" section, `DECISIONS.md` §8) — that already works
without this. What this adds: instead of forwarding a human's own broad
Keycloak token straight through to whichever backend MCP server they call,
the gateway (Authorino, really) exchanges it first, so the server receives
a token scoped to *itself*, carrying only that server's `tool:<name>`
roles rather than the caller's full `resource_access` across every server.

It is RFC 8693 ("OAuth 2.0 Token Exchange"), what Keycloak calls **Standard
Token Exchange (V2)**. The chart that implements it —
`gitops/instance/mcp-gateway` in the sibling `llm-d-guide` repo — calls it
"Tech Preview, Keycloak-specific — not independently verified end-to-end;
check Authorino's logs on the first real request before trusting it
silently." Treat that caveat as live: the scripts below give you the one
non-invasive way to actually check, and you should run it after any change
near this path, not just once.

## What actually changed, and where

Three things, none of which live in this repo's own Helm chart
(`helm/owl`) — that chart only registers OWL's servers against the
gateway, per `README.md`. The gateway itself, and the chart that owns
`AuthPolicy`/`MCPGatewayExtension`/`Gateway`, live in `llm-d-guide`.

1. **Keycloak, realm `owl`.** The exchanging client is `mcp-gateway-owl`,
   a dedicated client created for exactly this — needs
   `standard.token.exchange.enabled=true`. **Not** `openshell-gateway`
   (OpenShell's own platform/control-plane client, carried over from
   upstream): that was this feature's first iteration, reusing it because
   the sibling keycloak-oidc demo's recipe did. It's service-account-
   enabled with an openly documented demo secret, so anyone could mint
   their own `azp=openshell-gateway` token via a plain client-credentials
   grant without ever touching Authorino — making `azp` worthless as proof
   a request passed through exchange. `mcp-gateway-owl` has
   `serviceAccountsEnabled=false`, `standardFlowEnabled=false`,
   `directAccessGrantsEnabled=false`: nothing legitimately authenticates as
   it except Authorino's token-exchange call. **Every client's** tokens
   need an audience mapper so they already carry `mcp-gateway-owl` in
   their own `aud` — Keycloak's V2 exchange refuses to exchange a token
   that doesn't. The mapper lives on the shared `owl-claims` client
   scope (every client in this realm gets it as a default scope), not on
   `openshell-cli` alone — confirmed live the hard way: the first version
   of this put it only on `openshell-cli` (what sandboxes authenticate
   with), which left `owl-console`'s real browser logins — a *different*
   client — unable to exchange at all. No error anywhere: it just failed
   open, silently, exactly like a wrong secret would (see the section
   below). `keycloak/realm-export.json` now ships both the client and the
   scope-level mapper, so a fresh `scripts/01-deploy-keycloak.sh` import
   has them from the start. `scripts/provision-mcp-gateway-token-exchange.sh`
   is the idempotent path for a cluster that already imported an older
   export — safe to re-run, and it also migrates a cluster still on the
   `openshell-gateway` version or the openshell-cli-only mapper.

2. **A Basic-auth credential secret, `mcp-gateway-exchange-creds-owl`, in
   `kuadrant-system`.** Authorino makes the token-exchange HTTP call
   itself (not the gateway pod), and it only resolves a `sharedSecretRef`
   against its *own* namespace — confirmed `kuadrant-system` on this
   cluster, shared with every other tenant on the gateway, including the
   keycloak-oidc demo's own. The secret holds
   `base64(mcp-gateway-owl:<its client secret>)`, already base64-encoded
   — Authorino sends it verbatim with `Basic ` prepended. Same script
   creates it, reading the client secret live rather than hand-copying it.

3. **`AuthPolicy/mcp-gateway-authz-owl`'s `auth.tokenExchange`, in the
   `llm-d-guide` chart's `extraTenants` entry for `owl`.** This is what
   actually turns the behavior on for OWL's tenant specifically —
   `scripts/deploy-mcp-gateway-tenant.sh` renders and applies it.

Run them in that order:

```bash
scripts/provision-mcp-gateway-token-exchange.sh   # Keycloak + secret
scripts/deploy-mcp-gateway-tenant.sh               # preview (dry-run diff)
scripts/deploy-mcp-gateway-tenant.sh --apply       # apply
oc delete pod -n mcp-gateway-owl -l app.kubernetes.io/name=mcp-gateway   # see below — do not skip this
```

`MCP_GATEWAY_TOKEN_EXCHANGE=false` in `.env` turns it back off on the next
`deploy-mcp-gateway-tenant.sh --apply` without touching anything else in
the tenant block.

## Why `deploy-mcp-gateway-tenant.sh` exists, not a one-off `helm template`

The `llm-d-guide` chart's own `values.yaml` warns: "NEVER use `--set` for
anything under `extraTenants` — Helm replaces the whole list item,
silently dropping even `name`." There is no values file for OWL's tenant
checked in anywhere in `llm-d-guide` — it was applied ad hoc at some point
before this doc existed. So the script reconstructs OWL's **entire**
tenant block every run; that script is now the one place this
configuration lives.

It also has to supply several fields that belong to the **default**
tenant (the keycloak-oidc demo's own), because this is one shared `Gateway`
object and the chart's `required()` checks and defaults don't
differentiate "I'm only touching my own tenant" from "render everything
again." Confirmed the hard way, before this script read them live instead
of guessing:

- `gateway.allowedNamespaces` is a flat list with no merge against
  `extraTenants[].extensionNamespace` — a render that didn't include
  `mcp-gateway-owl` silently dropped OWL's tenant out of every listener's
  `allowedRoutes` on all four listeners (`mcp`, `mcps`, `owl-mcp`,
  `owl-mcps`), not just OWL's own.
- `auth.filterToolList` is chart-default-disabled. The default tenant
  already has it on (its own trusted-headers wristband, unrelated to
  OWL's identically-named-but-differently-scoped one). A render that
  didn't carry this forward would have silently turned it off for the
  *other* demo.

The script discovers both live off the cluster (the Gateway's `mcp`
listener's `allowedRoutes`, the `mcp-gateway-authn` AuthPolicy's
wristband `signingKeyRefs`, the default tenant's `MCPGatewayExtension`)
before rendering, and fails fast if the default tenant doesn't exist yet
(deploy it first — `llm-d-guide`'s own phase guide,
`docs/phases/08-mcp-gateway.md`). It defaults to `oc diff`, not apply —
read the diff before passing `--apply`; it is the only thing standing
between "I changed OWL's tenant" and "I changed the keycloak-oidc demo's
tenant too."

## How to tell it is actually exchanging tokens, not failing open

The chart's own `response.success` CEL falls back to the **original**
Authorization header if the exchange metadata call didn't produce one:

```
('oauth-token-exchange' in auth.metadata &&
 'access_token' in auth.metadata['oauth-token-exchange'])
  ? 'Bearer ' + auth.metadata['oauth-token-exchange'].access_token
  : request.headers['authorization']
```

So a `200` through the gateway proves nothing by itself — a wrong secret,
a wrong client id, or a missing audience mapper all fail silently into
"forward the original token," and the call still works because the
server's own per-tool `RoleReq` check still passes on the un-exchanged
token's `realm_access.roles`. The gateway's AuthPolicy's own authz layer
(`tool-access-check`/`prompt-access-check`) runs on `resource_access`,
which the original token still carries too — nothing about a silent
exchange failure is visible from the response.

**The signal that actually distinguishes the two cases is already
deployed, with no code change**: `Claims.azp` is parsed off every bearer
token the app sees and stored on every audit row
(`crates/owl-core/src/authz.rs`, `store.rs`, `pg.rs`), and
`scripts/audit.sh` already prints it as a column. A human's own token has
`azp=openshell-cli` (what they authenticated with). An exchanged token's
`azp` is `mcp-gateway-owl` (the exchanging client) — Keycloak sets `azp`
to the client that requested the exchange, not the client the original
subject token was issued to.

```bash
scripts/access-token.sh amaya                 # or call a tool via scripts/mcp-inspector.sh amaya
# ...call a tool through owl-mcp.<apps-domain>...
scripts/persona.sh admin run scripts/audit.sh
```

Confirmed live, 2026-11-04, same tool, same user, before/after this
change:

| | `azp` the backend saw |
|---|---|
| amaya → `mcp-j3-ops.get_alert`, before `auth.tokenExchange.enabled` | `openshell-cli` |
| amaya → `mcp-j3-ops.get_alert`, after | `mcp-gateway-owl` |

If a caller's `azp` ever shows their own client (`openshell-cli`,
`owl-console`, ...) where you expected `mcp-gateway-owl`, check in this
order before assuming the whole feature is off:

1. **The broker's own pooled session is stale — see the next section.**
   This is overwhelmingly the likely cause the first time, and after any
   later config change too.
2. **Is the audience mapper actually reaching this specific caller?**
   Confirmed live: it is not enough for *some* client's tokens to carry
   `mcp-gateway-owl` in `aud` — every client that calls through the
   gateway needs it, independently. The mapper lives on the shared
   `owl-claims` client scope for exactly this reason (see above); if
   something ever moves it back onto a single client, every *other*
   client silently goes back to failing open, with no error, the exact
   way `owl-console` did the first time this shipped.
3. Only then, Authorino's own logs in `kuadrant-system` (filtered by
   timestamp or request id; the pod is shared with the keycloak-oidc
   demo's own traffic) for the `oauth-token-exchange` metadata call.

`aud` is **not** a usable signal here: `Claims`/`TokenPayload` in
`crates/owl-core/src/authz.rs` never parses `aud` at all, and nothing logs
the raw Authorization header the backend receives — there is no
non-invasive way to read the exchanged token's actual audience claim with
what is already deployed. `azp` is the check that exists; use it.

## The broker pools backend sessions — restart it after any config change

**The single biggest time sink in standing this up, confirmed live
2026-11-04, cost most of a session to isolate**: `AuthPolicy`,
Authorino, and Keycloak can all be verifiably correct — the exchange HTTP
call succeeding, Authorino computing the right `Bearer <exchanged token>`
header for every single request — and the backend still sees the
*original* un-exchanged token on every call, indefinitely, with no error
anywhere.

The cause is a separate component from Authorino: the MCP Gateway
Operator's own broker pod (`deploy/mcp-gateway` in **each tenant's own
extension namespace** — `mcp-gateway-owl` for OWL, not `kuadrant-system`).
It is a stateful MCP-aware proxy that maintains its own long-lived,
pooled backend session per registered server (confirmed by background
`ping`/health-check log lines against each upstream, independent of any
specific client call — `component=broker sub-component=mcp-manager`). A
session opened before `auth.tokenExchange.enabled` existed — which is any
session this broker already had open when you turn the feature on, since
nothing tears down an existing healthy pooled connection — keeps using
whatever identity it was opened with. Authorino computing a fresh
exchanged header for every new client request doesn't matter: the broker
never asks it again for an already-pooled backend connection.

There is no error, no log line pointing at this, and no reason to suspect
it from the AuthPolicy/Authorino side — everything there is, correctly,
reporting success. The only tell is the audit trail's `azp` staying on
`openshell-cli` forever despite Authorino's own debug logs (`--log-level
debug` on the **`Authorino` CR**, `oc patch authorino authorino -n
kuadrant-system --type=merge -p '{"spec":{"logLevel":"debug"}}'` — not the
Deployment directly, the operator reconciles that back; revert the same
way with `"logLevel":"info"`) showing a correctly-computed exchanged
header on every request.

**Fix**: restart the tenant's broker pod after enabling (or changing
anything about) token exchange:

```bash
oc delete pod -n mcp-gateway-owl -l app.kubernetes.io/name=mcp-gateway
```

Confirmed live: `azp` was `openshell-cli` on every call before this, and
`mcp-gateway-owl` on every call immediately after, with no other change in
between. Do this once after the initial `scripts/deploy-mcp-gateway-tenant.sh
--apply`, and again after any later change to the exchanging client, its
secret, or the audience mapper.

## What this does not do

- It does not change what a human can call — the app's own `RoleReq`
  check and the gateway's `tool-access-check`/`prompt-access-check` are
  unchanged and still the actual authorization boundary. Token exchange
  narrows what the *backend's own token* carries, which matters if a
  compromised server (or something reading its logs) tries to replay the
  token elsewhere — it's scoped to that one server's client now, not the
  caller's full `resource_access`.
- It is not the RFC 8693 **actor-token** exchange described in
  `docs/SPIFFE.md`'s Phase 2 (telling a human's own token from their
  agent's, `sub=amaya, act=her-agent-sandbox`). That is a different use of
  the same RFC, still not built, and this change doesn't get you closer to
  it — the subject token exchanged here is still whatever bearer token the
  caller presented, human or agent alike.

## Demo: proving it, live

A narrated walkthrough, not a script to run unattended — every command
below is meant to be typed and its output read out loud. Needs
`scripts/access-token.sh`/`scripts/persona.sh` on `PATH` from this repo's
root, and the admin sandbox logged in (`scripts/headless-login.sh` if not).
Assumes token exchange is already deployed and the broker already
restarted (the section above) — if `azp` ever comes back `openshell-cli`
unexpectedly partway through, that is the tell to go restart it, not a
sign the demo is broken.

**Beat 1 — amaya's own token already looks suspicious, if you know what
to check.**

```bash
TOKEN="$(scripts/access-token.sh amaya)"
python3 -c "
import sys, json, base64
payload = sys.argv[1].split('.')[1]
payload += '=' * (-len(payload) % 4)   # macOS base64 -d chokes on unpadded JWT segments
print(json.loads(base64.urlsafe_b64decode(payload))['aud'])
" "$TOKEN"
```

Her `aud` already lists `mcp-gateway-owl` *and* every one of the six
servers (`mcp-gateway-owl/mcp-j3-ops`, …) — Keycloak auto-adds a client to
`aud` the moment `resource_access` carries an entry for it, which every
server she holds any role on does. Worth saying out loud: **this is why
`aud` alone is not a security boundary here** — her own, never-exchanged
token already carries the "right" audience for every server she can touch.
What actually changes after exchange is `azp` — who asked Keycloak for
this token — not `aud`.

**Beat 2 — call a tool through the gateway, as her.**

```bash
GW_URL="https://owl-mcp.<apps-domain>/mcp"
HDRS="$(mktemp)"
curl -sS -D "$HDRS" -o /dev/null -X POST "$GW_URL" \
  -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"demo","version":"0.1.0"}}}'
SESSION="$(sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d:[[:space:]]*//p' "$HDRS" | tr -d '\r' | head -1)"
curl -sS -o /dev/null -X POST "$GW_URL" \
  -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' -H "Mcp-Session-Id: ${SESSION}" \
  -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'
curl -sS -X POST "$GW_URL" \
  -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' -H "Mcp-Session-Id: ${SESSION}" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"mcp_j3_ops_get_alert","arguments":{"alert_id":"demo"}}}'
```

**What happens:** a clean `NOT_FOUND` from the app — the call worked. Say
out loud: *this proves nothing about exchange by itself.* A silently
failed, fallen-back-to-the-original-token exchange would look identical
from here — same response, same success. That's the whole reason the next
beat exists.

**Beat 3 — read what the backend actually saw.**

```bash
scripts/persona.sh admin run scripts/audit.sh
```

Find amaya's `mcp-j3-ops.get_alert` row. **Proves it:** `azp` reads
`mcp-gateway-owl` — the dedicated exchange client, not `openshell-cli`
(what she actually logged in with). The backend received a token Keycloak
minted on Authorino's request, not the one she presented.

**Beat 4 — exchange doesn't change who's authorized, only what the token
carries.**

```bash
# amaya: still correctly blocked — order-signer is commander-only
BRUNO_TOKEN="$(scripts/access-token.sh bruno)"
# repeat beat 2's three curl calls, swapping in mcp_j3_ops_sign_order and
# amaya's/bruno's own tokens
```

**What happens:** amaya still gets the gateway's own `tool-access-check`
rejection (she lacks `order-signer`); bruno, who holds it, succeeds — and
`scripts/audit.sh` shows `azp=mcp-gateway-owl` on *his* row too. **Proves:**
the exchange is orthogonal to authorization — `tool-access-check` still
runs on the original token's `resource_access` before any exchange
happens; exchange only narrows what reaches the backend afterward.

**Beat 5 — the honest part: this does not yet stop a direct caller.**

```bash
scripts/persona.sh admin run bash -c \
  'source scripts/lib-owl.sh; mcp_tool_call mcp-j3-ops "'"${TOKEN}"'" get_alert "{\"alert_id\":\"direct\"}"'
```

This bypasses the gateway entirely — straight to the server's own Envoy
sidecar, from inside the admin sandbox, with amaya's own raw token.
**What happens:** it works, identically to Beat 2's result, and
`scripts/audit.sh` shows this row with `azp=openshell-cli`. **Say this out
loud, don't skip it:** token exchange today narrows what the *gateway
path* hands to the backend; it does not yet block the *direct* path, which
remains exactly as open as it was before any of this — by design, per
`DECISIONS.md` §8, the gateway is additive hardening, not a replacement for
direct access. Closing the direct path would need the backend to reject
any token whose `azp` isn't the exchange client (`mcp-gateway-owl`) — a
real, separate hardening step, not yet built, and one that would need its
own decision about whether direct access (which several of this repo's own
`scripts/demo-*.sh` rely on) gets retired or kept for an ops/admin carve-out.
