#!/usr/bin/env bash
# Onboard one human: their OWN workspace, a provider holding their refresh
# token, and a sandbox with the STAFF instructions.
#
#   scripts/05-onboard-human.sh amaya [<refresh-token>]
#
# OWL_AGENT=claude-code (default) or codex picks the harness. Both are
# supported; which one to keep is a judgement for a real cluster.
#
# WHY A WORKSPACE PER PERSON. Workspace membership is not scoped to "your
# own sandboxes": a 'user'-role member of a workspace can see and act on
# EVERY sandbox in it, which means exec into it and use its credentials.
# Putting Amaya and Bruno in one workspace would let Amaya run commands in Bruno's
# sandbox as Bruno -- and Bruno holds order-signer. The entire "staff drafts,
# commander decides" separation would be a formality. Upstream verified this
# live; see its scripts/03-onboard-user.sh.
#
# The refresh token must come from the PUBLIC CLI client (openshell-cli)
# with offline_access scope. Keycloak binds a refresh token to the client
# that obtained it, so the confidential gateway client will not do.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq curl openshell
require_env KEYCLOAK_HOST

USER_ID="${1:-}"
[[ -n "${USER_ID}" ]] || die "usage: $0 <username> [refresh-token]   (amaya, bruno)"
WORKSPACE="${USER_ID}"
REFRESH_TOKEN="${2:-}"

resolve_agent plain
say "Harness: ${AGENT} (model endpoint ${AGENT_LLM_HOST}:${AGENT_LLM_PORT})"

# Fetch one with the demo password if none was supplied. A real deployment
# uses the browser flow, or upstream's self-service onboarding-web app.
if [[ -z "${REFRESH_TOKEN}" ]]; then
  warn "No refresh token given; fetching one with the demo password (${USER_ID}/${USER_ID})."
  REFRESH_TOKEN="$(curl -sS ${KEYCLOAK_INSECURE:+-k} \
    -X POST "https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=openshell-cli \
    -d scope='openid offline_access' \
    -d "username=${USER_ID}" -d "password=${USER_ID}" | jq -r '.refresh_token // empty')"
  [[ -n "${REFRESH_TOKEN}" ]] || die "could not get a refresh token for ${USER_ID}"
fi

say "Creating workspace ${WORKSPACE} and adding ${USER_ID} to it"
KC_USER_ID="$(keycloak_user_id "${USER_ID}")"
[[ -n "${KC_USER_ID}" ]] || die "no Keycloak user ${USER_ID} in realm ${KEYCLOAK_REALM}"
openshell workspace create --name "${WORKSPACE}" 2>/dev/null || true
openshell workspace member add --workspace "${WORKSPACE}" \
  --subject "${KC_USER_ID}" --role user 2>/dev/null || true

say "Registering the provider profile"
PROFILE="$(owl_tmpfile yaml profile)"
render_profile "${OWL_ROOT}/providers/staff-user-refresh-profile.yaml" "${PROFILE}"
profile_apply "${PROFILE}" "${WORKSPACE}"

say "Creating the provider and storing ${USER_ID}'s refresh token"
openshell provider create \
  --name "owl-${USER_ID}" \
  --type owl-user-scoped \
  --credential OWL_ACCESS_TOKEN=pending \
  --workspace "${WORKSPACE}" || true

openshell provider refresh configure "owl-${USER_ID}" \
  --credential-key OWL_ACCESS_TOKEN \
  --strategy oauth2-refresh-token \
  --material client_id=openshell-cli \
  --material "refresh_token=${REFRESH_TOKEN}" \
  --secret-material-key refresh_token \
  --workspace "${WORKSPACE}"

openshell provider refresh rotate "owl-${USER_ID}" \
  --credential-key OWL_ACCESS_TOKEN \
  --workspace "${WORKSPACE}"

# The model credential, which is a different provider from the OWL token
# above and deliberately so.
say "Creating the ${AGENT} LLM provider"
create_agent_provider "${WORKSPACE}"

# Gateway-routed, not one entry per server. What this human may actually
# do on each of the six is decided by their realm roles via the gateway's
# own per-tool authz, not by anything rendered here.
MCP_CONFIG="$(owl_tmpfile json mcp)"
POLICY="$(owl_tmpfile yaml policy)"
trap 'rm -f "${PROFILE}" "${MCP_CONFIG}" "${POLICY}"' EXIT
render_mcp_config "${MCP_CONFIG}"

# The policy is passed at creation, not set afterwards. On OpenShell 0.1.2 a
# sandbox created with providers but no policy has no usable policy at all
# and sits rejected as ConfigurationInvalid -- and a sandbox that exists for
# even a moment with a default policy has had unrestricted egress.
helm template "owl-${USER_ID}" "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OPENSHELL_NAMESPACE}" \
  --set role=staff \
  --set "agent=${AGENT}" \
  --set "llmHost=${AGENT_LLM_HOST}" \
  --set "mcpGatewayHost=${MCP_GATEWAY_PUBLIC_HOST:-owl-mcp.$(apps_domain)}" \
  --set mcpGatewayPort=443 > "${POLICY}"

SANDBOX="${USER_ID}-tf1"
say "Creating sandbox ${SANDBOX} in workspace ${WORKSPACE}"
# Each harness reads its MCP config from a different place.
if [[ "${AGENT}" == "codex" ]]; then
  MCP_PATH=/sandbox/.codex/mcp-servers.json
else
  MCP_PATH=/sandbox/.claude/mcp-servers.json
fi

CREATE_ARGS=(
  --name "${SANDBOX}"
  --provider "owl-${USER_ID}"
  --provider owl-llm
  --policy "${POLICY}"
  --upload "${MCP_CONFIG}:${MCP_PATH}"
  # The standing orders are NOT uploaded: they are baked into the sandbox
  # image as /sandbox/AGENTS.md. `--upload` cannot overwrite a file that
  # already exists, and the base image ships both AGENTS.md and a
  # CLAUDE.md symlink to it, so this could never have worked. See
  # images/staff-sandbox/Containerfile.
  --workspace "${WORKSPACE}"
)
# The rebuilt image: the stock one fails to seed /sandbox under OpenShift's
# arbitrary UID. See images/staff-sandbox*/Containerfile.
[[ -z "${AGENT_IMAGE}" ]] || CREATE_ARGS+=(--from "${AGENT_IMAGE}")
openshell sandbox create "${CREATE_ARGS[@]}" --detach || true

# Harmless no-ops if already attached; the fallback for a sandbox that
# predates this script, where `sandbox create || true` silently did nothing
# and would have left the agent with no credentials at all.
# No `provider attach` here. Both providers are named in CREATE_ARGS
# above, so this was redundant -- and re-attaching rotates the
# attachment, which regenerates the credential placeholder and would
# invalidate the one substitute_token is about to write into the MCP
# config.

say "Substituting the access token into the MCP config"
substitute_token "${SANDBOX}" "${WORKSPACE}" "${MCP_PATH}"

say "Done."
if [[ -z "${XDG_CONFIG_HOME:-}" ]]; then
  warn "Run ${USER_ID}'s own terminal with its own XDG scope, or their login will share this shell's:"
  printf '      export XDG_CONFIG_HOME=$HOME/.local/state/abds-owl/oc-%s/config \\\n' "${USER_ID}"
  printf '             XDG_STATE_HOME=$HOME/.local/state/abds-owl/oc-%s/state\n' "${USER_ID}"
fi
printf '    open a shell:  openshell sandbox exec -n %s --workspace %s -- bash\n' "${SANDBOX}" "${WORKSPACE}"
printf '    run the agent: openshell sandbox exec -n %s --workspace %s -- %s\n' \
  "${SANDBOX}" "${WORKSPACE}" "${AGENT_RECIPE/claude-code/claude}"
