#!/usr/bin/env bash
# Deploy SPIRE for the esp.owl trust domain.
#
# PREVIEW. On OpenShift this is Red Hat's Zero Trust Workload Identity
# Manager; the values here are the SPIRE Helm chart's, which that operator
# manages. Nothing in this script has been run against a cluster -- see
# UNVERIFIED.md -- so read spire/README.md and docs/SPIFFE.md first.
#
# Skip this entirely if you are using SENTINEL_AUTH=client-secret.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm

SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-spire}"
TRUST_DOMAIN="${OWL_TRUST_DOMAIN:-esp.owl}"

say "Adding the SPIFFE Helm repository"
helm repo add spiffe https://spiffe.github.io/helm-charts-hardened/ 2>/dev/null || true
helm repo update spiffe

oc get namespace "${SPIRE_NAMESPACE}" >/dev/null 2>&1 \
  || oc create namespace "${SPIRE_NAMESPACE}"

say "Deploying the SPIRE server (trust domain ${TRUST_DOMAIN})"
helm upgrade --install spire-server spiffe/spire-server \
  --namespace "${SPIRE_NAMESPACE}" \
  -f "${OWL_ROOT}/spire/values-spire-server.yaml" \
  --set "trustDomain=${TRUST_DOMAIN}" \
  --wait --timeout 5m

say "Deploying the SPIRE agent"
helm upgrade --install spire-agent spiffe/spire-agent \
  --namespace "${SPIRE_NAMESPACE}" \
  -f "${OWL_ROOT}/spire/values-spire-agent.yaml" \
  --set "trustDomain=${TRUST_DOMAIN}" \
  --wait --timeout 5m

say "Next: scripts/06-register-spire-entries.sh"
