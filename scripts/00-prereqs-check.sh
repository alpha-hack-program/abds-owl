#!/usr/bin/env bash
# Check everything OWL needs before anything is deployed.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

say "Tools"
need oc helm jq curl
for tool in openshell podman; do
  command -v "$tool" >/dev/null 2>&1 \
    && printf '    %-10s %s\n' "$tool" "ok" \
    || warn "${tool} is not on PATH"
done
printf '    %-10s %s\n' oc "$(oc version --client -o json 2>/dev/null | jq -r .clientVersion.gitVersion // 'present')"

say "Cluster"
oc whoami >/dev/null 2>&1 || die "not logged into a cluster; run 'oc login' first"
printf '    user      %s\n' "$(oc whoami)"
printf '    server    %s\n' "$(oc whoami --show-server)"
printf '    apps      %s\n' "$(apps_domain)"

say "Agent Sandbox controller"
oc get crd sandboxes.agents.x-k8s.io >/dev/null 2>&1 \
  && printf '    sandboxes.agents.x-k8s.io present\n' \
  || warn "the Agent Sandbox CRD was not found. OpenShell needs it; install it before step 02."

say ".env"
[[ -f "${OWL_ROOT}/.env" ]] || die "no .env; copy .env.example and fill it in"
require_env KEYCLOAK_HOST OPENSHELL_CHART_VERSION
printf '    namespace %s\n' "${OPENSHELL_NAMESPACE}"
printf '    realm     %s at %s\n' "${KEYCLOAK_REALM}" "${KEYCLOAK_HOST}"
printf '    openshell chart %s\n' "${OPENSHELL_CHART_VERSION}"
[[ "${OPENSHELL_CHART_VERSION}" == v* ]] \
  && warn "OPENSHELL_CHART_VERSION should have no 'v' prefix"

say "Repository data"
jq -e . "${OWL_ROOT}/seed/scene1-seed.json" >/dev/null || die "the seed is not valid JSON"
jq -e . "${OWL_ROOT}/keycloak/realm-export.json" >/dev/null || die "the realm export is not valid JSON"
printf '    seed and realm parse\n'

if command -v cargo >/dev/null 2>&1; then
  say "Rules"
  (cd "${OWL_ROOT}" && cargo test --workspace --quiet 2>&1 | tail -3)
fi

say "Ready. Next: scripts/01-deploy-keycloak.sh"
