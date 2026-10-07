#!/usr/bin/env bash
# Register SENTINEL's SPIFFE ID.
#
# PREVIEW, and never run against a cluster. Before trusting the selectors
# below, confirm the SENTINEL sandbox pod's ACTUAL namespace, service
# account and labels:
#
#   oc -n "${OWL_NAMESPACE}" get pod -l <your-sandbox-label> -o yaml
#
# Upstream's own script says the same thing, and for the same reason: a
# selector that does not match produces no SVID and no useful error.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc

SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-spire}"
TRUST_DOMAIN="${OWL_TRUST_DOMAIN:-esp.owl}"
SPIFFE_ID="spiffe://${TRUST_DOMAIN}/ns/${OWL_NAMESPACE}/sandbox/sentinel-tf1"
SANDBOX_SA="${OWL_SENTINEL_SERVICE_ACCOUNT:-default}"

say "Registering ${SPIFFE_ID}"
warn "Selectors below assume namespace=${OWL_NAMESPACE}, serviceaccount=${SANDBOX_SA}. Verify first."

oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry create \
    -parentID "spiffe://${TRUST_DOMAIN}/spire/agent/k8s_psat/owl-cluster/spire-agent" \
    -spiffeID "${SPIFFE_ID}" \
    -selector "k8s:ns:${OWL_NAMESPACE}" \
    -selector "k8s:sa:${SANDBOX_SA}" \
    -selector "k8s:pod-label:app.kubernetes.io/name:sentinel-tf1"

say "Entries now registered:"
oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry show
