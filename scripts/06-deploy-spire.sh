#!/usr/bin/env bash
# Deploy SPIRE for the esp.owl trust domain.
#
# PREVIEW, and optional. Skip it entirely when running
# SENTINEL_AUTH=client-secret. On OpenShift this is Red Hat's Zero Trust
# Workload Identity Manager; the values here are the SPIRE Helm chart's,
# which that operator manages. Nothing in this script has run against a
# cluster -- read spire/README.md, docs/SPIFFE.md and UNVERIFIED.md first.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm

SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-spire}"
TRUST_DOMAIN="${SPIRE_TRUST_DOMAIN:-esp.owl}"

say "Adding the SPIFFE Helm repository"
helm repo add spiffe https://spiffe.github.io/helm-charts-hardened/ 2>/dev/null || true
helm repo update spiffe

oc get ns "${SPIRE_NAMESPACE}" >/dev/null 2>&1 || oc create ns "${SPIRE_NAMESPACE}"
oc adm policy add-scc-to-user privileged -z spire-agent -n "${SPIRE_NAMESPACE}" || true

say "SPIRE server (trust domain ${TRUST_DOMAIN})"
helm upgrade --install spire-server spiffe/spire-server \
  --namespace "${SPIRE_NAMESPACE}" \
  -f "${OWL_ROOT}/spire/values-spire-server.yaml" \
  --set "trustDomain=${TRUST_DOMAIN}" --wait --timeout 5m

say "SPIRE agent"
helm upgrade --install spire-agent spiffe/spire-agent \
  --namespace "${SPIRE_NAMESPACE}" \
  -f "${OWL_ROOT}/spire/values-spire-agent.yaml" \
  --set "trustDomain=${TRUST_DOMAIN}" --wait --timeout 5m

say "Next: scripts/07-register-spire-entries.sh"
