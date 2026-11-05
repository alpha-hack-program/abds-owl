#!/usr/bin/env bash
# Render and apply OWL's own tenant on the shared MCP Gateway (the
# `gitops/instance/mcp-gateway` chart in the sibling llm-d-guide repo --
# that chart is NOT part of this repo and is not installed as a tracked
# Helm release; it is rendered and `oc apply`'d directly).
#
# Why this script exists instead of a one-off `helm template | oc apply`:
# the chart's own values.yaml warns "NEVER use --set for anything under
# extraTenants -- Helm replaces the whole list item, silently dropping
# even `name`". There is no values file for OWL's tenant checked in
# anywhere (checked llm-d-guide's git history and working tree -- nothing);
# it was applied ad hoc at some point. Re-rendering with a partial list
# item would silently drop OWL's existing auth.filterToolList config. This
# script reconstructs OWL's ENTIRE tenant block every run, so it is the one
# place that config lives, and it is safe to re-run after a fresh cluster
# stands up both tenants from scratch.
#
# The chart also demands several DEFAULT-tenant fields on every single
# render, even one that only touches OWL's extraTenants entry, because this
# is one Gateway object shared with the keycloak-oidc demo's own tenant --
# confirmed the hard way: a first version of this script that only set
# gateway.publicHost/oidc.issuer silently (a) dropped mcp-gateway-owl from
# every listener's allowedRoutes (gateway.allowedNamespaces has no default
# merge with extraTenants' own namespaces -- it is a flat list the chart
# expects the caller to already include everything in) and (b) would have
# deleted the default tenant's own filterToolList/trusted-headers wristband
# (auth.filterToolList is chart-default-disabled, and the default tenant
# currently has it on). Rather than hand-copy any of this into another file
# that would drift, this script reads it all live off the cluster and fails
# fast if the default tenant doesn't exist yet -- see README.md step 1,
# deploy it first.
#
# Defaults to a dry-run diff. Pass --apply to actually apply.
#
#   scripts/provision-mcp-gateway-token-exchange.sh   # Keycloak + secret, run first
#   scripts/deploy-mcp-gateway-tenant.sh               # preview
#   scripts/deploy-mcp-gateway-tenant.sh --apply       # apply
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need curl jq oc helm

require_env LLM_D_GUIDE_DIR KEYCLOAK_HOST KEYCLOAK_REALM MCP_GATEWAY_REG_NAMESPACE MCP_GATEWAY_TENANT_PORT
CHART="${LLM_D_GUIDE_DIR}/gitops/instance/mcp-gateway"
[[ -d "${CHART}" ]] || die "no chart at ${CHART} -- is LLM_D_GUIDE_DIR pointed at a checkout of alpha-hack-program/llm-d-guide?"

: "${MCP_GATEWAY_TOKEN_EXCHANGE:=false}"
: "${MCP_GATEWAY_TOKEN_EXCHANGE_CACHE_TTL:=60}"
: "${MCP_GATEWAY_EXCHANGE_SECRET_NAME:=mcp-gateway-exchange-creds-owl}"
TENANT_PUBLIC_HOST="${MCP_GATEWAY_PUBLIC_HOST:-owl-mcp.$(apps_domain)}"
# OWL's own fixed naming -- not meant to vary by cluster, matching the
# mcp-gateway-trusted-headers-private-key-owl / public-key secrets already
# live. Parameterize if a second OWL-like tenant is ever needed.
PRIVATE_KEY_SECRET=mcp-gateway-trusted-headers-private-key-owl
PUBLIC_KEY_SECRET=mcp-gateway-trusted-headers-public-key

say "Discovering the default tenant's live config (openshift-ingress/mcp-gateway, mcp-gateway-authn, mcp-gateway-system/mcp-gateway-ext)"
oc get gateway mcp-gateway -n openshift-ingress >/dev/null 2>&1 \
  || die "no Gateway/mcp-gateway in openshift-ingress -- deploy the default tenant first (README.md 'The MCP Gateway (required)' step 1)"
DEFAULT_PUBLIC_HOST="$(oc get gateway mcp-gateway -n openshift-ingress \
  -o jsonpath='{.spec.listeners[?(@.name=="mcp")].hostname}')"
DEFAULT_OIDC_ISSUER="$(oc get authpolicy mcp-gateway-authn -n openshift-ingress \
  -o jsonpath='{.spec.defaults.rules.authentication.keycloak.jwt.issuerUrl}' 2>/dev/null || true)"
[[ -n "${DEFAULT_PUBLIC_HOST}" ]] || die "could not read the default tenant's publicHost off the live Gateway"

# gateway.allowedNamespaces has no default merge with extraTenants' own
# extensionNamespace -- it is a flat list every render must already
# contain in full, or OWL's (or any other tenant's) listener silently
# drops out of every Gateway listener's allowedRoutes. Read the live list
# and just make sure OWL's namespace is in it (covers the first-ever run).
# mapfile is bash 4+; macOS ships bash 3.2 (AGENTS.md), so plain word
# splitting it is -- namespace names never contain spaces.
# shellcheck disable=SC2206
ALLOWED_NAMESPACES=($(oc get gateway mcp-gateway -n openshift-ingress \
  -o jsonpath='{.spec.listeners[?(@.name=="mcp")].allowedRoutes.namespaces.selector.matchExpressions[0].values[*]}'))
[[ " ${ALLOWED_NAMESPACES[*]} " == *" ${MCP_GATEWAY_REG_NAMESPACE} "* ]] \
  || ALLOWED_NAMESPACES+=("${MCP_GATEWAY_REG_NAMESPACE}")

# auth.filterToolList is chart-default-disabled; the default tenant may
# already have it on (its own trusted-headers wristband, unrelated to
# OWL's). Read it live rather than silently turning it off for the default
# tenant on every OWL-only render.
DEFAULT_PRIVATE_KEY_SECRET="$(oc get authpolicy mcp-gateway-authn -n openshift-ingress \
  -o jsonpath='{.spec.defaults.rules.response.success.headers.x-mcp-authorized.wristband.signingKeyRefs[0].name}' 2>/dev/null || true)"
DEFAULT_PUBLIC_KEY_SECRET="$(oc get mcpgatewayextension mcp-gateway-ext -n mcp-gateway-system \
  -o jsonpath='{.spec.trustedHeadersKey.secretName}' 2>/dev/null || true)"
DEFAULT_FILTER_ENABLED=false
[[ -n "${DEFAULT_PRIVATE_KEY_SECRET}" ]] && DEFAULT_FILTER_ENABLED=true

printf '    gateway.publicHost=%s\n    gateway.allowedNamespaces=%s\n    oidc.issuer=%s\n    auth.filterToolList.enabled=%s\n' \
  "${DEFAULT_PUBLIC_HOST}" "${ALLOWED_NAMESPACES[*]}" "${DEFAULT_OIDC_ISSUER:-<empty: OIDC off on default tenant>}" "${DEFAULT_FILTER_ENABLED}"

VALUES="$(owl_tmpfile yaml mcp-gateway-owl-tenant)"
{
  printf 'gateway:\n  publicHost: %s\n  allowedNamespaces:\n' "${DEFAULT_PUBLIC_HOST}"
  for ns in "${ALLOWED_NAMESPACES[@]}"; do printf '    - %s\n' "${ns}"; done
  printf 'oidc:\n  issuer: %s\n' "${DEFAULT_OIDC_ISSUER}"
  if [[ "${DEFAULT_FILTER_ENABLED}" == "true" ]]; then
    cat <<EOF
auth:
  filterToolList:
    enabled: true
    privateKeySecretName: ${DEFAULT_PRIVATE_KEY_SECRET}
    publicKeySecretName: ${DEFAULT_PUBLIC_KEY_SECRET}
EOF
  fi
} > "${VALUES}"
cat >> "${VALUES}" <<EOF
extraTenants:
  - name: owl
    enabled: true
    publicHost: ${TENANT_PUBLIC_HOST}
    extensionNamespace: ${MCP_GATEWAY_REG_NAMESPACE}
    oidcIssuer: https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}
    port: ${MCP_GATEWAY_TENANT_PORT}
    auth:
      filterToolList:
        enabled: true
        privateKeySecretName: ${PRIVATE_KEY_SECRET}
        publicKeySecretName: ${PUBLIC_KEY_SECRET}
      tokenExchange:
        enabled: ${MCP_GATEWAY_TOKEN_EXCHANGE}
        cacheTtlSeconds: ${MCP_GATEWAY_TOKEN_EXCHANGE_CACHE_TTL}
        credentialSecretName: ${MCP_GATEWAY_EXCHANGE_SECRET_NAME}
        credentialSecretKey: basic-auth
EOF

say "Rendered values (${VALUES}):"
cat "${VALUES}"

RENDERED="$(owl_tmpfile yaml mcp-gateway-owl-rendered)"
helm template mcp-gateway "${CHART}" --include-crds -f "${VALUES}" > "${RENDERED}" \
  || die "helm template failed"

if [[ "${1:-}" == "--apply" ]]; then
  say "Applying"
  oc apply -f "${RENDERED}"
  say "Verify: oc get authpolicy mcp-gateway-authz-owl -n openshift-ingress -o yaml | grep -A20 oauth-token-exchange"
else
  say "Dry run (pass --apply to actually apply). Diff against the live cluster:"
  oc diff -f "${RENDERED}" || true
fi
