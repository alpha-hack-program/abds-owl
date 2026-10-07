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

# owl-spire, not `spire`: the keycloak-oidc demo deploys its own SPIRE with
# trust domain openshell.demo, and `helm upgrade --install spire-server` in a
# shared namespace would silently replace it.
SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-owl-spire}"
TRUST_DOMAIN="${SPIRE_TRUST_DOMAIN:-esp.owl}"

# A SPIRE agent is a DaemonSet and the Workload API socket is a hostPath, so
# two SPIRE installs on one cluster contend for the same node-level
# resources. Refuse rather than find out during a demo.
for other in $(oc get ns -o name 2>/dev/null | sed 's|namespace/||'); do
  [[ "${other}" == "${SPIRE_NAMESPACE}" ]] && continue
  if oc -n "${other}" get daemonset spire-agent >/dev/null 2>&1; then
    die "a SPIRE agent is already running in namespace ${other}.
  Two SPIRE installs contend for the same node-level Workload API socket.
  Either reuse that one (SPIRE_NAMESPACE=${other}, and register OWL's entry
  in its trust domain), or remove it first. SENTINEL_AUTH=client-secret
  skips SPIRE entirely and is the recommended first run."
  fi
done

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
