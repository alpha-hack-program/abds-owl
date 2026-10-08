#!/usr/bin/env bash
# Create the namespace, grant the SCCs, install OpenShell with the OIDC
# overlay, and import the realm.
#
# Adapted from alpha-hack-program/openshell-demos demos/base/scripts/
# 01-namespace-and-scc.sh + 02-install-openshell.sh and
# demos/keycloak-oidc/scripts/02-apply-oidc-overlay.sh (44b1312).
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm jq curl
require_env KEYCLOAK_HOST OPENSHELL_CHART_VERSION

APPS="$(apps_domain)"
ISSUER="https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}"
ROUTE_HOST="openshell-${OPENSHELL_NAMESPACE}.${APPS}"

say "Namespace ${OPENSHELL_NAMESPACE}"
oc get ns "${OPENSHELL_NAMESPACE}" >/dev/null 2>&1 \
  || oc create ns "${OPENSHELL_NAMESPACE}"

# The sandbox service account needs privileged: OpenShell's sandboxes use
# it. This is upstream's requirement, not OWL's.
say "Granting the privileged SCC to openshell-sandbox"
oc adm policy add-scc-to-user privileged \
  -z openshell-sandbox -n "${OPENSHELL_NAMESPACE}"

# --- values file and SANs ------------------------------------------------
EXTRA=()
if [[ "${CERT_MANAGER:-false}" == "true" ]]; then
  VALUES="${OWL_ROOT}/helm/openshell/values-oidc-certmanager.yaml"
  EXTRA+=(
    --set "certManager.serverDnsNames[2]=openshell.${OPENSHELL_NAMESPACE}.svc"
    --set "certManager.serverDnsNames[3]=openshell.${OPENSHELL_NAMESPACE}.svc.cluster.local"
  )
  say "cert-manager path: TLS managed by cert-manager, PKI job generates JWT keys only"
  if [[ -n "${LETSENCRYPT_CLUSTER_ISSUER:-}" ]]; then
    EXTRA+=(
      --set "certManager.serverIssuerRef.name=${LETSENCRYPT_CLUSTER_ISSUER}"
      --set "certManager.serverIssuerRef.kind=ClusterIssuer"
      --set "certManager.serverIssuerRef.group=cert-manager.io"
    )
  fi
else
  VALUES="${OWL_ROOT}/helm/openshell/values-oidc.yaml"
fi

if [[ "${OPENSHELL_ROUTE:-false}" == "true" ]]; then
  say "Passthrough Route path: server cert will include ${ROUTE_HOST}"
  if [[ "${CERT_MANAGER:-false}" == "true" ]]; then
    EXTRA+=(--set "certManager.serverDnsNames[4]=${ROUTE_HOST}")
  else
    EXTRA+=(--set "pkiInitJob.serverDnsNames[0]=${ROUTE_HOST}")
  fi
  EXTRA+=(--set "openshiftRoute.host=${ROUTE_HOST}")
fi

# SENTINEL's SPIFFE token grant. Off when running the client-secret
# fallback, so a cluster with no SPIRE does not get a gateway waiting on a
# Workload API socket that will never appear.
if [[ "${SENTINEL_AUTH:-spiffe}" != "spiffe" ]]; then
  say "SENTINEL_AUTH=${SENTINEL_AUTH}: disabling the SPIFFE token grant"
  EXTRA+=(--set "server.providerTokenGrants.spiffe.enabled=false")
fi

# The realm goes in BEFORE the chart, not after. The gateway resolves its
# OIDC issuer at startup and exits if discovery fails -- on a first install
# against an empty Keycloak that is a 404 on
# /realms/<realm>/.well-known/openid-configuration, and the StatefulSet
# sits in CrashLoopBackOff until the realm appears. Importing afterwards
# meant `rollout status` could never succeed, so the script died before
# reaching the import that would have fixed it.
say "Importing the ${KEYCLOAK_REALM} realm"
RENDERED="${OWL_ROOT}/keycloak/realm-export.rendered.json"
[[ -f "${RENDERED}" ]] || die "no rendered realm; run scripts/01-deploy-keycloak.sh first"
TOKEN="$(keycloak_admin_token)"
STATUS="$(curl -sS ${KEYCLOAK_INSECURE:+-k} -o /dev/null -w '%{http_code}' \
  -X POST "https://${KEYCLOAK_HOST}/admin/realms" \
  -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
  --data-binary "@${RENDERED}")"
case "${STATUS}" in
  201) say "Realm created" ;;
  409) warn "The realm already exists; delete it first to pick up changes to realm-export.json" ;;
  *)   die "Keycloak returned ${STATUS} importing the realm" ;;
esac

say "Installing OpenShell ${OPENSHELL_CHART_VERSION} (issuer ${ISSUER})"
helm upgrade --install openshell oci://ghcr.io/nvidia/openshell/helm-chart \
  --version "${OPENSHELL_CHART_VERSION}" \
  --namespace "${OPENSHELL_NAMESPACE}" \
  -f "${VALUES}" \
  --set "server.oidc.issuer=${ISSUER}" \
  "${EXTRA[@]+"${EXTRA[@]}"}"

oc -n "${OPENSHELL_NAMESPACE}" rollout status statefulset/openshell --timeout=5m \
  || die "the gateway did not become ready. If it is CrashLooping, read
  'oc -n ${OPENSHELL_NAMESPACE} logs openshell-0': an OIDC discovery 404
  means the realm is missing or ${KEYCLOAK_REALM} is misspelt in .env."

say "Next: scripts/03-connect-gateway.sh"
