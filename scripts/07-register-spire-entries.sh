#!/usr/bin/env bash
# Register SENTINEL's SPIFFE ID.
#
# PREVIEW, never run against a cluster. Confirm the sandbox pod's ACTUAL
# namespace, service account and labels before trusting the selectors:
#
#   oc -n "${OPENSHELL_NAMESPACE}" get pods --show-labels
#
# A selector that does not match produces no SVID and no useful error.
# Upstream's own script carries the same warning, for the same reason.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc

SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-owl-spire}"
TRUST_DOMAIN="${SPIRE_TRUST_DOMAIN:-esp.owl}"
SPIFFE_ID="spiffe://${TRUST_DOMAIN}/ns/${OPENSHELL_NAMESPACE}/sandbox/sentinel-tf1"
SANDBOX_SA="${OWL_SENTINEL_SERVICE_ACCOUNT:-openshell-sandbox}"
CLUSTER_NAME="${SPIRE_CLUSTER_NAME:-owl-cluster}"

# A THIRD selector is mandatory, and this is not pedantry.
#
# Every OpenShell sandbox in this namespace runs under the same service
# account. Registering on `k8s:ns` + `k8s:sa` alone would therefore hand
# SENTINEL's SVID to Amaya's sandbox, Bruno's, and the admin's -- any of
# them could then mint SENTINEL's token and raise alerts. That is the exact
# confused-deputy this design claims to prevent, and it would be invisible:
# everything would work, and the attestation argument would be false.
#
# So narrow it to the pod. The selector below is a GUESS about how
# OpenShell labels sandbox pods; confirm it against a running one:
#
#   oc -n "${OPENSHELL_NAMESPACE}" get pods --show-labels | grep sentinel
#
# Then set OWL_SENTINEL_POD_SELECTOR to what you saw, e.g.
#   OWL_SENTINEL_POD_SELECTOR=k8s:pod-label:app.kubernetes.io/instance:sentinel-tf1
#   OWL_SENTINEL_POD_SELECTOR=k8s:pod-name:sentinel-tf1-0
POD_SELECTOR="${OWL_SENTINEL_POD_SELECTOR:-}"
if [[ -z "${POD_SELECTOR}" ]]; then
  die "OWL_SENTINEL_POD_SELECTOR is unset.

  Refusing to register on namespace and service account alone: every
  sandbox in ${OPENSHELL_NAMESPACE} shares the service account
  ${SANDBOX_SA}, so that entry would give Amaya's and Bruno's sandboxes
  SENTINEL's identity. Nothing would appear to be wrong.

  Find the real label:
    oc -n ${OPENSHELL_NAMESPACE} get pods --show-labels | grep sentinel
  then re-run with, for example:
    OWL_SENTINEL_POD_SELECTOR=k8s:pod-name:<the-pod> scripts/07-register-spire-entries.sh"
fi

say "Registering ${SPIFFE_ID}"
warn "Assumes namespace=${OPENSHELL_NAMESPACE}, serviceaccount=${SANDBOX_SA}. Verify first."
printf '    pod selector: %s\n' "${POD_SELECTOR}"

oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry create \
    -parentID "spiffe://${TRUST_DOMAIN}/spire/agent/k8s_psat/${CLUSTER_NAME}/spire-agent" \
    -spiffeID "${SPIFFE_ID}" \
    -selector "k8s:ns:${OPENSHELL_NAMESPACE}" \
    -selector "k8s:sa:${SANDBOX_SA}" \
    -selector "${POD_SELECTOR}"

say "Entries now registered:"
oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry show
