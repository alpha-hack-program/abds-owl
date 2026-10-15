#!/usr/bin/env bash
# Check everything OWL needs before anything is deployed.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

say "Tools"
need oc helm jq curl
MISSING=0
for tool in openshell podman; do
  if command -v "$tool" >/dev/null 2>&1; then
    printf '    %-10s %s\n' "$tool" "ok"
  else
    warn "${tool} is not on PATH"
    MISSING=1
  fi
done
if [[ "${MISSING}" -eq 1 ]]; then
  warn "openshell is needed from step 03 onward; podman to build images. Steps 00-02 work without them."
fi
printf '    %-10s %s\n' oc \
  "$(oc version --client -o json 2>/dev/null | jq -r '.clientVersion.gitVersion // "present"')"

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

# This cluster is expected to also host alpha-hack-program/openshell-demos'
# keycloak-oidc demo. Everything below is a place the two could land on top
# of each other, checked here rather than discovered halfway through a
# deployment.
say "Collision check"
COLLIDE=0

if [[ "${KEYCLOAK_REALM}" == "openshell" ]]; then
  warn "KEYCLOAK_REALM=openshell is the keycloak-oidc demo's realm. Both define the clients openshell-cli and openshell-gateway, so importing OWL's realm would overwrite it. Use KEYCLOAK_REALM=owl."
  COLLIDE=1
fi
if [[ "${OPENSHELL_NAMESPACE}" == "keycloak-oidc-demo" ]]; then
  warn "OPENSHELL_NAMESPACE=keycloak-oidc-demo is the other demo's namespace."
  COLLIDE=1
fi

# An existing realm of the same name, which the import would 409 on.
if [[ -n "${KEYCLOAK_ADMIN_USER:-}${KEYCLOAK_ADMIN_TOKEN:-}" ]]; then
  if TOKEN="$(keycloak_admin_token 2>/dev/null)" && [[ -n "${TOKEN}" ]]; then
    EXISTING="$(curl -sS ${KEYCLOAK_INSECURE:+-k} -H "Authorization: Bearer ${TOKEN}" \
      "https://${KEYCLOAK_HOST}/admin/realms" 2>/dev/null \
      | jq -r '.[].realm' 2>/dev/null | tr '\n' ' ')"
    printf '    realms on %s: %s\n' "${KEYCLOAK_HOST}" "${EXISTING:-<none>}"
    if [[ " ${EXISTING} " == *" ${KEYCLOAK_REALM} "* ]]; then
      warn "realm ${KEYCLOAK_REALM} already exists; step 02's import will 409. Delete it first to pick up changes."
    fi
  fi
fi

# A SPIRE agent is a DaemonSet with a hostPath socket: two installs on one
# cluster contend for the same node-level resource.
SPIRE_NS="$(oc get daemonset -A -o jsonpath='{range .items[?(@.metadata.name=="spire-agent")]}{.metadata.namespace}{"\n"}{end}' 2>/dev/null | tr '\n' ' ')"
if [[ -n "${SPIRE_NS// /}" ]]; then
  printf '    SPIRE agent already in: %s\n' "${SPIRE_NS}"
  # Report what IS set before offering advice about it. The old line said
  # only "SENTINEL_AUTH=client-secret ... is the recommended first run",
  # which reads as a statement of the current value rather than a
  # suggestion -- and was printed even when spiffe was configured.
  printf '    SENTINEL_AUTH=%s\n' "${SENTINEL_AUTH:-spiffe (default)}"
  if [[ "${SENTINEL_AUTH:-spiffe}" == "spiffe" ]]; then
    warn "spiffe needs SPIRE and Keycloak client assertions; consider SENTINEL_AUTH=client-secret for a first run, which uses only GA features."
  fi
fi

# The OWL namespace existing is fine on a re-run; another OpenShell in it is not.
if oc get statefulset openshell -n "${OPENSHELL_NAMESPACE}" >/dev/null 2>&1; then
  printf '    an OpenShell gateway is already installed in %s (re-run is fine)\n' "${OPENSHELL_NAMESPACE}"
fi

[[ "${COLLIDE}" -eq 0 ]] && printf '    no collisions with the keycloak-oidc demo\n'

say "Repository data"
jq -e . "${OWL_ROOT}/seed/scene1-seed.json" >/dev/null || die "the seed is not valid JSON"
jq -e . "${OWL_ROOT}/keycloak/realm-export.json" >/dev/null || die "the realm export is not valid JSON"
printf '    seed and realm parse\n'

if command -v cargo >/dev/null 2>&1; then
  say "Rules"
  # Sum across targets: the last "test result" line belongs to whichever
  # target finished last, which is usually an empty one.
  TEST_OUT="$(cd "${OWL_ROOT}" && cargo test --workspace 2>&1)"
  PASSED="$(printf '%s' "${TEST_OUT}" | awk '/^test result: ok/ {s+=$4} END {print s+0}')"
  FAILED="$(printf '%s' "${TEST_OUT}" | grep -c '^test result: FAILED' || true)"
  if [[ "${FAILED}" -eq 0 ]]; then
    printf '    %s tests pass\n' "${PASSED}"
  else
    printf '%s\n' "${TEST_OUT}" | grep -E "^---- |^test result: FAILED" | head -20
    die "${FAILED} test target(s) failed"
  fi
fi

say "Ready. Next: scripts/01-deploy-keycloak.sh"
