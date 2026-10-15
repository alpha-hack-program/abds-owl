# SENTINEL's identity: SPIFFE, step by step

> **Status: running on OpenShell 0.1.4, 2026-10-15** (namespace `owl-v4`,
> realm `owl-v4`), and on 0.1.2 before that. Getting it onto 0.1.4 took two
> fixes, one of them ours and long-standing — see [Two things that broke it
> on 0.1.4](#two-things-that-broke-it-on-014). **One consequence you must
> know before demonstrating anything:** the `binaries:` list SENTINEL's
> profile now requires also composes a group that grants network
> authorization, so **`switch-ddil.sh` no longer cuts SENTINEL off**.
>
> **Status: running, 2026-10-11, on cluster sandbox341.** SENTINEL holds no
> static secret. SPIRE attests its sandbox supervisor, the supervisor
> exchanges a JWT-SVID at Keycloak for an access token carrying the
> `owl-sentinel` role, and the model raised `ALR-0001` at HIGH on that
> token. One half of the Keycloak side is still a **preview** feature, and
> that was chosen deliberately — see [What is still preview, and why that
> is fine](#what-is-still-preview-and-why-that-is-fine). Everything below
> describes what happened, not what should happen; `../UNVERIFIED.md`
> records it in the order it was found.

## Two things that broke it on 0.1.4

Both produce the same useless symptom — the runner retrying every 15s and
the supervisor saying nothing more than that a grant failed — so they are
worth recognising separately.

### 1. The namespace was hardcoded in the realm. Ours, and older than the upgrade.

`keycloak/realm-export.json` carried

```json
"jwt.credential.sub": "spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1"
```

and `scripts/01-deploy-keycloak.sh` substituted the console host, the
bundle endpoint and the trust domain into that file — but **never the
namespace**. So the Keycloak client expects a subject in namespace `owl`
wherever it is deployed, while SPIRE issues the supervisor an SVID naming
the namespace it actually runs in. They differ, Keycloak rejects the
client assertion, and the supervisor logs

```text
WARN openshell_supervisor_network::l7::token_grant_injection: Token grant failed
```

with no reason attached. Nothing anywhere names the namespace, and the
supervisor never dials Keycloak in a way the sandbox's OCSF log shows, so
there is no request to inspect either.

Invisible for as long as `OPENSHELL_NAMESPACE` is `owl`, which it had been
on every run this project had ever done. It surfaced the first time a
second environment went up in `owl-v4`.

The export now carries `/ns/<namespace>/` and `scripts/01` substitutes it.
`the_registration_script_builds_the_spiffe_id_the_realm_expects` in
`crates/owl-core/tests/realm.rs` guards both halves — it previously
compared two values that were both hardcoded to `owl`, and so passed
throughout.

### 2. `binaries:` became mandatory in v0.1.3. The upgrade's fault.

Upstream [#4171](https://github.com/NVIDIA/OpenShell/pull/4171), *"require
full binary scope when enabling uninspected credentials"*. Without a
`binaries:` list in the provider profile the credential is not considered
at all:

```text
DENIED POST [policy:allow_mcp_fusion engine:credential-binding]
            [reason:credential_unavailable]
```

— denied *before* any grant is attempted, which is how you tell this apart
from fault 1. `providers/sentinel-spiffe-profile.yaml` had no such list
deliberately, on the strength of a comment in it reading *"a provider
profile with no binaries: list still works for credential matching"*. That
was true on 0.1.2 and is false from 0.1.3.

**And it costs something.** A profile declaring binaries composes a
`_provider_<name>` group that grants network authorization and survives an
`openshell policy set`. Restoring the list moved authorization from
`[policy:allow_mcp_fusion]` to `[policy:_provider_owl_sentinel]` in the
supervisor log — which is exactly what used to make `switch-ddil.sh` a
no-op, and does again. SENTINEL authenticates with no static secret; the
`ddil` switch can no longer be trusted to cut it off. The switch needs
rebuilding against whatever actually grants authority. See `DECISIONS.md`.

## The problem

Every other identity in this scene belongs to a person. Amaya, Bruno, Celia and
`diego` log into Keycloak through a browser, and OpenShell holds an offline
refresh token for each of them. SENTINEL has no person behind it.

Upstream's onboarding assumes a human at a browser. The obvious workaround —
a Keycloak service account with a client secret — puts a static credential
inside the most autonomous component in the system. Anyone who can read the
pod can copy it and raise alerts from anywhere.

SPIFFE answers *"which workload is this?"*. Keycloak answers *"which person
is this?"*. They meet at the token endpoint, and the rest of this page is
how.

## The flow

**A sandbox is two pods**, and that fact carries most of the argument:

| Pod | Image | Holds |
|---|---|---|
| `sentinel--sentinel-tf1` | `owl-sentinel-sandbox:0.4.4` | the agent and the runner |
| `os-supervisor-<sandbox-id>` | `openshell/supervisor:0.1.4` | the Workload API socket and the SVID |

```
SPIRE  (ns owl-spire)       SENTINEL's sandbox (ns owl)    Keycloak (realm owl)
---------------------       ---------------------------    --------------------

spire-agent, one per node   AGENT POD
  | [1] node-attests        sentinel--sentinel-tf1
  |     (k8sPSAT)           owl-sentinel-runner, 15s cadence
  v                         /spiffe-workload-api: no such file
spire-server                  |
  |                           | [10] a plain HTTP call to an
  | [2] the agent writes      |      MCP server, no auth header
  |     the socket on the     v
  |     node; the CSI       SUPERVISOR POD
  |     driver mounts it    os-supervisor-<sandbox-id>
  |     INTO THE               |
  |     SUPERVISOR ONLY -----> | [6] attested by pod UID
  | [3] a DaemonSet keeps      | [7] fetch the JWT-SVID
  |     it container_file_t    |
  |                            | [8] POST it as a federated
  | [4] the trust bundle,      |     client assertion ----->  token endpoint
  |     :8443, over a          |                               [5] idp spiffe
  |     cert-manager cert ----------------------------------->  trustDomain
  |                            |                               spiffe://esp.owl
  |                            | <---- [9] access token -----  client
  |                            |       owl-sentinel, TF-1      owl-sentinel-tf1
  |                            v [11] Authorization: Bearer    federated-jwt
                        mcp-fusion   mcp-j2-intel   mcp-j3-ops
                        mcp-j4-logistics   mcp-maneuver
                        (five, not six: mcp-fires is absent)
```

### Deploy time, once

**[1] SPIRE joins its own agents.**
`../scripts/06-deploy-spire.sh` installs `spiffe/spire` 0.30.3 and
`spire-crds` 0.6.1 into `owl-spire` with `../spire/values-spire.yaml`.
Node attestation is `k8sPSAT`, allow-listing `owl-spire:spire-agent` —
the agent's own namespace and service account, passed by the script as
`--set spire-server.nodeAttestor.k8sPSAT.serviceAccountAllowList[0]`.
This is about which *agents* may join the trust domain; it says nothing
about SENTINEL. An earlier draft allow-listed `owl:default`, which is
neither, so nothing could attest at all and no workload could have been
issued anything.

**[2] The socket reaches the supervisor, and only the supervisor.**
The agent writes `/run/spire/agent-sockets/spire-agent.sock` on each
node. OpenShell's chart mounts it as an inline CSI volume at
`workloadApiSocketPath: /spiffe-workload-api/spire-agent.sock`
(`../helm/openshell/values-oidc.yaml`), into the gateway and into every
sandbox supervisor. Not into agent pods. That inline CSI volume is why
both `owl` and `owl-spire` must run at pod-security `privileged`
(`../scripts/02-install-openshell.sh`, `../scripts/06-deploy-spire.sh`).

**[3] The socket is relabelled, continuously.**
`../spire/socket-relabel-daemonset.yaml`. SELinux is the single largest
trap on this path and has its own section below.

**[4] SPIRE serves the trust bundle for Keycloak to read.**
`federation.bundleEndpoint` in `../spire/values-spire.yaml`, on
`spire-server.owl-spire.svc.cluster.local:8443`, with a cert-manager
certificate from `../spire/bundle-endpoint-tls.yaml` rather than SPIRE's
own X509-SVID. `scripts/06` waits for that certificate and republishes
its CA as the `spire-bundle-ca` secret in the Keycloak namespace;
`../keycloak/keycloak-instance.yaml` mounts it through `spec.truststores`.

**[5] Keycloak is told what to trust and who may present it.**
`../keycloak/realm-export.json` carries the identity provider
(`alias: spiffe`, `providerId: spiffe`, `trustDomain: spiffe://esp.owl`,
`bundleEndpoint` rendered by `../scripts/01-deploy-keycloak.sh`) and the
client `owl-sentinel-tf1` with `clientAuthenticatorType: federated-jwt`.
The server runs with `--features=client-auth-federated,spiffe`.

**[6] The sandbox is created, then attested.**
`SENTINEL_AUTH=spiffe ../scripts/08-provision-sentinel.sh` creates the
two pods; `../scripts/07-register-spire-entries.sh` finds the supervisor
from the agent pod's `openshell.ai/boundary-pair` label, labels it
`owl.esp/workload=sentinel`, and declares a `ClusterSPIFFEID` named
`owl-sentinel` with `jwtTtl: 10m`. The SPIRE controller manager resolves
that pod selector into a `k8s:pod-uid` entry for
`spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1`.

**08 before 07, and 07 again after every sandbox recreate.** The
supervisor has no durable name and its `openshell.ai/sandbox-id` is a
fresh uuid each time, so there is no selector that can be registered
ahead of time. Between `08` creating the sandbox and `07` attesting it,
token grants fail — fifteen denials were logged in that window, and none
after. That is expected, not a fault.

### Run time, on every call

**[7] The supervisor fetches a JWT-SVID** from the Workload API socket.
The grant is declared in `../providers/sentinel-spiffe-profile.yaml`
under `credentials[].token_grant`, with `cache_ttl_seconds: 300`. The
SVID itself lives ten minutes (`jwtTtl` in `scripts/07`), which is
upstream's own ceiling: the assertion is a bearer credential at a token
endpoint, and neither SPIFFE nor Kubernetes service accounts offer
replay protection there.

**[8] It POSTs that SVID to Keycloak's token endpoint** as an RFC 7523
federated client assertion. The two parameters that matter, both from
`token_grant` in the provider profile:

```
POST /realms/owl/protocol/openid-connect/token
  client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-spiffe
  client_assertion=<the JWT-SVID>
```

`token_endpoint`, `audience` and `jwt_svid_audience` all resolve to the
realm URL and its token endpoint; that was the one field in the profile
expected to need adjusting against Keycloak, and it did not.

**[9] Keycloak validates it and mints an access token.** It matches the
assertion's `sub` against the client's `jwt.credential.sub`, verifies the
signature against keys fetched from [4], and returns a token carrying the
`owl-sentinel` composite role and `unit=TF-1`, `nation=ESP`,
`compartments=[]`. In the audit trail the subject reads
`service-account-owl-sentinel-tf1`.

**[10] The agent makes an ordinary HTTP call** to one of its five MCP
servers. `owl-sentinel-runner` is the sandbox's main process as of image
0.4.4; the tool surface is `agents/sentinel/mcp.json`, baked into the
image.

**[11] The supervisor injects the header** — `auth_style: bearer`,
`header_name: authorization` in the provider profile — and forwards.

## Why `scripts/07` exists at all, and when it could go away

A fair question on reading the sequence: SPIRE is already running, the
chart already mounts the Workload API socket — why does a *script* have
to register anything, and why must it be re-run after every sandbox
recreate?

**Because the supervisor pod cannot be identified.** It carries no
sandbox name. Its only distinguishing label is
`openshell.ai/sandbox-id=<uuid>`, regenerated on every recreate, and
`openshell.ai/component=supervisor` matches Amaya's and Bruno's
supervisors just as well as SENTINEL's. SPIRE therefore has no stable
selector for "the supervisor belonging to sentinel-tf1". So `07` finds it
once, applies a label of our own (`owl.esp/workload=sentinel`), and the
ClusterSPIFFEID matches that.

**And why a ClusterSPIFFEID rather than `spire-server entry create`.** A
hand-written entry needs a `parentID`, and under `k8s_psat` the agent's
SPIFFE ID ends in a **per-node** uid. A hand-written parent therefore
binds SENTINEL to whichever node it was on when you wrote it, and fails
silently the moment it schedules elsewhere. The controller manager
watches pods and derives entries from selectors, with no parentID at all.

The cost is that `07` is not a one-off: a recreated sandbox is a new pod
with a new uid and no label, so the entry no longer matches and the token
grant fails until you run it again.

**Two ways it could stop being necessary**, neither tried:

- **Give SENTINEL its own namespace.** The only reason a custom label is
  needed is that all four sandboxes share namespace `owl` — OpenShell's
  `workspace_mode: shared`. In `managed` or `operator` mode each
  workspace gets a namespace, and then a ClusterSPIFFEID with
  `namespaceSelector` plus `component=supervisor` is unambiguous and
  stable across recreates, and `07` disappears. It changes the
  cluster-scoped RBAC the gateway needs (see the chart's
  `clusterrole.yaml`, which grants considerably more outside `shared`),
  so it is not free.
- **Upstream lets you set supervisor pod labels at sandbox creation.**
  Then the label is declarative, applied before the pod exists, and both
  the script and the recreate problem go away. This is the smaller ask of
  the two.

## What the agent does and does not hold

Be exact here, because an earlier version of this page was not.

**The agent never holds the SVID.** `/spiffe-workload-api` is not among
the agent pod's six volumes. Inside the sandbox:

```
$ ... exec -n sentinel-tf1 -- ls -la /spiffe-workload-api
ls: cannot access '/spiffe-workload-api': No such file or directory
```

Note *No such file*, not *Permission denied*. The agent is not being
refused the credential; there is nothing there to refuse. This is pod
separation, and it needs no kernel feature. Note the path too: **not**
`/run/spiffe`, which is what earlier drafts of this document and the
policy comment both named. Nothing was ever going to be there, so a
verification command aimed at it proved nothing.

**The agent does hold the exchanged access token.** The provider declares
`env_vars: [OWL_ACCESS_TOKEN]`, and the runner renders
`agents/sentinel/mcp.json` from `$OWL_ACCESS_TOKEN` in its own main
process at startup. So the Bearer header exists in two places — injected
on egress by the supervisor, and written into the agent's MCP config.

That is the right boundary, not a leak in it. An access token is a
900-second bearer credential for the `owl-sentinel` role, which is
alert-only and cannot reach the fires chain. The SVID is the thing that
*mints* those tokens, indefinitely, and it stays on the other side of a
pod boundary.

**Landlock is a second line, and it does enforce here.** The policy sets
`compatibility: best_effort`, which fails open in silence on a kernel
without Landlock, so it was worth proving. On `5.14.0-687.48.1.el9_8`:

```
$ ... -- ls /var/lib        # not in the allow-list
ls: cannot open directory '/var/lib': Permission denied
$ ... -- ls /sandbox        # read_write in the policy
lost+found  mcp.json  sentinel-runner.log
```

`policies/templates/policy.yaml` is an allow-list; omission *is* denial.
An explicit `deny:` block used to sit there and 0.1.2 rejects it outright
— `unknown field 'filesystem_policy.deny' in authored policy`.

## What this buys

1. **No secret exists to steal.** SENTINEL's identity comes from
   attestation; nothing is stored that copying a pod would yield.

   Be precise about *what* is attested, because an earlier version of
   this line said "a tampered image … gets no SVID" and that is **not
   what the selectors check**:

   | Layer | Checks |
   |---|---|
   | Node | the SPIRE agent's own namespace and service account, via a projected SA token (`k8sPSAT`) |
   | Workload | a `k8s:pod-uid`, resolved by the controller manager from `owl.esp/workload=sentinel` on one supervisor pod |

   Namespace and service account discriminate nothing: every pod in
   `owl` — `sentinel--sentinel-tf1`, `amaya--amaya-tf1`, every
   `os-supervisor-*` — runs as `openshell-sandbox`. `scripts/07`
   registered on those two alone until 2026-10-11, which would have handed
   SENTINEL's SVID to Amaya's and Bruno's sandboxes. Everything would have
   worked and the attestation claim would have been false.

   An image selector would not close the remaining gap either: the process
   that opens the socket is the OpenShell supervisor, whose image is
   identical in every sandbox.

   So the honest claim is narrower and still worth making: *an attacker
   who cannot create a pod matching SENTINEL's selectors in this namespace
   cannot obtain its identity, and there is no secret anywhere that would
   let them skip that.* What stops a forged `sentinel-tf1` from existing
   is OpenShell's own authorization over workspaces and sandboxes, not
   SPIRE.

2. **The audit trail names the workload, and least privilege holds on a
   minted token.** With the dry run off, two rows apart:

   ```
   service-account-owl-sentinel-tf1  mcp-j3-ops.raise_alert        ALLOWED
   service-account-owl-sentinel-tf1  mcp-j2-intel.list_assessments DENIED  FORBIDDEN_ROLE
   ```

   The model reached for something its role does not carry and the server
   refused it — on a token minted from an attestation, with no secret
   anywhere. That is critical point 11 and least privilege in one trace.

3. **Federation later maps onto SPIFFE federation.** Each nation runs its
   own trust domain — `esp.owl`, `pol.owl` — and they exchange trust
   bundles. Allied systems verify each other's workloads without sharing a
   CA, which is the same shape as a mission network where nations join
   without merging their systems. Step [4] already stands one up:
   exchanging bundles with `pol.owl` would use the same endpoint
   Keycloak reads today.

## What it does not buy

- **A SPIFFE ID is not a user.** It cannot make a workload "act as
  Bruno". Person-scoped access still comes from Keycloak.
- **Sandbox-to-sandbox calls stay off.** OpenShell has an open proposal
  (#2143) for SVID-authenticated calls between sandboxes. Even when it
  lands, the alert board stays the data boundary between SENTINEL and
  STAFF; at most SENTINEL could send a contentless "wake up" ping.
- **It is not needed for one cluster.** Projected Kubernetes service
  account tokens with a custom audience give similar workload
  authentication with far less machinery. SPIRE pays off across multiple
  clusters, VMs, or in the federation phase.

## The Keycloak side, and the strings that were wrong

This section used to call three strings "the single most likely thing to
be wrong in this repository". **All three were wrong**, and they are now
confirmed against a running RHBK 26.6.7 rather than against upstream
source:

| Was | Is |
|---|---|
| `clientAuthenticatorType: "client-jwt-spiffe"` | `"federated-jwt"` |
| `attributes: { "spiffe.id": …, "spiffe.trust.domain": … }` | `{ "jwt.credential.issuer": "spiffe", "jwt.credential.sub": "spiffe://esp.owl/…" }` |
| no identity provider, "shape unknown" | `providerId: spiffe`, config `trustDomain` + `bundleEndpoint` |
| feature flag unknown | **two** flags: `client-auth-federated` **and** `spiffe` |

Keycloak did not add a client authenticator for SPIFFE. It added
**federated client authentication** — a client presenting a
`client_assertion` signed by a registered identity provider — and SPIFFE
is one flavour of it, alongside OIDC and Kubernetes service accounts. The
reference is Keycloak's own
[`keycloak-playground/federated-client-authentication/spiffe`][pg] and the
[*Federated client authentication*][blog] announcement.

`crates/owl-core/tests/realm.rs` holds the shape: that the IdP exists,
that the client's `sub` lies inside the IdP's trust domain, and that the
bundle endpoint is not the discovery provider.

Six details that are easy to get wrong, and each fails quietly:

- **`jwt.credential.issuer` is the identity provider's *alias*,** not a
  URL. Here it is `spiffe`, matching `identityProviders[].alias` in the
  realm. A JWT-SVID has no `iss` claim at all.
- **`trustDomain` carries the `spiffe://` scheme.** The IdP config wants
  `spiffe://esp.owl`; SPIRE's own `trust_domain` is the bare `esp.owl`.
  Both appear in this repo and they are not the same string.
- **The client is matched on `jwt.credential.sub`,** which carries the
  trust domain *and* the path. That is why the Keycloak client id
  (`owl-sentinel-tf1`) is free to differ from the SPIFFE path.
- **The bundle endpoint is not the OIDC JWKS.** Keycloak reads SPIRE's
  *federation bundle endpoint*, whose JSON carries `spiffe_sequence` and
  `spiffe_refresh_hint` and omits `alg`. Pointing Keycloak at the OIDC
  Discovery Provider instead fails as if the keys were wrong. The
  discovery provider is `enabled: false` in `../spire/values-spire.yaml`
  — it crash-loops on this cluster and is not on this path.
- **That endpoint must serve a certificate with a DNS name in it.**
  SPIRE's default is its own X509-SVID, whose SAN is the URI
  `spiffe://esp.owl/spire/server`. Keycloak does ordinary hostname
  verification and rejects it however much of SPIRE's CA it trusts, with
  a TLS handshake error that names neither cause.
  `../spire/bundle-endpoint-tls.yaml` issues a cert-manager certificate
  for the Service's four DNS names instead. Let's Encrypt is not an
  option — it cannot issue for `.svc.cluster.local` — and this also
  avoids SPIRE rotating its CA every 24 hours underneath a static
  truststore Secret.
- **`tls:` belongs to `federation`, not to `spire-server`.** At two
  spaces Helm accepts it as a key the chart has never heard of, says
  nothing, and the endpoint carries on serving an SVID — which looks
  exactly like the change not having been applied. There is a comment
  there now; it cost a round trip anyway.

Both feature flags are required. With only `client-auth-federated`, the
realm imports happily and the identity provider is rejected as an unknown
`providerId` — which reads like a typo rather than a missing feature.

[pg]: https://github.com/keycloak/keycloak-playground/tree/main/federated-client-authentication/spiffe
[blog]: https://www.keycloak.org/2026/01/federated-client-authentication

### What is still preview, and why that is fine

`spiffe:v1` is preview in Keycloak upstream and in the Red Hat build,
because the OAuth SPIFFE Client Authentication draft is not final. The
OIDC and Kubernetes flavours of `client-auth-federated` went supported in
26.6.

**RHBK 26.6.7 ships it.** Both flags appear in `kc.sh build --help-all`,
and the startup log says `Preview features enabled: spiffe:v1`. Re-check
on a different build before assuming:

```bash
oc -n keycloak exec keycloak-0 -- \
  /opt/keycloak/bin/kc.sh build --help-all 2>/dev/null \
  | grep -iE 'spiffe|client-auth-federated'
```

#### The hedge, if the preview is not there

If a build ever lacks `spiffe`, federated client authentication from an
ordinary external OIDC issuer is supported, not preview. SPIRE's OIDC
Discovery Provider publishes a standard JWKS and can be turned back on in
`../spire/values-spire.yaml`. Registering it as a plain `oidc` identity
provider should accept the same JWT-SVIDs on the supported path: that
changes `providerId` and the IdP config, and leaves the client,
`federated-jwt` and the provider profile alone. Untested, and it has not
been needed.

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
proxy**. What identified it as environmental is that the SPIRE chart's own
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

`../spire/socket-relabel-daemonset.yaml` is that periodic relabel, minus
the reboot: a small privileged DaemonSet that `chcon -t container_file_t`s
the socket whenever it reappears, on a 15-second loop. **Proven durable** —
the agents were restarted, the new sockets came back wrongly labelled, the
DaemonSet corrected them within 15 seconds, and SENTINEL's token grants
never failed.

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

## The fallback, and when to reach for it

`SENTINEL_AUTH=client-secret` uses only GA features:

```
SENTINEL_AUTH=client-secret scripts/08-provision-sentinel.sh
  keycloak/realm-sentinel-client-secret.json
  providers/sentinel-client-secret-profile.yaml
```

Both paths produce tokens with **identical roles and claims**; a test in
`crates/owl-core/tests/realm.rs` asserts it. Only the proof of identity
differs.

It is a fallback, not an equivalent, and **SPIFFE is now the default and
the working path** — `.env.example` ships `SENTINEL_AUTH=spiffe`. A static
secret is exactly what the rest of this design avoids, and critical point
11 is false while one exists.

Reach for the fallback in one case only: **bringing up a cluster for the
first time**, so that a failure elsewhere in the scene is not mistaken for
a SPIFFE failure. Get the alert flowing on the secret, then switch. The
switch is not free:

- **Destroy and rebuild the sandbox.** One created under `client-secret`
  keeps that provider and never gets the socket mounted. `scripts/08`
  reports "provider already exists" and carries on, which reads as
  success. Delete the sandbox *and* the provider first.
- **`scripts/02` relaxes the `owl` namespace to pod-security
  `privileged` only when `SENTINEL_AUTH=spiffe`.** Without that label the
  gateway StatefulSet cannot create `openshell-0` at all: no CrashLoop, no
  pod, just a `FailedCreate` event. `oc get pods` shows the gateway
  missing and nothing else.
- **Then `scripts/07` again**, because the new sandbox has a new
  supervisor with a new uuid.

## Phase 2: telling an agent from its human

Not built. The hook is in place: the audit trail records `azp` and any
`act` claim, and `Claims` carries `act` through.

With an RFC 8693 token exchange using the sandbox's SVID as the actor
token, a token would say *sub = amaya, act = her agent sandbox*. Then
`sign_order` and `request_fire_support` could require a human's own
session with no agent actor — and even an agent running under **Bruno's**
identity could not sign.

That turns "the agent drafts, the human decides" from a role split into a
cryptographic one. Today the separation holds because Amaya's roles do not
include `order-signer`; it would not hold against an agent running as
Bruno.

Keycloak's token-exchange support for actor tokens is version-dependent.
Verify before relying on it.
