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
CLUSTER_NAME="${SPIRE_CLUSTER_NAME:-owl-cluster}"
# The agent's own identity, for NODE attestation. Nothing to do with
# SENTINEL: this is which agents may join the trust domain at all.
AGENT_SA="${SPIRE_AGENT_SERVICE_ACCOUNT:-spire-agent}"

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
  --set "trustDomain=${TRUST_DOMAIN}" \
  --set "nodeAttestor.k8sPsat.clusters[0].name=${CLUSTER_NAME}" \
  --set "nodeAttestor.k8sPsat.clusters[0].serviceAccountAllowList[0]=${SPIRE_NAMESPACE}:${AGENT_SA}" \
  --wait --timeout 5m

say "SPIRE agent"
helm upgrade --install spire-agent spiffe/spire-agent \
  --namespace "${SPIRE_NAMESPACE}" \
  -f "${OWL_ROOT}/spire/values-spire-agent.yaml" \
  --set "trustDomain=${TRUST_DOMAIN}" --wait --timeout 5m

# ---------------------------------------------------------------- bundle CA
#
# Keycloak fetches the SPIFFE trust bundle from the federation bundle
# endpoint over TLS, and will not do it without trusting that certificate.
# The Keycloak CR references a secret named `spire-bundle-ca`; this creates
# it from whatever the endpoint actually serves.
#
# [VERIFY] If your SPIRE chart issues the serving certificate from a known
# CA (cert-manager, or the operator's own), prefer mounting that CA instead
# of scraping the leaf -- this will stop working the first time the
# certificate rotates.
KEYCLOAK_NS="${KEYCLOAK_NAMESPACE:-keycloak}"
BUNDLE_PORT="${SPIRE_BUNDLE_PORT:-8443}"

say "Capturing the bundle endpoint certificate for Keycloak"
CERT="$(owl_tmpfile pem spire-bundle)"
if oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
     sh -c "openssl s_client -connect 127.0.0.1:${BUNDLE_PORT} -showcerts </dev/null 2>/dev/null" \
     | sed -n '/BEGIN CERTIFICATE/,/END CERTIFICATE/p' > "${CERT}" \
   && [[ -s "${CERT}" ]]; then
  oc -n "${KEYCLOAK_NS}" delete secret spire-bundle-ca --ignore-not-found
  oc -n "${KEYCLOAK_NS}" create secret generic spire-bundle-ca \
    --from-file=spire-bundle-ca.pem="${CERT}"
  say "spire-bundle-ca created in ${KEYCLOAK_NS}"
  warn "Keycloak must be restarted to pick up a new truststore secret."
else
  warn "Could not read the bundle endpoint certificate on :${BUNDLE_PORT}.
  Keycloak will not be able to fetch the SPIFFE bundle, and every client
  assertion will be rejected for want of a key to verify it with. Check
  that federation.bundleEndpoint is enabled in spire/values-spire-server.yaml."
fi
rm -f "${CERT}"

say "Next: scripts/07-register-spire-entries.sh"
