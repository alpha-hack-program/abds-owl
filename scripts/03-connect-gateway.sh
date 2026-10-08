#!/usr/bin/env bash
# Point the local openshell CLI at the cluster's gateway, and turn on
# Providers v2.
#
# Default path is a port-forward, which is the official eval path. Set
# OPENSHELL_ROUTE=true for a passthrough Route instead -- not official, and
# it needs the server cert SAN that 02 adds when the same flag is set.
#
# From alpha-hack-program/openshell-demos demos/base/scripts/
# 03-connect-gateway.sh and demos/keycloak-oidc/scripts/
# 02-apply-oidc-overlay.sh (44b1312).
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc openshell

GATEWAY_NAME="${OPENSHELL_GATEWAY_NAME:-owl}"
MTLS_DIR="${HOME}/.config/openshell/gateways/${GATEWAY_NAME}/mtls"

if [[ "${OPENSHELL_ROUTE:-false}" == "true" ]]; then
  ROUTE_HOST="openshell-${OPENSHELL_NAMESPACE}.$(apps_domain)"
  GATEWAY_URL="https://${ROUTE_HOST}:443"
else
  GATEWAY_URL="https://127.0.0.1:8080"
fi

say "Extracting the mTLS client certificates"
mkdir -p "${MTLS_DIR}"
for pair in "ca.crt:ca\.crt" "tls.crt:tls\.crt" "tls.key:tls\.key"; do
  out="${pair%%:*}"; key="${pair##*:}"
  oc -n "${OPENSHELL_NAMESPACE}" get secret openshell-client-tls \
    -o "jsonpath={.data.${key}}" | base64 -d > "${MTLS_DIR}/${out}"
done
printf '    %s\n' "${MTLS_DIR}"

if [[ "${OPENSHELL_ROUTE:-false}" == "true" ]]; then
  say "Creating the passthrough Route (non-official path)"
  oc -n "${OPENSHELL_NAMESPACE}" get route openshell >/dev/null 2>&1 \
    || oc -n "${OPENSHELL_NAMESPACE}" create route passthrough openshell \
         --service=openshell --port=8080 --hostname="${ROUTE_HOST}"
  printf '    %s\n' "${ROUTE_HOST}"
else
  say "Starting a port-forward in the background"
  oc -n "${OPENSHELL_NAMESPACE}" port-forward svc/openshell 8080:8080 &
  printf '    port-forward PID %s -- kill it when you are done\n' "$!"
  sleep 3
fi

say "Registering the gateway with the local CLI"
openshell gateway remove "${GATEWAY_NAME}" 2>/dev/null || true
openshell gateway add "${GATEWAY_URL}" --local --name "${GATEWAY_NAME}"

# Providers v2 is what holds a per-user refresh token and mints short-lived
# access tokens. Without it, none of the onboarding in 05 works.
say "Enabling Providers v2"
openshell settings set --global --key providers_v2_enabled --value true

openshell status
say "You should now be doing a real OIDC login against Keycloak."

if [[ -z "${XDG_CONFIG_HOME:-}" ]]; then
  warn "This shell has no persona XDG scope, so the login just made is the shared one."
  cat <<'EOF'
     The scene runs several identities on one cluster and the CLI holds one
     login per config directory. Before onboarding a persona, give its
     terminal its own scope and re-run this script there:

       export XDG_CONFIG_HOME=$HOME/.local/state/abds-owl/oc-<persona>/config               XDG_STATE_HOME=$HOME/.local/state/abds-owl/oc-<persona>/state
       mkdir -p "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"

     See docs/RUN-THE-DEMO.md, "Per-persona terminals".
EOF
else
  say "Persona scope: ${XDG_CONFIG_HOME}"
fi

say "Next: scripts/04-deploy-owl.sh"
