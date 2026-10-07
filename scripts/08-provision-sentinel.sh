#!/usr/bin/env bash
# SENTINEL: its own workspace, its credential, its sandbox, and the loop.
#
#   SENTINEL_AUTH=spiffe         (default) JWT-SVID client assertion. PREVIEW.
#   SENTINEL_AUTH=client-secret  Keycloak service account with a secret.
#
# Both produce tokens with the same roles and the same unit/nation/
# compartments claims; only the proof of identity differs.
#
# SENTINEL gets its own workspace for the same reason the humans do: a
# workspace member can exec into every sandbox in it. Putting the watch
# agent in Dana's workspace would let it run as Dana.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq curl helm openshell
require_env KEYCLOAK_HOST

MODE="${SENTINEL_AUTH:-spiffe}"
WORKSPACE="${OWL_SENTINEL_WORKSPACE:-sentinel}"
SANDBOX="sentinel-tf1"

PROFILE="$(mktemp)"; POLICY="$(mktemp)"
MCP_CONFIG="$(mktemp --suffix=.json 2>/dev/null || mktemp)"
trap 'rm -f "${PROFILE}" "${POLICY}" "${MCP_CONFIG}"' EXIT

case "${MODE}" in
  spiffe)
    say "SPIFFE token grant (PREVIEW -- docs/SPIFFE.md)"
    sed -e "s|<keycloak-host>|${KEYCLOAK_HOST}|g" \
        -e "s|<namespace>|${OPENSHELL_NAMESPACE}|g" \
        "${OWL_ROOT}/providers/sentinel-spiffe-profile.yaml" > "${PROFILE}"
    PROFILE_TYPE=owl-sentinel-spiffe
    ;;
  client-secret)
    require_env OWL_SENTINEL_CLIENT_SECRET
    warn "Client-secret fallback: SENTINEL now holds a static secret."
    say "Importing the fallback client into Keycloak"
    TOKEN="$(keycloak_admin_token)"
    jq --arg s "${OWL_SENTINEL_CLIENT_SECRET}" '.clients[0].secret = $s' \
      "${OWL_ROOT}/keycloak/realm-sentinel-client-secret.json" \
      | curl -sS ${KEYCLOAK_INSECURE:+-k} -o /dev/null -w '    partial import: %{http_code}\n' \
          -X POST "https://${KEYCLOAK_HOST}/admin/realms/${KEYCLOAK_REALM}/partialImport" \
          -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
          --data-binary @-
    sed -e "s|<keycloak-host>|${KEYCLOAK_HOST}|g" \
        -e "s|<namespace>|${OPENSHELL_NAMESPACE}|g" \
        -e "s|<OWL_SENTINEL_CLIENT_SECRET>|${OWL_SENTINEL_CLIENT_SECRET}|g" \
        "${OWL_ROOT}/providers/sentinel-client-secret-profile.yaml" > "${PROFILE}"
    PROFILE_TYPE=owl-sentinel-client-secret
    ;;
  *) die "SENTINEL_AUTH must be spiffe or client-secret, not ${MODE}" ;;
esac

say "Workspace ${WORKSPACE}"
openshell workspace create --name "${WORKSPACE}" 2>/dev/null || true

say "Importing the provider profile"
openshell provider profile import -f "${PROFILE}" --workspace "${WORKSPACE}" \
  || warn "import failed. For the SPIFFE path this is the expected first failure: check the token_grant field names against your OpenShell version and record what you find in UNVERIFIED.md."

say "Creating the provider"
openshell provider create \
  --name owl-sentinel \
  --type "${PROFILE_TYPE}" \
  --credential OWL_ACCESS_TOKEN=pending \
  --workspace "${WORKSPACE}" || true

if [[ "${MODE}" == "client-secret" ]]; then
  openshell provider refresh configure owl-sentinel \
    --credential-key OWL_ACCESS_TOKEN \
    --strategy oauth2-client-credentials \
    --material client_id=owl-sentinel-tf1 \
    --material "client_secret=${OWL_SENTINEL_CLIENT_SECRET}" \
    --secret-material-key client_secret \
    --workspace "${WORKSPACE}"
  openshell provider refresh rotate owl-sentinel \
    --credential-key OWL_ACCESS_TOKEN --workspace "${WORKSPACE}"
fi

# Five servers, not six. mcp-fires is absent because an alert-only identity
# has no business near the fires chain -- and the realm would refuse it
# anyway. Two layers saying the same thing on purpose.
SERVERS=(mcp-fusion mcp-j2-intel mcp-j3-ops mcp-j4-logistics mcp-maneuver)
render_mcp_config "${MCP_CONFIG}" "${SERVERS[@]}"

helm template sentinel "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OPENSHELL_NAMESPACE}" \
  --set role=sentinel \
  --set "agent=${OWL_SENTINEL_AGENT:-claude-code}" \
  --set "llmHost=${OWL_LLM_HOST}" > "${POLICY}"

say "Sandbox policy"
grep -E '^  allow_|^    - /run/' "${POLICY}" | sed 's/^/    /'

say "Creating sandbox ${SANDBOX}"
CREATE_ARGS=(
  --name "${SANDBOX}"
  --provider owl-sentinel
  --policy "${POLICY}"
  --upload "${MCP_CONFIG}:/app/agents/sentinel/mcp.json"
  --upload "${OWL_ROOT}/agents/sentinel/PROMPT.md:/app/agents/sentinel/PROMPT.md"
  --workspace "${WORKSPACE}"
)
# The image carries owl-sentinel-runner as well as the agent harness.
[[ -z "${SENTINEL_IMAGE:-}" ]] || CREATE_ARGS+=(--from "${SENTINEL_IMAGE}")
openshell sandbox create "${CREATE_ARGS[@]}" --detach || true
openshell sandbox provider attach "${SANDBOX}" owl-sentinel --workspace "${WORKSPACE}" || true

say "Substituting the access token into the MCP config"
substitute_token "${SANDBOX}" "${WORKSPACE}" /app/agents/sentinel/mcp.json

say "Starting the pre-filter loop"
[[ -n "${OWL_SENTINEL_DRY_RUN:-}" ]] \
  && warn "OWL_SENTINEL_DRY_RUN is set: the loop will log the model invocation instead of making it." \
  || warn "Set OWL_SENTINEL_DRY_RUN=1 to watch the loop match CCIRs without spending tokens."

openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" --detach -- \
  env OWL_FUSION_URL="http://mcp-fusion.${OPENSHELL_NAMESPACE}.svc.cluster.local:8000/mcp" \
      OWL_SENTINEL_UNIT=TF-1 \
      SENTINEL_AUTH="${MODE}" \
      ${OWL_SENTINEL_DRY_RUN:+OWL_SENTINEL_DRY_RUN="${OWL_SENTINEL_DRY_RUN}"} \
      RUST_LOG=info \
      /usr/local/bin/owl-sentinel-runner

printf '    follow it: openshell sandbox logs %s --workspace %s -f\n' "${SANDBOX}" "${WORKSPACE}"
