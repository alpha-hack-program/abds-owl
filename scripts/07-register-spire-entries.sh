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

say "Registering ${SPIFFE_ID}"
warn "Assumes namespace=${OPENSHELL_NAMESPACE}, serviceaccount=${SANDBOX_SA}. Verify first."

oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry create \
    -parentID "spiffe://${TRUST_DOMAIN}/spire/agent/k8s_psat/${CLUSTER_NAME}/spire-agent" \
    -spiffeID "${SPIFFE_ID}" \
    -selector "k8s:ns:${OPENSHELL_NAMESPACE}" \
    -selector "k8s:sa:${SANDBOX_SA}"

say "Entries now registered:"
oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry show
