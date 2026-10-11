# SENTINEL's identity: SPIFFE, and why it is preview

> **Status: preview, and chosen deliberately.** This is an advanced demo,
> not production: SENTINEL runs on SPIFFE because attestation instead of a
> static secret is the argument, and a preview feature is an acceptable
> price for making it true. The Keycloak configuration was corrected against
> upstream's reference implementation on 2026-10-11; see section 3. Nothing
> here has yet run against a cluster — read `../UNVERIFIED.md` section 3.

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

The agent process never sees the SVID or the token, and on a real cluster
that turns out to be true for a stronger reason than the policy.

**A sandbox is two pods.** Verified on sandbox341:

| Pod | Image | Holds |
|---|---|---|
| `sentinel--sentinel-tf1` | `owl-sentinel-sandbox` | the agent |
| `os-supervisor-<sandbox-id>` | `openshell/supervisor:0.1.2` | the SVID and the token |

The Workload API socket is `/spiffe-workload-api/spire-agent.sock` and it
is mounted into the *supervisor*. So the agent cannot reach it by pod
separation, before any filesystem policy is considered. The policy's
allow-list omission is a second line, not the only one -- which is just as
well, given `landlock: compatibility: best_effort` may not enforce.

Note the path: **not** `/run/spiffe`, which earlier drafts of this document
and the policy comment both named. The allow-list denies both, but a
verification command aimed at `/run/spiffe` proves nothing, because nothing
was ever going to be there.

**Both halves checked, 2026-10-11, and they hold independently.**

*Pod separation.* The agent pod carries six volumes and
`spiffe-workload-api` is not among them -- the socket is mounted into the
supervisor and nowhere else. Inside the sandbox the path does not exist:

```
$ ... exec -n sentinel-tf1 -- ls -la /spiffe-workload-api
ls: cannot access '/spiffe-workload-api': No such file or directory
```

Note *No such file*, not *Permission denied*. The agent is not being
refused the credential; there is nothing there to refuse.

*Landlock.* The policy sets `compatibility: best_effort`, which would
silently not enforce on a kernel without Landlock -- so it was worth
proving rather than assuming. On this cluster
(`5.14.0-687.48.1.el9_8`) it enforces:

```
$ ... -- ls /var/lib        # not in the allow-list
ls: cannot open directory '/var/lib': Permission denied
$ ... -- ls /sandbox        # read_write in the policy
lost+found  mcp.json  sentinel-runner.log
```

So the credential is out of the agent's reach twice over, and the
stronger of the two reasons is the one that needs no kernel feature.

## What this buys

1. **No secret exists to steal.** SENTINEL's identity comes from attestation:
   nothing is stored that copying a pod would yield.

   Be precise about *what* is attested, because an earlier version of this
   line said "a tampered image … gets no SVID" and that is **not what the
   selectors check**. Workload attestation here is:

   | Layer | Checks |
   |---|---|
   | Node | the SPIRE agent's own namespace and service account, via a projected SA token (`k8sPsat`) |
   | Workload | `k8s:ns:owl`, `k8s:sa:openshell-sandbox`, **and a pod-level selector** |

   The first two are shared by every sandbox in the namespace, so the
   pod-level selector is doing all the work of distinguishing SENTINEL.
   That is why `scripts/07` refuses to run without one.

   An image selector would not close the remaining gap either, because the
   process that opens the Workload API socket is the **OpenShell
   supervisor**, not SENTINEL's own container — the agent is denied
   `/run/spiffe` on purpose. The supervisor's image is the same in every
   sandbox.

   So the honest claim is narrower and still worth making: *an attacker who
   cannot create a pod matching SENTINEL's selectors in this namespace
   cannot obtain its identity, and there is no secret anywhere that would
   let them skip that.* What stops a forged `sentinel-tf1` from existing in
   the first place is OpenShell's own authorization over workspaces and
   sandboxes — not SPIRE.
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

### 3. Keycloak — settled, 2026-10-11

This section used to say the configuration could not be confirmed and that
three strings were guesses. **All three were wrong.** They are now corrected
against upstream's own reference implementation — Keycloak's
[`keycloak-playground/federated-client-authentication/spiffe`][pg] and the
[*Federated client authentication*][blog] announcement.

What was wrong, and what it is:

| Was | Is |
|---|---|
| `clientAuthenticatorType: "client-jwt-spiffe"` | `"federated-jwt"` |
| `attributes: { "spiffe.id": …, "spiffe.trust.domain": … }` | `{ "jwt.credential.issuer": "spiffe", "jwt.credential.sub": "spiffe://esp.owl/…" }` |
| no identity provider, "shape unknown" | `providerId: spiffe`, config `trustDomain` + `bundleEndpoint` |
| feature flag unknown | **two** flags: `client-auth-federated` **and** `spiffe` |

Keycloak did not add a new client authenticator for SPIFFE. It added
**federated client authentication** — a client presenting a
`client_assertion` signed by a registered identity provider — and SPIFFE is
one flavour of it, alongside OIDC and Kubernetes service accounts.

The reference configuration, from the playground, is three commands:

```bash
kcadm create identity-provider/instances -r owl \
  -s alias=spiffe -s providerId=spiffe \
  -s config='{"trustDomain":"spiffe://esp.owl","bundleEndpoint":"https://…:8443"}'

kcadm create clients -r owl -s clientId=owl-sentinel-tf1 \
  -s serviceAccountsEnabled=true -s clientAuthenticatorType=federated-jwt \
  -s attributes='{"jwt.credential.issuer":"spiffe",
                  "jwt.credential.sub":"spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1"}'

# and the server started with
--features=client-auth-federated,spiffe
```

Four details that are easy to get wrong, and each fails quietly:

- **`trustDomain` carries the `spiffe://` scheme.** The IdP config wants
  `spiffe://esp.owl`, not `esp.owl`. The SPIRE server's own `trust_domain`
  is the bare form. Both appear in this repo and they are not the same
  string.
- **A JWT-SVID has no `iss` claim.** The `sub` carries the trust domain
  *and* the path — `spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1` — and
  `spiffe://esp.owl` stands in for the issuer. That is why the client is
  matched on `jwt.credential.sub` and why the Keycloak client id
  (`owl-sentinel-tf1`) is free to differ from the SPIFFE path.
- **The bundle endpoint is not the OIDC JWKS.** Keycloak reads SPIRE's
  *federation bundle endpoint*, whose JSON carries `spiffe_sequence` and
  `spiffe_refresh_hint` and omits `alg`. `../spire/values-spire-server.yaml`
  now enables it. Pointing Keycloak at the OIDC Discovery Provider instead
  fails as if the keys were wrong.
- **Keycloak must trust that endpoint's TLS certificate.** The playground
  passes `--truststore-paths`; the CR in `../keycloak/keycloak-instance.yaml`
  uses `spec.truststores`, from the `spire-bundle-ca` secret.

Both flags are required. With only `client-auth-federated`, the realm
imports happily and the identity provider is rejected as an unknown
`providerId` — which reads like a typo rather than a missing feature.

[pg]: https://github.com/keycloak/keycloak-playground/tree/main/federated-client-authentication/spiffe
[blog]: https://www.keycloak.org/2026/01/federated-client-authentication

#### Still unverified

- **Whether RHBK 26.6 ships the `spiffe` feature at all.** Upstream keeps it
  preview until the OAuth SPIFFE Client Authentication draft is final; the
  OIDC and Kubernetes flavours went supported in 26.6. A Red Hat build may
  carry it, gate it, or omit it. This is now the single open question, and
  it takes one command on the cluster to answer.
- **`spec.truststores`** on the RHBK 26.6 Keycloak CR — the field exists,
  the exact sub-shape should be checked against the operator's CRD.
- The playground runs Keycloak **nightly**, so `federated-jwt` is confirmed
  for upstream main rather than for 26.6 specifically.

#### The hedge, if the preview is not there

Federated client authentication from an **ordinary external OIDC issuer** is
**supported** in 26.6 — it is only the SPIFFE flavour that is preview. SPIRE's
OIDC Discovery Provider publishes a standard JWKS, and it is still enabled in
`../spire/values-spire-server.yaml`.

So if `spiffe` turns out to be unavailable, registering SPIRE as a plain
`oidc` identity provider should accept the same JWT-SVIDs on the supported
path. That changes `providerId` and the IdP config; the client,
`federated-jwt`, and the provider profile stay as they are.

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

## The node-level change, and the isolation it demands

SELinux refuses the Workload API socket, and this is the one part of the
SPIFFE path that cannot be fixed inside OWL.

SPIRE's agent creates the socket `srwxrwxrwx` but labelled
`container_var_run_t`. An ordinary container is `container_t`, which the
base policy does not allow to write that type of `sock_file`:

```
avc: denied { write } for comm="tokio-rt-worker" name="spire-agent.sock"
  scontext=system_u:system_r:container_t:s0:c20,c30
  tcontext=system_u:object_r:container_var_run_t:s0 tclass=sock_file
```

Nothing in the symptoms says SELinux. Mode 0777 makes it look like it
cannot be permissions; OpenShell reports *"failed to connect to SPIFFE
Workload API endpoint"*; the sandbox sees a **502 from its own egress
proxy**. What identifies it as environmental is that the SPIRE chart's own
OIDC discovery provider fails in exactly the same way.

OpenShell 0.1.2 exposes no `securityContext` for supervisor pods, so the
usual remedy — `seLinuxOptions` on the consumer — is unavailable.

### Why a DaemonSet rather than a MachineConfig

A MachineConfig is the conventional way to change node state and would
work. Two reasons it is not what `scripts/06` installs:

- It triggers a **rolling reboot of every node**, and this cluster is
  shared with the `keycloak-oidc` banking demo. The tidier mechanism is
  the more disruptive one here.
- `semanage fcontext` alone does not fix it anyway. `/run` is tmpfs, and
  a file's label at creation comes from the creating process and its
  parent directory, not from `file_contexts` — which only applies on a
  relabel. Making it stick needs a policy module with a
  `type_transition`, or a periodic `restorecon`.

`spire/socket-relabel-daemonset.yaml` is that periodic relabel, minus the
reboot: a small privileged DaemonSet that re-applies the label whenever
the socket reappears. **Proven durable** — the agents were restarted, the
new sockets came back wrongly labelled, the DaemonSet corrected them
within 15 seconds, and SENTINEL's token grants never failed.

### What it does and does not weaken

It changes **no SELinux policy**. One path's label, on nodes running a
SPIRE agent. No other workload's permissions change, which is why no
isolation is needed to protect *other* workloads from it.

It does **not** weaken SPIFFE. Reaching the Workload API is not an
identity: SPIRE still attests the caller by pod UID against the registered
selectors, and a pod that does not match gets no SVID. Reachability is the
socket's entire purpose.

### Isolation — required for anything past a demo

What it does mean is that **any pod able to mount that socket can talk to
the Workload API**. On this cluster that is already gated twice: the
inline CSI volume needs a namespace at pod-security `privileged`, and the
SPIRE entry still has to match. But "gated twice by accident of
configuration" is not a security boundary anyone should rely on.

> **For anything beyond a demo, fence OWL onto its own nodes.** Taint
> them, give OWL's workloads the matching toleration, and keep unrelated
> workloads off the machines where the Workload API socket is reachable
> and the namespace runs at `privileged`.

Deliberately **not** done here: this is a demo on a shared sandbox
cluster, and adding a taint would displace the banking demo for no
demonstrative gain. It is a documented obligation, not an optional
hardening step — the design argument of this whole repository is least
privilege, and a node where anything may be scheduled alongside an
attestation socket is the one place that argument is weakest.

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

**Recommended order:** get everything working on the fallback first, so that
a failure in the SPIFFE path is unambiguous rather than one of a dozen
things that could be wrong. Then the preview feature. Then, only if RHBK 26.6
turns out not to carry it, the external-issuer hedge.

That order is about *debugging*, not about which one ships. SPIFFE is the
intended identity for SENTINEL; the secret is scaffolding.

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
