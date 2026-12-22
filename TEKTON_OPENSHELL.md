# Driving an OpenShell sandbox from a Tekton pipeline

A build spec for a **new repository**. It is written so that an agent can run
the whole thing end to end: Keycloak with a database, a realm, the OpenShell
gateway, the LLM and GitHub providers, two sandboxes (Claude Code and Codex),
and a Tekton pipeline with one test task that authenticates **without a
browser** and executes commands inside a sandbox.

Everything here is derived from `abds-owl`'s working scripts and from one live
test (2026-12-01, OpenShell gateway 0.1.4, CLI 0.1.8, RHBK 26.6, OpenShift).
Each claim is marked:

| Mark | Meaning |
|---|---|
| ✅ | Executed against a real cluster during that test, or copied from `abds-owl` scripts that run in production use. |
| ⚠️ | **UNVERIFIED.** Written from documentation or by analogy. Run the check given next to it and fix the file if it fails. |

The reference implementation below is a starting point to run and correct, not
a guarantee. Where a step has a **Check**, run it before moving on.

---

## 0. What this proves, in one paragraph

A Tekton pod holds one Keycloak **client secret**. It logs in to the OpenShell
gateway with the OIDC **client-credentials** grant
(`OPENSHELL_OIDC_CLIENT_SECRET`), runs `openshell sandbox exec` inside a
sandbox that holds the LLM and GitHub credentials as **providers**, and
receives the remote command's stdout, stderr and **exit code**. The sandbox's
secrets never enter the Tekton pod, and the Tekton identity can reach only the
one workspace it was added to. ✅

```
 Tekton pod (ns ci)                       OpenShift cluster
 ──────────────────                       ─────────────────────────────────────────────
 secret: client secret ─────────────────▶ Keycloak (ns keycloak, Postgres PVC)
        │  1. client_credentials grant      realm "tekton": clients, roles
        │  ◀── access token (aud openshell-cli, role openshell-user)
        │
        │  2. gRPC over mTLS + bearer ───▶ OpenShell gateway (ns openshell, Route passthrough)
        │     exec -n sbx-claude              │ checks token: issuer, audience, roles
        │     --workspace ci                  │ checks workspace membership (by subject UUID)
        │                                     ▼
        │                                  Sandbox pod  sbx-claude   (workspace ci)
        │  3. stdout/stderr stream,           providers: llm-claude, github
        ◀──── exit code returned              (credentials injected on egress)
```

> **SPIFFE/SPIRE is deliberately not used here.** The OpenShell CLI documents no
> client-assertion or bearer-token input; its only non-interactive login is the
> client-credentials grant with a static secret. The "SPIFFE Broker API" section
> of the gateway docs is gateway-to-SPIRE plumbing for *sandbox* identity and
> does not authenticate a CLI client. If that changes, only step 6.2's login
> changes.

---

## 1. Repository layout to create

```
tekton-openshell/
├── .env.example
├── README.md                      (point at this document)
├── scripts/
│   ├── lib.sh
│   ├── 00-prereqs.sh
│   ├── 01-keycloak.sh             operator, Postgres, Keycloak CR
│   ├── 02-realm.sh                render + import realm, service-account roles
│   ├── 03-openshell.sh            namespace, SCC, helm chart, wait
│   ├── 04-bootstrap.sh            admin login, workspace, membership, providers, sandboxes
│   ├── 05-tekton.sh               operator, namespace, secrets, Task, Pipeline
│   ├── 06-run.sh                  start a PipelineRun, wait, assert
│   └── 99-teardown.sh
├── keycloak/
│   ├── keycloak-postgres.yaml
│   ├── keycloak-instance.yaml
│   └── realm.json.tpl
├── helm/openshell-values.yaml
├── providers/
│   ├── llm-claude.yaml.tpl
│   ├── llm-codex.yaml.tpl
│   └── github.yaml
├── policies/sandbox-policy.yaml.tpl
├── images/runner/Containerfile    the Tekton step image (contains the openshell CLI)
└── tekton/
    ├── task-openshell-sandbox-test.yaml
    ├── pipeline.yaml
    └── pipelinerun.yaml.tpl
```

---

## 2. Prerequisites

- OpenShift 4.x, `oc` logged in as cluster-admin. ✅
- `helm` 3, `jq`, `curl`, `openssl`, `envsubst` (gettext), `podman`.
- Operators installable from OperatorHub: **Red Hat build of Keycloak**
  (`rhbk-operator`, channel `stable-v26.6`) ✅ and **OpenShift Pipelines**
  (`openshift-pipelines-operator-rh`). ⚠️ Confirm the Pipelines channel with
  `oc get packagemanifest openshift-pipelines-operator-rh -n openshift-marketplace -o jsonpath='{.status.defaultChannel}'`.
- The `openshell` CLI on the machine that runs the bootstrap (step 6) —
  version should match the chart. Release assets (✅ pattern from `abds-owl`):
  `https://github.com/NVIDIA/OpenShell/releases/download/v${V}/openshell-x86_64-unknown-linux-musl.tar.gz`
  and `openshell-aarch64-apple-darwin.tar.gz`. There is **no Intel-macOS build**.
- A reachable LLM endpoint and key for Claude Code, and (optionally) one for
  Codex. **Codex needs an OpenAI *Responses* API endpoint whose URL ends in
  `/v1`**; it is usually a different endpoint from the one Claude Code uses. ✅
- A GitHub token (fine-grained PAT, or a GitHub App installation token).
- A registry you can push the runner image to (step 8.1).

Pin the chart version to the CLI version. `0.1.4` is the tested pair. ⚠️ The
0.1.10 docs were read but not run; if you try 0.1.10, re-run every ✅ step.

---

## 3. Configuration: `.env.example`

```bash
# --- cluster / naming -------------------------------------------------------
CLUSTER_APPS_DOMAIN=                    # oc get ingresses.config/cluster -o jsonpath='{.spec.domain}'
OPENSHELL_NAMESPACE=openshell
CI_NAMESPACE=ci
KEYCLOAK_NAMESPACE=keycloak

# --- keycloak ---------------------------------------------------------------
KEYCLOAK_HOST=                          # default keycloak.${CLUSTER_APPS_DOMAIN}
KEYCLOAK_REALM=tekton
KEYCLOAK_ADMIN_USER=                    # printed by scripts/01 from secret keycloak-initial-admin
KEYCLOAK_ADMIN_PASSWORD=
#KEYCLOAK_INSECURE=1                    # only for a self-signed Keycloak (curl -k)

# --- client secrets: generate with `openssl rand -hex 24` -------------------
GATEWAY_CLIENT_SECRET=                  # client openshell-gateway
RUNNER_CLIENT_SECRET=                   # client pipeline-runner  (the Tekton identity)
ADMIN_CLIENT_SECRET=                    # client platform-admin   (bootstrap only, never given to Tekton)

# --- openshell --------------------------------------------------------------
OPENSHELL_CHART_VERSION=0.1.4           # NO leading "v"
OPENSHELL_CLI_VERSION=0.1.4
WORKSPACE=ci
SANDBOX_CLAUDE=sbx-claude
SANDBOX_CODEX=sbx-codex
# Rebuilt images: the stock sandbox image fails to seed /sandbox under
# OpenShift's arbitrary UID (Permission denied (os error 13)).
SANDBOX_IMAGE_CLAUDE=quay.io/atarazana/owl-staff-sandbox:0.4.0
SANDBOX_IMAGE_CODEX=quay.io/atarazana/owl-staff-sandbox-codex:0.4.0

# --- LLM providers ----------------------------------------------------------
ANTHROPIC_BASE_URL=                     # e.g. https://llm.example.com  (http:// allowed; port is parsed)
ANTHROPIC_AUTH_TOKEN=
ANTHROPIC_MODEL=
CODEX_BASE_URL=                         # MUST be an OpenAI Responses API endpoint ending in /v1
OPENAI_API_KEY=
CODEX_MODEL=

# --- GitHub provider --------------------------------------------------------
GITHUB_TOKEN=

# --- tekton runner image ----------------------------------------------------
RUNNER_IMAGE=quay.io/<you>/openshell-runner:0.1.4
```

**Never commit `.env`.** Add it to `.gitignore` together with
`keycloak/realm.rendered.json`.

---

## 4. Shared helpers: `scripts/lib.sh`

```bash
#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
set -a; source "${ROOT}/${ENV_FILE:-.env}"; set +a   # NB: `source` overwrites the environment; the file is the override.

say()  { printf '\n==> %s\n' "$*"; }
warn() { printf 'WARN: %s\n' "$*" >&2; }
die()  { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
need() { for t in "$@"; do command -v "$t" >/dev/null || die "$t is not on PATH"; done; }
require_env() { for v in "$@"; do [[ -n "${!v:-}" ]] || die "$v is not set in .env"; done; }

APPS="${CLUSTER_APPS_DOMAIN:-$(oc get ingresses.config/cluster -o jsonpath='{.spec.domain}')}"
KEYCLOAK_HOST="${KEYCLOAK_HOST:-keycloak.${APPS}}"
ISSUER="https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}"
ROUTE_HOST="openshell-${OPENSHELL_NAMESPACE}.${APPS}"
GATEWAY_URL="https://${ROUTE_HOST}:443"
KCURL=(curl -sS ${KEYCLOAK_INSECURE:+-k})

keycloak_admin_token() {
  "${KCURL[@]}" -X POST "https://${KEYCLOAK_HOST}/realms/master/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=admin-cli \
    -d "username=${KEYCLOAK_ADMIN_USER}" -d "password=${KEYCLOAK_ADMIN_PASSWORD}" \
    | jq -r '.access_token // empty'
}

# split https://host:port/path -> SPLIT_HOST, SPLIT_PORT  (the port matters: an
# http:// in-cluster endpoint needs its real port in the egress grant or every
# call is denied silently)
split_host_port() {
  local url="$1"; SPLIT_HOST="${url#*://}"; SPLIT_HOST="${SPLIT_HOST%%/*}"
  if [[ "$SPLIT_HOST" == *:* ]]; then SPLIT_PORT="${SPLIT_HOST##*:}"; SPLIT_HOST="${SPLIT_HOST%%:*}"
  elif [[ "$url" == http://* ]]; then SPLIT_PORT=80; else SPLIT_PORT=443; fi
}

# An openshell CLI scope that is logged in non-interactively as <client>.
# Usage:  openshell_scope admin|runner   (sets XDG_* and the secret for THIS shell)
openshell_scope() {
  local who="$1" root="${ROOT}/.scopes/$1"
  export XDG_CONFIG_HOME="${root}/config" XDG_STATE_HOME="${root}/state" XDG_DATA_HOME="${root}/data"
  mkdir -p "${XDG_CONFIG_HOME}"
  export OPENSHELL_NO_BROWSER=1
  case "$who" in
    admin)  OIDC_CLIENT_ID=platform-admin;  export OPENSHELL_OIDC_CLIENT_SECRET="${ADMIN_CLIENT_SECRET}" ;;
    runner) OIDC_CLIENT_ID=pipeline-runner; export OPENSHELL_OIDC_CLIENT_SECRET="${RUNNER_CLIENT_SECRET}" ;;
  esac
}

# Register the gateway in the current scope and copy the mTLS bundle in.
# ORDER MATTERS (verified): `gateway add` performs the client-credentials login
# straight away, so the secret must already be exported; the mTLS bundle can be
# copied afterwards. Without the bundle every command fails with
# "connect error: transport error" even though the login succeeded.
gateway_login() {
  openshell gateway remove owl >/dev/null 2>&1 || true
  openshell gateway add "${GATEWAY_URL}" --name owl \
    --oidc-issuer "${ISSUER}" --oidc-client-id "${OIDC_CLIENT_ID}" --oidc-audience openshell-cli
  local dir="${XDG_CONFIG_HOME}/openshell/gateways/owl/mtls"; mkdir -p "$dir"
  for k in ca.crt tls.crt tls.key; do
    oc -n "${OPENSHELL_NAMESPACE}" get secret openshell-client-tls \
      -o "jsonpath={.data.${k//./\\.}}" | base64 -d > "${dir}/${k}"
  done
}
```

> The gateway name is `owl` here only because `abds-owl`'s scripts and the test
> used it. Any name works if you use it consistently.

---

## 5. Keycloak with a database, and the realm

### 5.1 Why Postgres is not optional ✅

A Keycloak CR with no `db:` block runs on in-memory H2. Every restart of
`keycloak-0` — a node drain, an OOM, an **automatic operator upgrade**, or
simply editing the CR — wipes every realm with no warning. It also voids every
stored workspace membership (those are keyed by Keycloak subject UUID, which a
re-import re-mints). Create Postgres and its secret **before** the Keycloak CR:
the operator starts Keycloak the moment the CR names a database, and a Keycloak
that cannot reach one CrashLoops instead of waiting.

### 5.2 `keycloak/keycloak-postgres.yaml` ✅ (copied from `abds-owl`)

```yaml
apiVersion: v1
kind: PersistentVolumeClaim
metadata: { name: keycloak-postgres, namespace: keycloak }
spec:
  accessModes: [ReadWriteOnce]
  resources: { requests: { storage: 5Gi } }
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: keycloak-postgres
  namespace: keycloak
  labels: { app.kubernetes.io/name: keycloak-postgres }
spec:
  replicas: 1
  strategy: { type: Recreate }          # one writer, one volume
  selector: { matchLabels: { app.kubernetes.io/name: keycloak-postgres } }
  template:
    metadata: { labels: { app.kubernetes.io/name: keycloak-postgres } }
    spec:
      containers:
        - name: postgresql
          image: registry.redhat.io/rhel9/postgresql-16:latest
          ports: [{ name: postgresql, containerPort: 5432 }]
          env:
            - { name: POSTGRESQL_DATABASE, value: keycloak }
            - name: POSTGRESQL_USER
              valueFrom: { secretKeyRef: { name: keycloak-db, key: username } }
            - name: POSTGRESQL_PASSWORD
              valueFrom: { secretKeyRef: { name: keycloak-db, key: password } }
          readinessProbe: { exec: { command: ["pg_isready", "-U", "keycloak"] }, initialDelaySeconds: 5 }
          livenessProbe: { tcpSocket: { port: postgresql }, initialDelaySeconds: 30 }
          resources: { requests: { cpu: 100m, memory: 256Mi }, limits: { memory: 1Gi } }
          volumeMounts: [{ name: data, mountPath: /var/lib/pgsql/data }]
      volumes:
        - { name: data, persistentVolumeClaim: { claimName: keycloak-postgres } }
---
apiVersion: v1
kind: Service
metadata:
  name: keycloak-postgres
  namespace: keycloak
  labels: { app.kubernetes.io/name: keycloak-postgres }
spec:
  selector: { app.kubernetes.io/name: keycloak-postgres }
  ports: [{ name: postgresql, port: 5432, targetPort: postgresql }]
```

### 5.3 `keycloak/keycloak-instance.yaml` ✅

This is `abds-owl`'s CR **minus** the SPIFFE `features` and `truststores`
blocks, which this design does not need. `<cluster-apps-domain>` is substituted
by `01-keycloak.sh`.

```yaml
apiVersion: operators.coreos.com/v1
kind: OperatorGroup
metadata: { name: keycloak-og, namespace: keycloak }
spec: { targetNamespaces: [keycloak] }
---
apiVersion: operators.coreos.com/v1alpha1
kind: Subscription
metadata: { name: rhbk-operator, namespace: keycloak }
spec:
  channel: stable-v26.6
  name: rhbk-operator              # the Red Hat build, NOT the community keycloak-operator
  source: redhat-operators
  sourceNamespace: openshift-marketplace
  installPlanApproval: Automatic   # set Manual for anything left running unattended
---
apiVersion: k8s.keycloak.org/v2beta1
kind: Keycloak
metadata: { name: keycloak, namespace: keycloak }
spec:
  instances: 1
  hostname: { hostname: keycloak.<cluster-apps-domain> }
  proxy: { headers: xforwarded }   # the Route terminates TLS
  http: { httpEnabled: true }
  db:
    vendor: postgres
    host: keycloak-postgres
    port: 5432
    database: keycloak
    usernameSecret: { name: keycloak-db, key: username }
    passwordSecret: { name: keycloak-db, key: password }
```

### 5.4 `scripts/01-keycloak.sh` ✅ (same order as `abds-owl` step 1)

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"; need oc

oc get ns keycloak >/dev/null 2>&1 || oc create ns keycloak
oc -n keycloak get secret keycloak-db >/dev/null 2>&1 || \
  oc -n keycloak create secret generic keycloak-db \
    --from-literal=username=keycloak --from-literal=password="$(openssl rand -hex 24)"

oc apply -f "${ROOT}/keycloak/keycloak-postgres.yaml"
oc -n keycloak rollout status deployment/keycloak-postgres --timeout=5m

sed "s|<cluster-apps-domain>|${APPS}|g" "${ROOT}/keycloak/keycloak-instance.yaml" | oc apply -f -

# wait for the operator CSV, then the StatefulSet
for _ in $(seq 1 60); do oc -n keycloak get csv -o name 2>/dev/null | grep -q rhbk && break; sleep 5; done
until oc -n keycloak get statefulset keycloak >/dev/null 2>&1; do sleep 5; done
oc -n keycloak rollout status statefulset/keycloak --timeout=10m

say "Admin credentials: copy into .env"
printf 'KEYCLOAK_ADMIN_USER=%s\nKEYCLOAK_ADMIN_PASSWORD=%s\n' \
  "$(oc -n keycloak get secret keycloak-initial-admin -o jsonpath='{.data.username}' | base64 -d)" \
  "$(oc -n keycloak get secret keycloak-initial-admin -o jsonpath='{.data.password}' | base64 -d)"
```

**Check:** `curl -s https://keycloak.<apps>/realms/master/.well-known/openid-configuration | jq .issuer`
returns the URL (not a 404 or HTML).

### 5.5 The realm: what the test needed, and what it did not

The test needed exactly this, and nothing from `abds-owl`'s OWL-specific realm
(its 24 roles, MCP clients and `owl-claims` scope are irrelevant):

| Item | Why |
|---|---|
| realm roles `openshell-user`, `openshell-admin` | The gateway authorizes on the token's `realm_access.roles`: `userRole` / `adminRole` in the chart values. |
| client `openshell-cli` (public) | The audience the gateway expects, and the client the CLI uses for human logins. Carries an **audience mapper** for `openshell-cli`. |
| client `openshell-gateway` (confidential) | Carried over from upstream; the gateway chart's OIDC setup refers to it. |
| client `pipeline-runner` (confidential, **service accounts on**) | The Tekton identity. Audience mapper → `openshell-cli`. Its service-account user gets role `openshell-user`. ✅ |
| client `platform-admin` (confidential, service accounts on) | Used only by the bootstrap script to create workspaces/providers/sandboxes headlessly. Its service-account user gets `openshell-admin` **and** `openshell-user`. ⚠️ Not tested as a service account; an `openshell-admin` *human* user was the tested path. Fallback in 6.1. |

> ### The one trap in the realm file
> **Do not put a `clientScopes` array in the realm JSON.** A realm import that
> carries `clientScopes` *replaces* Keycloak's built-ins, including `roles`, and
> `roles` is the scope that emits `realm_access.roles` — the claim the gateway
> authorizes on. The realm would import cleanly and every token would be
> rejected. Likewise leave `defaultClientScopes` unset so the realm defaults
> (`profile`, `email`, `roles`, `web-origins`, …) apply. ✅ (RHBK 26.6)

### 5.6 `keycloak/realm.json.tpl`

Placeholders are `__NAME__`; `02-realm.sh` fills them with `sed`.

```json
{
  "realm": "__REALM__",
  "enabled": true,
  "sslRequired": "external",
  "roles": {
    "realm": [
      { "name": "openshell-user",  "description": "May use the OpenShell gateway" },
      { "name": "openshell-admin", "description": "OpenShell platform admin" }
    ]
  },
  "clients": [
    {
      "clientId": "openshell-cli",
      "description": "Audience the OpenShell gateway validates; also the CLI's human-login client.",
      "publicClient": true,
      "protocol": "openid-connect",
      "standardFlowEnabled": true,
      "directAccessGrantsEnabled": true,
      "redirectUris": ["http://127.0.0.1/*", "http://localhost/*"],
      "webOrigins": ["+"],
      "protocolMappers": [
        {
          "name": "openshell-cli-audience",
          "protocol": "openid-connect",
          "protocolMapper": "oidc-audience-mapper",
          "config": {
            "included.client.audience": "openshell-cli",
            "id.token.claim": "true",
            "access.token.claim": "true",
            "lightweight.claim": "false",
            "introspection.token.claim": "true"
          }
        }
      ]
    },
    {
      "clientId": "openshell-gateway",
      "description": "The OpenShell gateway (carried over from upstream).",
      "publicClient": false,
      "protocol": "openid-connect",
      "secret": "__GATEWAY_SECRET__",
      "serviceAccountsEnabled": true,
      "standardFlowEnabled": true,
      "directAccessGrantsEnabled": false,
      "redirectUris": ["http://127.0.0.1/*", "http://localhost/*"],
      "webOrigins": ["+"]
    },
    {
      "clientId": "pipeline-runner",
      "description": "Tekton identity. Client-credentials grant only.",
      "publicClient": false,
      "protocol": "openid-connect",
      "clientAuthenticatorType": "client-secret",
      "secret": "__RUNNER_SECRET__",
      "serviceAccountsEnabled": true,
      "standardFlowEnabled": false,
      "directAccessGrantsEnabled": false,
      "protocolMappers": [
        {
          "name": "openshell-cli-audience",
          "protocol": "openid-connect",
          "protocolMapper": "oidc-audience-mapper",
          "config": { "included.client.audience": "openshell-cli", "access.token.claim": "true", "id.token.claim": "false" }
        }
      ]
    },
    {
      "clientId": "platform-admin",
      "description": "Bootstrap only. Never mounted into a pipeline.",
      "publicClient": false,
      "protocol": "openid-connect",
      "clientAuthenticatorType": "client-secret",
      "secret": "__ADMIN_SECRET__",
      "serviceAccountsEnabled": true,
      "standardFlowEnabled": false,
      "directAccessGrantsEnabled": false,
      "protocolMappers": [
        {
          "name": "openshell-cli-audience",
          "protocol": "openid-connect",
          "protocolMapper": "oidc-audience-mapper",
          "config": { "included.client.audience": "openshell-cli", "access.token.claim": "true", "id.token.claim": "false" }
        }
      ]
    }
  ]
}
```

### 5.7 `scripts/02-realm.sh`

Imports the realm (**before** the gateway chart is installed — the gateway
resolves its OIDC issuer at startup and CrashLoops on a discovery 404), then
assigns the service-account roles through the admin API. The API calls are the
ones the test ran. ✅

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"; need curl jq sed
require_env KEYCLOAK_REALM GATEWAY_CLIENT_SECRET RUNNER_CLIENT_SECRET ADMIN_CLIENT_SECRET \
            KEYCLOAK_ADMIN_USER KEYCLOAK_ADMIN_PASSWORD

R="${ROOT}/keycloak/realm.rendered.json"
sed -e "s|__REALM__|${KEYCLOAK_REALM}|g" \
    -e "s|__GATEWAY_SECRET__|${GATEWAY_CLIENT_SECRET}|g" \
    -e "s|__RUNNER_SECRET__|${RUNNER_CLIENT_SECRET}|g" \
    -e "s|__ADMIN_SECRET__|${ADMIN_CLIENT_SECRET}|g" \
    "${ROOT}/keycloak/realm.json.tpl" > "$R"
jq empty "$R"                       # fail early on bad JSON

T="$(keycloak_admin_token)"; [[ -n "$T" ]] || die "cannot authenticate to Keycloak as ${KEYCLOAK_ADMIN_USER}"
B="https://${KEYCLOAK_HOST}/admin/realms"
H=(-H "Authorization: Bearer ${T}" -H 'Content-Type: application/json')

code="$("${KCURL[@]}" -o /dev/null -w '%{http_code}' -X POST "${B}" "${H[@]}" --data-binary @"$R")"
case "$code" in
  201) say "realm ${KEYCLOAK_REALM} created" ;;
  409) warn "realm exists; delete it first to pick up changes (this voids workspace memberships)" ;;
  *)   die "Keycloak returned ${code} importing the realm" ;;
esac

assign_roles() {  # <clientId> <role>...
  local cid="$1"; shift
  local id sa roles=""
  id="$("${KCURL[@]}" "${H[@]}" "${B}/${KEYCLOAK_REALM}/clients?clientId=${cid}" | jq -r '.[0].id')"
  sa="$("${KCURL[@]}" "${H[@]}" "${B}/${KEYCLOAK_REALM}/clients/${id}/service-account-user" | jq -r '.id')"
  for r in "$@"; do
    roles+="$("${KCURL[@]}" "${H[@]}" "${B}/${KEYCLOAK_REALM}/roles/${r}"),"
  done
  "${KCURL[@]}" -o /dev/null -w "${cid}: assign roles %{http_code}\n" -X POST \
    "${B}/${KEYCLOAK_REALM}/users/${sa}/role-mappings/realm" "${H[@]}" -d "[${roles%,}]"
  echo "${sa}" > "${ROOT}/.scopes/sa-${cid}.subject" 2>/dev/null || { mkdir -p "${ROOT}/.scopes"; echo "${sa}" > "${ROOT}/.scopes/sa-${cid}.subject"; }
}
assign_roles pipeline-runner openshell-user                     # expect 204
assign_roles platform-admin  openshell-admin openshell-user     # expect 204
```

**Check (this is the test's first assertion, ✅):**

```bash
TOKEN=$(curl -s "${ISSUER}/protocol/openid-connect/token" \
  -d grant_type=client_credentials -d client_id=pipeline-runner -d client_secret="${RUNNER_CLIENT_SECRET}" | jq -r .access_token)
cut -d. -f2 <<<"$TOKEN" | base64 -d 2>/dev/null | jq '{aud, azp, realm_access}'
# expect: aud includes "openshell-cli", realm_access.roles includes "openshell-user"
```

If `aud` lacks `openshell-cli` or `realm_access` is missing, the audience mapper
or the `roles` scope is not applied — see the trap in 5.5.

---

## 6. The OpenShell gateway

### 6.1 `helm/openshell-values.yaml` ✅ (the `abds-owl` OIDC overlay without SPIFFE)

```yaml
podSecurityContext: { fsGroup: null }       # OpenShift assigns the UID
securityContext:    { runAsUser: null }
server:
  auth:
    allowUnauthenticatedUsers: false
  oidc:
    issuer: "https://<keycloak-host>/realms/<realm>"   # overridden with --set
    audience: "openshell-cli"
    rolesClaim: "realm_access.roles"
    adminRole: "openshell-admin"
    userRole: "openshell-user"
  providerTokenGrants:
    spiffe:
      enabled: false          # no SPIRE here. Leaving it true demands a privileged namespace.
openshiftRoute:
  enabled: true               # passthrough Route; gRPC needs HTTP/2 end to end
```

### 6.2 `scripts/03-openshell.sh` ✅

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"; need oc helm
require_env OPENSHELL_CHART_VERSION

oc get ns "${OPENSHELL_NAMESPACE}" >/dev/null 2>&1 || oc create ns "${OPENSHELL_NAMESPACE}"

# Sandboxes run under this service account and OpenShell requires privileged.
oc adm policy add-scc-to-user privileged -z openshell-sandbox -n "${OPENSHELL_NAMESPACE}"

helm upgrade --install openshell oci://ghcr.io/nvidia/openshell/helm-chart \
  --version "${OPENSHELL_CHART_VERSION}" -n "${OPENSHELL_NAMESPACE}" \
  -f "${ROOT}/helm/openshell-values.yaml" \
  --set "server.oidc.issuer=${ISSUER}" \
  --set "openshiftRoute.host=${ROUTE_HOST}" \
  --set "pkiInitJob.serverDnsNames[0]=${ROUTE_HOST}"     # the Route FQDN MUST be in the server cert SANs

oc -n "${OPENSHELL_NAMESPACE}" rollout status statefulset/openshell --timeout=5m \
  || die "gateway not ready. If CrashLooping: oc -n ${OPENSHELL_NAMESPACE} logs openshell-0.
An OIDC discovery 404 means the realm is missing or KEYCLOAK_REALM is misspelt."
```

Notes that cost hours once:

- **Why the SAN matters.** The chart creates the Route on every install. If the
  server certificate does not name the Route host, the Route exists, resolves,
  and fails its TLS handshake.
- **Let's Encrypt / cert-manager is optional.** With the chart's own CA (above)
  the `ca.crt` extracted in `gateway_login` is enough. ⚠️ I verified the
  Let's-Encrypt variant only: there, the Route serves a Let's Encrypt
  certificate and the CLI pins trust to `ca.crt` *without* falling back to the
  system store, so the issuing chain must be appended to `ca.crt`
  (`abds-owl/scripts/03-connect-gateway.sh`, "Appending the Let's Encrypt
  issuing chain"). With the self-signed chart CA no append is needed, but this
  repo has not run that combination — run the **Check** below.
- **`gateway add` without `--local`** registers an unauthenticated gateway and
  the CLI then refuses to log in. The `--oidc-*` flags are what make it OIDC.

**Check:** all of this, in order:

```bash
source scripts/lib.sh; openshell_scope admin
gateway_login                       # expect: "Authenticated via client credentials"
openshell whoami                    # expect: service-account-platform-admin, roles incl. openshell-admin
openshell status                    # expect: Status: Connected / Authenticated (OIDC)
```

If `status` says `connect error: transport error`, the mTLS bundle is missing
or its `ca.crt` does not chain to what the Route serves (see the note above). If
`whoami` works but shows no `openshell-admin`, fix 5.5/5.7 before going on.

> **Fallback if a service-account admin is refused (⚠️ untested):** create a
> human realm user `openshell-admin` with roles `openshell-admin`,
> `openshell-user`, `offline_access` and log in once with the browser flow
> (`openshell gateway add … --oidc-client-id openshell-cli --oidc-scopes "openid offline_access"`),
> or headlessly with Playwright as in `abds-owl/docs/HEADLESS.md`
> (`OPENSHELL_NO_BROWSER=1` does **not** help there: it aborts before printing
> the URL). Then run step 04 in that scope instead of `openshell_scope admin`.

---

## 7. Providers, workspace and sandboxes

OpenShell **providers** hold credentials outside the sandbox and inject them on
egress; a **profile** declares which env var carries the credential, which
hosts the sandbox may reach with it, and which binaries may use it. A new
gateway starts with an empty profile catalog, so import the profiles first.

Three rules that each cost a debugging session in `abds-owl`:

1. **`--credential` is keyed by the env var the profile declares**, not by the
   credential's `name`. `--credential api_key=…` is rejected with *"provider
   credentials are not declared by profile …: api_key"*, which reads as if the
   profile lacked a credential it plainly has. ✅
2. **Base URL and model are not provider config.** `--config` registers them but
   they are not injected into the sandbox environment. They go in as `--env` at
   exec time. Without a base URL, Claude Code and codex-cli target their
   vendor's public endpoint, which the policy does not allow, and the only
   symptom is the agent hanging until it times out. ✅
3. **A profile that declares `binaries:` also composes a `_provider_<name>`
   network-authorization group** (from OpenShell 0.1.3). That is what authorizes
   the endpoint; a later `policy set` does not remove it. Plan egress control
   around that. ✅

### 7.1 `providers/llm-claude.yaml.tpl` ✅ (from `byo-claude-profile.yaml`, audit collector dropped)

```yaml
id: tekton-llm-claude
display_name: LLM credential (Claude Code)
description: Model credential and egress grant for a Claude Code sandbox.
category: inference
inference_capable: true
credentials:
  # ANTHROPIC_AUTH_TOKEN (bearer), not ANTHROPIC_API_KEY (x-api-key): an
  # OpenShift MaaS / AI-Gateway endpoint rejects x-api-key with 401; Anthropic-
  # compatible vendors accept either. Bearer works against both.
  - name: api_key
    description: LLM API key, injected as ANTHROPIC_AUTH_TOKEN
    env_vars: [ANTHROPIC_AUTH_TOKEN]
    required: true
    auth_style: bearer
    header_name: authorization
endpoints:
  - host: "<llm-host>"
    port: <llm-port>
    protocol: rest
    access: read-write
    enforcement: enforce
binaries:
  - /usr/local/bin/claude
  - /usr/bin/curl          # egress is attributed to the process that connects
```

### 7.2 `providers/llm-codex.yaml.tpl` ✅ (from `byo-codex-profile.yaml`)

```yaml
id: tekton-llm-codex
display_name: LLM credential (Codex)
description: Model credential and egress grant for a Codex sandbox.
category: inference
inference_capable: true
credentials:
  - name: api_key
    description: LLM API key, injected as OPENAI_API_KEY
    env_vars: [OPENAI_API_KEY]
    required: true
    auth_style: bearer
    header_name: authorization
endpoints:
  # Must speak the OpenAI RESPONSES API, URL ending in /v1. codex-cli has
  # rejected wire_api="chat" outright since 0.146, and sends MCP tools as
  # "type":"namespace" tools that only Responses carries. An OpenShift MaaS
  # endpoint 500s on /v1/responses unless the model was published with
  # apiFormat: openai-responses.
  - host: "<llm-host>"
    port: <llm-port>
    protocol: rest
    access: read-write
    enforcement: enforce
binaries:
  - /usr/bin/codex          # which path the binary lands on has varied across image revisions
  - /usr/local/bin/codex
  - /usr/bin/curl
```

### 7.3 `providers/github.yaml` ⚠️

The documented example profile (OpenShell docs, *Providers → Overview*), widened
to `git`/`gh`. **Only the REST half is documented**; the git-over-HTTPS half is
not, because GitHub's git endpoints expect HTTP **Basic** auth
(`x-access-token:<token>`) and this profile injects a **Bearer** header.

```yaml
id: tekton-github
display_name: GitHub
description: GitHub REST API (and git over HTTPS, see the check)
category: source-control
credentials:
  - name: api_token
    env_vars: [GITHUB_TOKEN]
    required: true
    auth_style: bearer
    header_name: Authorization
discovery:
  credentials: [api_token]
endpoints:
  - host: api.github.com
    port: 443
    protocol: rest
    access: read-write        # the docs example is read-only; widen only if the agent opens PRs
    enforcement: enforce
  - host: github.com          # ⚠️ git clone/push
    port: 443
    protocol: rest
    access: read-write
    enforcement: enforce
binaries:
  - /usr/bin/curl
  - /usr/bin/git
  - /usr/bin/gh
```

**Check (⚠️):** after the sandboxes exist (7.6), from the runner scope:

```bash
openshell sandbox exec -n sbx-claude --workspace ci --no-tty -- \
  curl -sS -o /dev/null -w '%{http_code}\n' https://api.github.com/user     # expect 200
openshell sandbox exec -n sbx-claude --workspace ci --no-tty -- \
  git ls-remote https://github.com/<owner>/<private-repo>.git HEAD         # expect a SHA
```

If REST works and git does not: do **not** fight the proxy. Clone *outside* the
sandbox in a separate Tekton task (`git-clone` with a Secret) and hand the tree
over with `openshell sandbox upload`. That is how `abds-owl`'s `run-agent.sh`
works too: the runtime clones before the session starts so the agent only sees
files. Also check `openshell provider profile lint -f providers/github.yaml`
first; if `lint` rejects `category` or `discovery`, delete those two keys.

### 7.4 `policies/sandbox-policy.yaml.tpl` ✅ (structure from `abds-owl/policies`)

**A sandbox created without `--policy` never becomes usable.** It sits in
`Provisioning` with *ConfigurationInvalid: Effective configuration could not be
activated*. (Confirmed in the test; recreating with a policy reached `Ready` in
about 30 s once the image was pulled.)

```yaml
version: 1
filesystem_policy:
  include_workdir: true
  read_only: [/usr, /lib, /proc, /dev/urandom, /app, /etc, /var/log]
  read_write: [/sandbox, /tmp, /dev/null]
landlock:
  compatibility: best_effort
process:
  run_as_group: sandbox
  run_as_user: sandbox
network_policies:
  llm_claude:
    name: llm-claude
    binaries:
      - path: /usr/local/bin/claude
      - path: /usr/bin/node
    endpoints:
      - { host: "${CLAUDE_HOST}", port: ${CLAUDE_PORT}, protocol: rest, access: full, enforcement: enforce }
  llm_codex:
    name: llm-codex
    binaries:
      - path: /usr/bin/codex
      - path: /usr/local/bin/codex
      - path: /usr/bin/node
      - path: /usr/lib/node_modules/@openai/**
    endpoints:
      - { host: "${CODEX_HOST}", port: ${CODEX_PORT}, protocol: rest, access: full, enforcement: enforce }
```

The same file is used for both sandboxes; the unused group is harmless. `policy
set` **replaces** the whole policy, so keep everything in this one document.

### 7.5 `scripts/04-bootstrap.sh`

Runs as `platform-admin`. Idempotent where the CLI allows: each `|| true` is
commented, because a silent `|| true` once hid a real failure for hours.

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"; need openshell oc envsubst jq
require_env WORKSPACE SANDBOX_CLAUDE SANDBOX_CODEX SANDBOX_IMAGE_CLAUDE SANDBOX_IMAGE_CODEX \
            ANTHROPIC_BASE_URL ANTHROPIC_AUTH_TOKEN CODEX_BASE_URL OPENAI_API_KEY GITHUB_TOKEN

openshell_scope admin
gateway_login
openshell whoami | grep -q openshell-admin || die "not logged in as an admin"

# --- workspace, and the Tekton identity as a member ------------------------
openshell workspace create --name "${WORKSPACE}" || warn "workspace exists (fine)"
RUNNER_SUBJECT="$(cat "${ROOT}/.scopes/sa-pipeline-runner.subject")"
# Membership is keyed by Keycloak SUBJECT UUID. A realm re-import re-mints it:
# re-run this script after any re-import or the pipeline fails with
# "not a member of workspace 'ci'".
openshell workspace member add --workspace "${WORKSPACE}" --subject "${RUNNER_SUBJECT}" --role user \
  || warn "already a member (fine)"

# --- profiles ----------------------------------------------------------------
split_host_port "${ANTHROPIC_BASE_URL}"; CLAUDE_HOST="${SPLIT_HOST}"; CLAUDE_PORT="${SPLIT_PORT}"
split_host_port "${CODEX_BASE_URL}";     CODEX_HOST="${SPLIT_HOST}";  CODEX_PORT="${SPLIT_PORT}"
# The CLI infers a file's format from its NAME; a bare mktemp name is rejected
# with "unsupported provider profile file format". Use real .yaml names.
OUT="$(mktemp -d)"
sed -e "s|<llm-host>|${CLAUDE_HOST}|g" -e "s|<llm-port>|${CLAUDE_PORT}|g" "${ROOT}/providers/llm-claude.yaml.tpl" > "${OUT}/llm-claude.yaml"
sed -e "s|<llm-host>|${CODEX_HOST}|g"  -e "s|<llm-port>|${CODEX_PORT}|g"  "${ROOT}/providers/llm-codex.yaml.tpl"  > "${OUT}/llm-codex.yaml"
cp "${ROOT}/providers/github.yaml" "${OUT}/github.yaml"
for f in llm-claude llm-codex github; do
  openshell provider profile lint -f "${OUT}/${f}.yaml"
  # import refuses an id that exists; on re-run use `profile update <id> -f` with the live
  # resource_version spliced in (see abds-owl scripts/lib-owl.sh profile_apply)
  openshell provider profile import -f "${OUT}/${f}.yaml" --workspace "${WORKSPACE}" \
    || warn "profile ${f} exists; update it by hand if its content changed"
done

# --- providers (credentials never enter the Tekton pod) ----------------------
mkprov() {   # <name> <type> <ENVVAR>   — value is read from the environment of this script
  openshell provider create --name "$1" --type "$2" --credential "$3=${!3}" --workspace "${WORKSPACE}" \
    || warn "provider $1 exists (delete it to change the credential)"
}
mkprov llm-claude tekton-llm-claude ANTHROPIC_AUTH_TOKEN
mkprov llm-codex  tekton-llm-codex  OPENAI_API_KEY
mkprov github     tekton-github     GITHUB_TOKEN

# --- policy + sandboxes ------------------------------------------------------
export CLAUDE_HOST CLAUDE_PORT CODEX_HOST CODEX_PORT
envsubst < "${ROOT}/policies/sandbox-policy.yaml.tpl" > "${OUT}/policy.yaml"

make_sandbox() {   # <name> <image> <llm-provider>
  # A sandbox that already exists makes `create` do nothing, silently: delete first if you changed providers.
  openshell sandbox create --name "$1" --workspace "${WORKSPACE}" --from "$2" \
    --policy "${OUT}/policy.yaml" --provider "$3" --provider github --detach \
    || warn "sandbox $1 exists"
}
make_sandbox "${SANDBOX_CLAUDE}" "${SANDBOX_IMAGE_CLAUDE}" llm-claude
make_sandbox "${SANDBOX_CODEX}"  "${SANDBOX_IMAGE_CODEX}"  llm-codex

for s in "${SANDBOX_CLAUDE}" "${SANDBOX_CODEX}"; do
  for _ in $(seq 1 60); do
    ph="$(openshell sandbox list --workspace "${WORKSPACE}" | awk -v n="$s" '$1==n{print $NF}')"
    [[ "$ph" == Ready ]] && break; sleep 10
  done
  [[ "$ph" == Ready ]] || { openshell sandbox get "$s" --workspace "${WORKSPACE}"; die "$s never became Ready"; }
done
say "sandboxes ready"
```

Notes:

- **Providers are attached at create time.** Attaching later works only if you
  use the CLI's attach command; the safe move after changing a credential is to
  delete and recreate the sandbox.
- **Each sandbox gets one LLM provider.** Attaching both LLM providers to one
  sandbox is ⚠️ untested; two sandboxes (one per harness) is the tested shape
  (one harness per sandbox).
- **Sandbox pods are `imagePullPolicy: IfNotPresent`.** If you rebuild an image,
  change the tag.
- A throwaway sandbox needs `--no-keep` only for a one-shot `create -- <cmd>`;
  these are long-lived, so omit it.
- The `openshell sandbox create` output ("Image pulled") streams until ready
  even with `--detach` on some versions; if the call exceeds your tool timeout,
  run it in the background and poll `sandbox list`.

**Check:**

```bash
openshell sandbox list --workspace ci        # both Ready
openshell sandbox exec -n sbx-claude --workspace ci --no-tty -- sh -c 'echo ok'
```

---

## 8. Tekton

### 8.1 The step image: `images/runner/Containerfile`

The Tekton step needs the `openshell` CLI and nothing else. ⚠️ The asset name
below follows the pattern in `abds-owl/docs/RUN-THE-DEMO.md`; confirm it exists
for your version.

```dockerfile
FROM registry.access.redhat.com/ubi9/ubi-minimal:9.6
ARG OPENSHELL_VERSION=0.1.4
RUN microdnf install -y tar gzip jq curl-minimal && microdnf clean all
RUN curl -fsSL "https://github.com/NVIDIA/OpenShell/releases/download/v${OPENSHELL_VERSION}/openshell-x86_64-unknown-linux-musl.tar.gz" \
      | tar xzf - -C /usr/local/bin openshell \
 && chmod 0755 /usr/local/bin/openshell && openshell --version
# OpenShift runs steps under an arbitrary UID: keep HOME and XDG dirs under /tmp (the Task does).
USER 1001
```

Build and push: `podman build -t "$RUNNER_IMAGE" images/runner && podman push "$RUNNER_IMAGE"`
(use a build host that matches the cluster architecture).

### 8.2 `scripts/05-tekton.sh`

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"; need oc
require_env CI_NAMESPACE RUNNER_CLIENT_SECRET RUNNER_IMAGE

oc apply -f - <<'EOF'
apiVersion: operators.coreos.com/v1alpha1
kind: Subscription
metadata: { name: openshift-pipelines-operator-rh, namespace: openshift-operators }
spec:
  channel: latest                       # ⚠️ confirm: oc get packagemanifest ... defaultChannel
  name: openshift-pipelines-operator-rh
  source: redhat-operators
  sourceNamespace: openshift-marketplace
EOF
until oc get crd tasks.tekton.dev >/dev/null 2>&1; do sleep 5; done
oc get ns "${CI_NAMESPACE}" >/dev/null 2>&1 || oc new-project "${CI_NAMESPACE}"

# 1. the ONE secret the pipeline owns
oc -n "${CI_NAMESPACE}" create secret generic openshell-oidc \
  --from-literal=client-secret="${RUNNER_CLIENT_SECRET}" --dry-run=client -o yaml | oc apply -f -

# 2. the mTLS bundle (public client cert for the gateway's mTLS listener)
TMP="$(mktemp -d)"
for k in ca.crt tls.crt tls.key; do
  oc -n "${OPENSHELL_NAMESPACE}" get secret openshell-client-tls -o "jsonpath={.data.${k//./\\.}}" | base64 -d > "${TMP}/${k}"
done
# ⚠️ Let's Encrypt Route: append the issuing chain to ca.crt first (see 6.2 notes).
oc -n "${CI_NAMESPACE}" create secret generic openshell-mtls \
  --from-file="${TMP}/ca.crt" --from-file="${TMP}/tls.crt" --from-file="${TMP}/tls.key" \
  --dry-run=client -o yaml | oc apply -f -
rm -rf "${TMP}"

# 3. Task + Pipeline
sed "s|__RUNNER_IMAGE__|${RUNNER_IMAGE}|g" "${ROOT}/tekton/task-openshell-sandbox-test.yaml" | oc -n "${CI_NAMESPACE}" apply -f -
oc -n "${CI_NAMESPACE}" apply -f "${ROOT}/tekton/pipeline.yaml"
```

> **Two secrets, with different sensitivity.** `openshell-oidc` is a credential.
> `openshell-mtls` holds a client certificate and key that the chart generates
> for every CLI user: it identifies a *client of the gateway*, not a person
> (`mtls_auth` is off by default, so authorization still comes from the bearer
> token), but treat it as a secret anyway. Do **not** enable the gateway's
> `operator_enabled` mTLS mode for this: an `OU=operator` certificate is
> gateway-wide across all workspaces and cannot be revoked per certificate.

### 8.3 `tekton/task-openshell-sandbox-test.yaml`

Assertions, in order:

1. Login works and the identity is the service account. ✅
2. `exec` streams output and **propagates the exit code** (a command exits 7;
   the step asserts it saw 7). ✅
3. Sandbox isolation: the identity **cannot** reach a workspace it is not a
   member of. ✅
4. ⚠️ Optional smoke tests for the providers (`LLM_SMOKE=true`).

```yaml
apiVersion: tekton.dev/v1
kind: Task
metadata: { name: openshell-sandbox-test }
spec:
  params:
    - { name: gateway-url, type: string }
    - { name: issuer, type: string }
    - { name: client-id, type: string, default: pipeline-runner }
    - { name: workspace, type: string, default: ci }
    - { name: sandbox, type: string, default: sbx-claude }
    - { name: forbidden-workspace, type: string, default: default,
        description: "A workspace the identity is NOT a member of; access must be refused." }
    - { name: llm-smoke, type: string, default: "false" }
    - { name: llm-base-url, type: string, default: "" }
    - { name: llm-model, type: string, default: "" }
  results:
    - { name: exit-code-seen, description: "Exit code the sandbox command returned" }
  volumes:
    - { name: mtls, secret: { secretName: openshell-mtls } }
  steps:
    - name: test
      image: __RUNNER_IMAGE__
      env:
        - name: OPENSHELL_OIDC_CLIENT_SECRET
          valueFrom: { secretKeyRef: { name: openshell-oidc, key: client-secret } }
        - { name: OPENSHELL_NO_BROWSER, value: "1" }
        - { name: HOME, value: /tmp/home }
        - { name: XDG_CONFIG_HOME, value: /tmp/xdg/config }
        - { name: XDG_STATE_HOME,  value: /tmp/xdg/state }
        - { name: XDG_DATA_HOME,   value: /tmp/xdg/data }
      volumeMounts: [{ name: mtls, mountPath: /mtls, readOnly: true }]
      script: |
        #!/usr/bin/env bash
        set -euo pipefail
        mkdir -p "$HOME" "$XDG_CONFIG_HOME"

        # 1. register + log in (client-credentials; the secret MUST already be in the env)
        openshell gateway add "$(params.gateway-url)" --name owl \
          --oidc-issuer "$(params.issuer)" --oidc-client-id "$(params.client-id)" \
          --oidc-audience openshell-cli
        # mTLS bundle goes in AFTER add (verified order)
        mkdir -p "$XDG_CONFIG_HOME/openshell/gateways/owl/mtls"
        cp /mtls/ca.crt /mtls/tls.crt /mtls/tls.key "$XDG_CONFIG_HOME/openshell/gateways/owl/mtls/"

        openshell status
        openshell whoami | tee /tmp/whoami
        grep -q "service-account-$(params.client-id)" /tmp/whoami

        # 2. exec streams output and returns the remote exit code
        set +e
        openshell sandbox exec -n "$(params.sandbox)" --workspace "$(params.workspace)" \
          --timeout 60 --no-tty -- sh -c 'echo hello-from-sandbox; echo to-stderr >&2; exit 7'
        rc=$?
        set -e
        echo "remote exit code: ${rc}"
        printf '%s' "${rc}" > "$(results.exit-code-seen.path)"
        [[ "${rc}" == 7 ]] || { echo "FAIL: expected exit code 7, got ${rc}"; exit 1; }

        # 3. isolation: a workspace we are not a member of must refuse us
        if openshell sandbox list --workspace "$(params.forbidden-workspace)" >/tmp/forbidden 2>&1; then
          echo "FAIL: listed a workspace we are not a member of"; cat /tmp/forbidden; exit 1
        fi
        grep -qi "not a member\|permission" /tmp/forbidden \
          || { echo "FAIL: refusal was not an authorization error:"; cat /tmp/forbidden; exit 1; }
        echo "isolation OK"

        # 4. ⚠️ optional provider smoke tests
        if [[ "$(params.llm-smoke)" == "true" ]]; then
          openshell sandbox exec -n "$(params.sandbox)" --workspace "$(params.workspace)" --timeout 120 --no-tty \
            --env "ANTHROPIC_BASE_URL=$(params.llm-base-url)" --env "ANTHROPIC_MODEL=$(params.llm-model)" \
            -- claude -p "Reply with exactly the single word PONG" | tee /tmp/llm
          grep -q PONG /tmp/llm
          openshell sandbox exec -n "$(params.sandbox)" --workspace "$(params.workspace)" --no-tty -- \
            curl -sS -o /dev/null -w '%{http_code}' https://api.github.com/user | grep -q 200
          echo "provider smoke OK"
        fi
```

Notes:

- `openshell sandbox exec` **blocks until the command ends, streams output in
  real time, and exits with the remote command's exit code.** `--timeout`
  seconds bounds it (0 = none). Stdin can be piped in. ✅ This is the property a
  pipeline step needs.
- The step is `set -euo pipefail`; the exec is wrapped in `set +e/-e` so the
  *expected* non-zero exit does not abort the step.
- A running sandbox is shared: concurrent PipelineRuns exec into the same pod.
  For parallel runs create a sandbox per run, in the task, and delete it in a
  `finally` task (the Task would then need the *admin* role — keep that out of
  the pipeline; prefer a pool of pre-created sandboxes).

### 8.4 `tekton/pipeline.yaml`

```yaml
apiVersion: tekton.dev/v1
kind: Pipeline
metadata: { name: openshell-smoke }
spec:
  params:
    - { name: gateway-url, type: string }
    - { name: issuer, type: string }
    - { name: sandbox, type: string, default: sbx-claude }
    - { name: llm-smoke, type: string, default: "false" }
    - { name: llm-base-url, type: string, default: "" }
    - { name: llm-model, type: string, default: "" }
  tasks:
    - name: sandbox-test
      taskRef: { name: openshell-sandbox-test }
      params:
        - { name: gateway-url, value: $(params.gateway-url) }
        - { name: issuer, value: $(params.issuer) }
        - { name: sandbox, value: $(params.sandbox) }
        - { name: llm-smoke, value: $(params.llm-smoke) }
        - { name: llm-base-url, value: $(params.llm-base-url) }
        - { name: llm-model, value: $(params.llm-model) }
```

### 8.5 `scripts/06-run.sh`

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"; need oc jq
SBX="${1:-${SANDBOX_CLAUDE}}"; SMOKE="${2:-false}"
NAME="smoke-$(date +%s)"
oc -n "${CI_NAMESPACE}" create -f - <<EOF
apiVersion: tekton.dev/v1
kind: PipelineRun
metadata: { name: ${NAME} }
spec:
  pipelineRef: { name: openshell-smoke }
  params:
    - { name: gateway-url, value: "${GATEWAY_URL}" }
    - { name: issuer, value: "${ISSUER}" }
    - { name: sandbox, value: "${SBX}" }
    - { name: llm-smoke, value: "${SMOKE}" }
    - { name: llm-base-url, value: "${ANTHROPIC_BASE_URL:-}" }
    - { name: llm-model, value: "${ANTHROPIC_MODEL:-}" }
EOF
oc -n "${CI_NAMESPACE}" wait --for=condition=Succeeded=True --timeout=10m "pipelinerun/${NAME}" \
  || { oc -n "${CI_NAMESPACE}" get pipelinerun "${NAME}" -o json | jq '.status.conditions'; \
       oc -n "${CI_NAMESPACE}" logs -l tekton.dev/pipelineRun="${NAME}" --all-containers --tail=-1; die "pipeline failed"; }
oc -n "${CI_NAMESPACE}" get pipelinerun "${NAME}" -o json | jq -r '.status.conditions[0].message'
oc -n "${CI_NAMESPACE}" logs -l tekton.dev/pipelineRun="${NAME}" --all-containers --tail=-1 | tail -20
```

### 8.6 `scripts/99-teardown.sh`

```bash
#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
openshell_scope admin; gateway_login
for s in "${SANDBOX_CLAUDE}" "${SANDBOX_CODEX}"; do openshell sandbox delete "$s" --workspace "${WORKSPACE}" || true; done
for p in llm-claude llm-codex github; do openshell provider delete "$p" --workspace "${WORKSPACE}" || true; done
openshell workspace delete "${WORKSPACE}" || true
oc delete project "${CI_NAMESPACE}" --ignore-not-found
helm -n "${OPENSHELL_NAMESPACE}" uninstall openshell || true
# Keycloak/realm left in place on purpose: deleting the realm voids every membership.
# To remove it: DELETE /admin/realms/${KEYCLOAK_REALM}
```

---

## 9. Run order

```bash
cp .env.example .env     # fill CLUSTER_APPS_DOMAIN, secrets (openssl rand -hex 24), LLM + GitHub values
scripts/00-prereqs.sh    # checks the tools in section 2 and the cluster login
scripts/01-keycloak.sh   # copy the printed KEYCLOAK_ADMIN_* into .env
scripts/02-realm.sh      # Check: client_credentials token has aud=openshell-cli and role openshell-user
scripts/03-openshell.sh  # Check: gateway_login + whoami + status
scripts/04-bootstrap.sh  # Check: both sandboxes Ready
podman build -t "$RUNNER_IMAGE" images/runner && podman push "$RUNNER_IMAGE"
scripts/05-tekton.sh
scripts/06-run.sh sbx-claude         # then:  scripts/06-run.sh sbx-claude true   (provider smoke)
```

`00-prereqs.sh` need only run `need oc helm jq curl openssl envsubst podman`,
`oc whoami`, `oc auth can-i '*' '*'`, and warn when `openshell` is missing.

### Acceptance criteria — the pipeline run is successful when

| # | Evidence |
|---|---|
| 1 | The step log shows `Authenticated via client credentials` and `service-account-pipeline-runner`. |
| 2 | `hello-from-sandbox` and `to-stderr` appear in the step log and `remote exit code: 7` is printed. |
| 3 | `isolation OK` is printed (a non-member workspace was refused). |
| 4 | Result `exit-code-seen` is `7`. |
| 5 | With `llm-smoke=true`: `provider smoke OK` (⚠️ — provider injection and the GitHub profile are the least verified parts). |

---

## 10. Troubleshooting (every row happened)

| Symptom | Cause / fix |
|---|---|
| `gateway add` ends in `Device authorization request failed (status 401 …)` | The client secret was not in the environment when `gateway add` ran; it logs in immediately. Export `OPENSHELL_OIDC_CLIENT_SECRET`, `gateway remove`, add again. |
| After login, `openshell whoami`: `connect error: transport error` | mTLS bundle missing, or `ca.crt` does not chain to the certificate the Route serves (Let's Encrypt: append the issuing chain). |
| `OIDC credentials are missing; run openshell gateway login owl` | Same cause as the first row, seen on a later command: the secret is not exported in *this* shell/step. It must stay set for every command (the CLI renews tokens by repeating the grant). |
| `Authentication: Authenticated (OIDC; authorization denied)` | Token is valid but has no `openshell-user` role, or the audience is wrong. Re-run the 5.7 Check. |
| `not a member of workspace 'ci'` | Membership is keyed by subject UUID; the realm was re-imported, or `04` was not re-run. |
| Realm imports, every token rejected | A `clientScopes` array replaced the built-ins and removed `roles` (5.5). |
| Gateway pod CrashLoops on first install | The realm did not exist yet: its OIDC discovery returned 404. Run `02` before `03`. |
| No `openshell-0` pod at all, no CrashLoop | Namespace pod-security level. Keep `providerTokenGrants.spiffe.enabled: false`; if you enable SPIFFE the namespace must be labelled `privileged`. |
| Sandbox `Provisioning` forever: *ConfigurationInvalid* | Created without `--policy` (7.4). Delete and recreate with one. |
| Sandbox never Ready, `Permission denied (os error 13)` | Stock image under OpenShift's arbitrary UID. Use the rebuilt `owl-staff-sandbox*` images. |
| Sandbox `ImagePullBackOff` | Image built locally and never pushed; or `IfNotPresent` served a stale tag — change the tag. |
| Agent hangs ~180 s then times out | No `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` passed as `--env`; the harness is calling its vendor's public endpoint, which the policy blocks. |
| Provider create: `credentials are not declared by profile …: api_key` | Keyed by credential *name*; use the **env var** name (7, rule 1). |
| Profile import: `unsupported provider profile file format` | A bare `mktemp` filename. Use a `.yaml` name. |
| Codex fails to load its config | `CODEX_BASE_URL` is not a Responses API endpoint, or does not end in `/v1`. |
| `sandbox create` silently did nothing | The sandbox already existed (`|| true`). Delete it first. |
| Tekton step: `permission denied` writing under `$HOME` | OpenShift random UID. Keep HOME/XDG under `/tmp` (the Task does). |
| `Keycloak returned 409` importing the realm | Exists. Deleting it voids memberships and offline tokens; re-run `04` afterwards. |

---

## 11. What is still unverified, in the order to attack it

1. **`platform-admin` as a service account** can create workspaces, add members
   and create providers (6.2 Check). Fallback: human `openshell-admin` user.
2. **Self-signed chart CA with no Let's Encrypt**: that the mTLS bundle copied
   from `openshell-client-tls` is sufficient from a Tekton pod (6.2 notes).
3. **The Tekton pieces**: the runner image, the secret mounts and the Task's
   behaviour as an arbitrary UID. The login → exec → exit-code sequence itself
   is ✅ from a shell; running it inside a pod is not.
4. **OpenShell CLI release asset name** for your version (8.1).
5. **GitHub provider**: `lint` acceptance of `category`/`discovery`, bearer
   injection for REST, and *git over HTTPS* (7.3). Fallback: clone outside the
   sandbox and `openshell sandbox upload`.
6. **Two LLM providers on one sandbox**, and `claude -p` / `codex exec` smoke
   tests under injected credentials.
7. **OpenShell 0.1.10**: read, not run. Re-run section 9 end to end before
   trusting any ✅ here on that version. One thing to look for in particular:
   whether the CLI gained a token or client-assertion input, which would remove
   the static `pipeline-runner` secret — at that point a JWT-SVID from SPIRE
   could replace it, and only the login in the Task (8.3 step 1) would change.

Record each result next to its item here, as `abds-owl`'s `UNVERIFIED.md` does:
a guide that is only ever run by hand is one whose breakage is discovered by
the next person to follow it.
