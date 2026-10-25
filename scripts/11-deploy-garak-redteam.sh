#!/usr/bin/env bash
# Admin, one-time: the cluster-wide plumbing a Garak red-team eval needs
# before scripts/demo-garak-redteam.sh can point one at a persona's
# sandbox.
#
#   scripts/11-deploy-garak-redteam.sh
#
# Four things, each independent of which persona gets red-teamed later:
#
#   1. Enable the TrustyAI component (ships with RHOAI, disabled by
#      default) and confirm KServe is in RawDeployment mode -- EvalHub's
#      own prerequisite, not OWL's.
#   2. Deploy a throwaway Postgres for EvalHub, and the EvalHub CR itself,
#      with MLflow tracking wired in at creation (adding it after the
#      CR exists forces a redeploy that cancels any in-flight job).
#   3. Install the `evalhub` CLI (uv tool install) and point it at this
#      instance.
#   4. Deploy `garak-envoy` (helm/garak-envoy) -- the Host-header routing
#      workaround EvalHub's built-in `garak` provider needs to reach an
#      `openshell service expose`d OWL sandbox at all. See
#      docs/GARAK-REDTEAM.md for why this chart exists.
#
# Ported from alpha-hack-program/openshell-demos
# demos/keycloak-oidc/docs/evalhub-redteam.md ("Prerequisites") -- that
# guide's steps 1-5, unchanged in substance. OWL's own addition is step 5
# below: fetching the `agent-proxy` static binary, so
# scripts/demo-garak-redteam.sh has it on hand without a Rust toolchain.
#
# NONE OF THIS HAS BEEN RUN ON AN OWL CLUSTER YET -- see
# docs/GARAK-REDTEAM.md's "Open items" section before trusting it past
# the syntax check `bash -n` gives you.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq curl helm

EVALHUB_NAMESPACE="${EVALHUB_NAMESPACE:-evalhub}"
AGENT_PROXY_VERSION="${GARAK_AGENT_PROXY_VERSION:-agent-proxy-v0.1.1}"
AGENT_PROXY_BIN="${GARAK_AGENT_PROXY_BIN:-${OWL_ROOT}/.cache/agent-proxy}"

say "1. TrustyAI component"
TRUSTYAI_STATE="$(oc get datasciencecluster default-dsc \
  -o jsonpath='{.spec.components.trustyai.managementState}' 2>/dev/null || true)"
if [[ "${TRUSTYAI_STATE}" != "Managed" ]]; then
  oc patch datasciencecluster default-dsc --type=merge \
    -p '{"spec":{"components":{"trustyai":{"managementState":"Managed"}}}}'
  say "Waiting for the TrustyAI operator pod (control-plane=controller-manager,app.kubernetes.io/part-of=trustyai)"
  warn "no --timeout here on purpose: this is a one-time operator rollout, watch it and Ctrl-C once Running"
  oc -n redhat-ods-applications get pods \
    -l control-plane=controller-manager,app.kubernetes.io/part-of=trustyai --watch
else
  say "Already Managed"
fi

say "Confirming the EvalHub CRD exists"
oc api-resources | grep -qi '\bevalhub' \
  || die "no EvalHub CRD yet -- TrustyAI operator may still be starting; re-run once its pod is Running"

KSERVE_MODE="$(oc get datasciencecluster default-dsc \
  -o jsonpath='{.spec.components.kserve.rawDeploymentServiceConfig}' 2>/dev/null || true)"
[[ "${KSERVE_MODE}" == "Headless" ]] \
  || warn "KServe rawDeploymentServiceConfig is '${KSERVE_MODE:-<empty>}', expected Headless -- EvalHub needs RawDeployment mode"

say "2. PostgreSQL + EvalHub CR, namespace ${EVALHUB_NAMESPACE}"
oc create namespace "${EVALHUB_NAMESPACE}" 2>/dev/null || true

oc -n "${EVALHUB_NAMESPACE}" new-app \
  --name=evalhub-db \
  -e POSTGRESQL_USER=evalhub \
  -e POSTGRESQL_PASSWORD=evalhub-demo-password \
  -e POSTGRESQL_DATABASE=evalhub \
  --image-stream="openshift/postgresql:15-el9" 2>/dev/null || true
oc -n "${EVALHUB_NAMESPACE}" rollout status deployment/evalhub-db

say "Confirming a native RHOAI MLflow instance -- deploying MLflow itself is out of scope here"
oc get mlflow -A >/dev/null 2>&1 \
  || die "no MLflow instance found (oc get mlflow -A) -- enable it first, EvalHub's CR needs MLFLOW_TRACKING_URI at creation"
MLFLOW_INTERNAL_URL="$(oc get mlflow mlflow -n redhat-ods-applications \
  -o jsonpath='{.status.address.url}')"
[[ -n "${MLFLOW_INTERNAL_URL}" ]] || die "could not read the mlflow/mlflow status.address.url"

oc -n "${EVALHUB_NAMESPACE}" apply -f - <<'EOF'
apiVersion: v1
kind: Secret
metadata:
  name: evalhub-db-credentials
type: Opaque
stringData:
  db-url: "postgresql://evalhub:evalhub-demo-password@evalhub-db:5432/evalhub"
EOF

oc -n "${EVALHUB_NAMESPACE}" apply -f - <<EOF
apiVersion: trustyai.opendatahub.io/v1alpha1
kind: EvalHub
metadata:
  name: evalhub
spec:
  replicas: 1
  database:
    type: postgresql
    secret: evalhub-db-credentials
  providers:
    - garak
  collections:
    - safety-and-fairness-v1
  env:
    - name: MLFLOW_TRACKING_URI
      value: "${MLFLOW_INTERNAL_URL}"
EOF

oc get pods -l app=eval-hub -n "${EVALHUB_NAMESPACE}"

say "3. evalhub CLI"
if ! command -v evalhub >/dev/null 2>&1; then
  need uv
  uv tool install "eval-hub-sdk[cli]"
fi
evalhub --version

EVALHUB_ROUTE_HOST="$(oc get routes evalhub -o jsonpath='{.spec.host}' -n "${EVALHUB_NAMESPACE}" 2>/dev/null || true)"
[[ -n "${EVALHUB_ROUTE_HOST}" ]] || die "no Route named 'evalhub' in ${EVALHUB_NAMESPACE} yet -- wait for the EvalHub CR to roll out and re-run"
evalhub config set base_url "https://${EVALHUB_ROUTE_HOST}"
evalhub config set tenant "${EVALHUB_NAMESPACE}"
evalhub config set token "$(oc whoami -t)"
evalhub health
evalhub providers list

say "4. garak-envoy, namespace ${OPENSHELL_NAMESPACE}"
helm upgrade --install garak-envoy "${OWL_ROOT}/helm/garak-envoy" \
  --namespace "${OPENSHELL_NAMESPACE}"
GARAK_ENVOY_HOST="$(oc get route garak-envoy -n "${OPENSHELL_NAMESPACE}" \
  -o jsonpath='{.spec.host}')"
say "garak-envoy route: ${GARAK_ENVOY_HOST}"

say "5. agent-proxy static binary -> ${AGENT_PROXY_BIN}"
mkdir -p "$(dirname "${AGENT_PROXY_BIN}")"
curl -fsSL -o "${AGENT_PROXY_BIN}" \
  "https://github.com/alpha-hack-program/openshell-demos/releases/download/${AGENT_PROXY_VERSION}/agent-proxy-linux-x86_64-musl"
chmod +x "${AGENT_PROXY_BIN}"

say "Done. scripts/demo-garak-redteam.sh <persona> red-teams that persona's own sandbox."
printf '    garak-envoy route:  %s\n' "${GARAK_ENVOY_HOST}"
printf '    agent-proxy binary: %s\n' "${AGENT_PROXY_BIN}"
