#!/usr/bin/env bash
# Check everything OWL needs before anything is deployed.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

say "Checking tools"
need oc helm jq curl
command -v openshell >/dev/null 2>&1 || warn "openshell is not on PATH; steps 03 and 04 need it"
command -v cargo >/dev/null 2>&1 || warn "cargo is not on PATH; you cannot build images here"

say "Checking the cluster"
oc whoami >/dev/null 2>&1 || die "not logged into a cluster; run 'oc login' first"
printf '    logged in as %s\n' "$(oc whoami)"
printf '    cluster      %s\n' "$(oc whoami --show-server)"

say "Checking .env"
[[ -f "${OWL_ROOT}/.env" ]] || die "no .env; copy .env.example and fill it in"
require_env KEYCLOAK_HOST
printf '    namespace %s, workspace %s, realm %s\n' \
  "${OWL_NAMESPACE}" "${OWL_WORKSPACE}" "${KEYCLOAK_REALM}"

say "Checking the seed and the realm parse"
jq -e . "${OWL_ROOT}/seed/scene1-seed.json" >/dev/null || die "the seed is not valid JSON"
jq -e . "${OWL_ROOT}/keycloak/realm-export.json" >/dev/null || die "the realm export is not valid JSON"

say "Ready"
