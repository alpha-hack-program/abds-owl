# SENTINEL's identity: SPIFFE, and why it is preview

> **Status: preview.** Nothing in this document has been run against a
> cluster. Read `../UNVERIFIED.md` section 3 before relying on any of it.

## The problem

Every other identity in this scene belongs to a person. Amaya, Bruno, Celia and
`diego` log into Keycloak through a browser, and OpenShell holds an offline
refresh token for each of them. SENTINEL has no person behind it.

Upstream's onboarding assumes a human at a browser. The obvious workaround —
a Keycloak service account with a client secret — puts a static credential
inside the most autonomous component in the system. Anyone who can read the
pod can copy it and raise alerts from anywhere.

## The shape

SPIFFE answers *"which workload is this?"*. Keycloak answers *"which person
is this?"*. They meet at the token endpoint:

```
SPIRE attests the pod: namespace, service account, image
  │
  ├─> issues a JWT-SVID for spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1
  │
  └─> the OpenShell supervisor presents it to Keycloak as an
      RFC 7523 client assertion for client owl-sentinel-tf1
        │
        └─> Keycloak returns an access token carrying the owl-sentinel
            composite role and unit=TF-1, nation=ESP, compartments=[]
              │
              └─> the supervisor injects it as Authorization: Bearer ...
                  on egress to the five MCP servers
```

The agent process never sees the SVID or the token. The sandbox policy denies
it `/run/spiffe` and `/run/spire`; the injection happens outside it.

## What this buys

1. **No secret exists to steal.** SENTINEL's identity comes from attestation.
   A tampered image, in the wrong namespace or under the wrong service
   account, fails attestation, gets no SVID, and can never raise an alert.
2. **The audit trail names the workload.** Every row records `azp`, so an
   after-action review distinguishes SENTINEL from the console from a
   sandbox.
3. **Federation later maps onto SPIFFE federation.** Each nation runs its own
   trust domain — `esp.owl`, `pol.owl` — and they exchange trust bundles.
   Allied systems verify each other's workloads without sharing a CA, which
   is the same shape as a mission network where nations join without merging
   their systems.

## What it does not buy

- **A SPIFFE ID is not a user.** It cannot make a workload "act as Bruno".
  Person-scoped access still comes from Keycloak.
- **Sandbox-to-sandbox calls stay off.** OpenShell has an open proposal
  (#2143) for SVID-authenticated calls between sandboxes. Even when it lands,
  the alert board stays the data boundary between SENTINEL and STAFF; at
  most SENTINEL could send a contentless "wake up" ping.
- **It is not needed for one cluster.** Projected Kubernetes service account
  tokens with a custom audience give similar workload authentication with far
  less machinery. SPIRE pays off across multiple clusters, VMs, or in the
  federation phase.

## The four pieces, and what is known about each

### 1. SPIRE on OpenShift — plausible

Red Hat's **Zero Trust Workload Identity Manager** is the SPIRE distribution
for OpenShift. `../spire/values-spire-server.yaml` and
`values-spire-agent.yaml` are drafts of the underlying Helm chart's values;
the operator may want a different shape entirely. Trust domain `esp.owl`.

### 2. Registering the sandbox — needs inspection first

`../scripts/06-register-spire-entries.sh` registers
`spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1` with selectors for namespace,
service account and a pod label.

**The pod label selector is a guess.** Look at a real OpenShell sandbox pod
before running it:

```
oc -n owl get pods --show-labels
```

A selector that does not match produces no SVID and no useful error. This is
upstream's own warning, and it is worth repeating.

### 3. Keycloak — the preview, and the open question

The build prompt asked for the exact name of the Keycloak feature flag that
enables SPIFFE client authentication in the Red Hat build of Keycloak 26.6.
**It could not be confirmed**: the RHBK 26.6 documentation was not reachable
from the build environment. Find it before deploying.

`../keycloak/realm-export.json` sets, on the `owl-sentinel-tf1` client:

```json
"clientAuthenticatorType": "client-jwt-spiffe",
"attributes": {
  "spiffe.id": "spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1",
  "spiffe.trust.domain": "esp.owl"
}
```

**All three of those strings are guesses.** Check them against the RHBK 26.6
docs; they are the single most likely thing to be wrong in this repository.

You also need a SPIFFE identity provider in the realm, pointing at SPIRE's
bundle endpoint for `esp.owl`. No script creates one, because its shape is
unknown.

#### The hedge worth trying first

Keycloak's SPIFFE client authentication is **preview**. Its support for
client assertions from an **ordinary external OIDC issuer** is **GA**.

SPIRE's OIDC Discovery Provider publishes a standard JWKS for the trust
domain, and it is enabled in `../spire/values-spire-server.yaml`. So it may
be possible to configure Keycloak with SPIRE as a plain external issuer and
have it accept JWT-SVIDs on the supported path — no preview feature at all.

If it works, it is strictly better: GA rather than preview, and one less
thing to explain. It is untested. Try it before the preview feature.

### 4. OpenShell's token grant — shipped, but pointed somewhere new

The `token_grant` dynamic credential merged in PR #1784 and ships in v0.1.2,
with `examples/spiffe-token-grant-demo`. `../providers/sentinel-spiffe-profile.yaml`
copies that example's field names exactly. The one difference is the
`token_endpoint`: the example points at a toy Node issuer, this points at
Keycloak.

That difference is the whole untested surface. Specifically,
`jwt_svid_audience` is set to the realm URL, but Keycloak normally expects
its **token endpoint** as a client assertion's audience, and an SVID audience
is a URI that SPIRE must be willing to mint. These may not be the same
string. Expect to adjust.

Lint it first — it is the cheapest failure available:

```
openshell provider profile lint -f providers/sentinel-spiffe-profile.yaml
```

## The fallback

`SENTINEL_AUTH=client-secret` uses only GA features:

```
scripts/07-sentinel-identity.sh     # with SENTINEL_AUTH=client-secret
  keycloak/realm-sentinel-client-secret.json
  providers/sentinel-client-secret-profile.yaml
```

Both paths produce tokens with **identical roles and claims**; a test in
`crates/owl-core/tests/realm.rs` asserts it. Only the proof of identity
differs.

It is a fallback, not an equivalent. A static secret is exactly what the rest
of this design avoids — but a demo that does not run proves nothing, so the
fallback exists and is one environment variable away.

**Recommended order:** get everything working on the fallback first. Then
try the external-issuer hedge. Then the preview feature.

## Phase 2: telling an agent from its human

Not built. The hook is in place: the audit trail records `azp` and any `act`
claim, and `Claims` carries `act` through.

With an RFC 8693 token exchange using the sandbox's SVID as the actor token,
a token would say *sub = amaya, act = her agent sandbox*. Then `sign_order`
and `request_fire_support` could require a human's own session with no agent
actor — and even an agent running under **Bruno's** identity could not sign.

That turns "the agent drafts, the human decides" from a role split into a
cryptographic one. Today the separation holds because Amaya's roles do not
include `order-signer`; it would not hold against an agent running as Bruno.

Keycloak's token-exchange support for actor tokens is version-dependent.
Verify before relying on it.
