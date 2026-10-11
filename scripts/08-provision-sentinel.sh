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
# agent in Amaya's workspace would let it run as Amaya.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq curl helm openshell
require_env KEYCLOAK_HOST

MODE="${SENTINEL_AUTH:-spiffe}"
WORKSPACE="${OWL_SENTINEL_WORKSPACE:-sentinel}"
SANDBOX="sentinel-tf1"

PROFILE="$(owl_tmpfile yaml profile)"; POLICY="$(owl_tmpfile yaml policy)"
MCP_CONFIG="$(owl_tmpfile json mcp)"
trap 'rm -f "${PROFILE}" "${POLICY}" "${MCP_CONFIG}"' EXIT

case "${MODE}" in
  spiffe)
    say "SPIFFE token grant (PREVIEW -- docs/SPIFFE.md)"
    render_profile "${OWL_ROOT}/providers/sentinel-spiffe-profile.yaml" "${PROFILE}"
    PROFILE_TYPE=owl-sentinel-spiffe
    ;;
  client-secret)
    require_env OWL_SENTINEL_CLIENT_SECRET
    warn "Client-secret fallback: SENTINEL now holds a static secret."
    say "Importing the fallback client into Keycloak"
    TOKEN="$(keycloak_admin_token)"
    # ifResourceExists OVERWRITE, not the default SKIP.
    #
    # scripts/02 has already imported owl-sentinel-tf1 from the main realm
    # export, where it is the SPIFFE client -- `clientAuthenticatorType:
    # client-jwt-spiffe`, no secret. This step is what turns it into the
    # client-secret variant, so finding it already there is the normal
    # case, not an error. The default SKIP reported `partial import: 409`
    # and changed nothing, leaving SENTINEL pointed at a preview
    # authentication method the GA path is supposed to avoid.
    PI_STATUS="$(jq --arg s "${OWL_SENTINEL_CLIENT_SECRET}" --arg r "${KEYCLOAK_REALM}" \
      '.clients[0].secret = $s | .realm = $r | .ifResourceExists = "OVERWRITE"' \
      "${OWL_ROOT}/keycloak/realm-sentinel-client-secret.json" \
      | realm_sanitize \
      | curl -sS ${KEYCLOAK_INSECURE:+-k} -o /dev/null -w '%{http_code}' \
          -X POST "https://${KEYCLOAK_HOST}/admin/realms/${KEYCLOAK_REALM}/partialImport" \
          -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
          --data-binary @-)"
    printf '    partial import: %s\n' "${PI_STATUS}"
    [[ "${PI_STATUS}" == "200" ]] \
      || die "Keycloak returned ${PI_STATUS} importing the fallback client.
  Without it owl-sentinel-tf1 keeps the SPIFFE authenticator and the
  client-secret grant below cannot work."
    render_profile "${OWL_ROOT}/providers/sentinel-client-secret-profile.yaml" "${PROFILE}"
    sed -i.bak "s|<OWL_SENTINEL_CLIENT_SECRET>|${OWL_SENTINEL_CLIENT_SECRET}|g" "${PROFILE}" \
      && rm -f "${PROFILE}.bak"
    PROFILE_TYPE=owl-sentinel-client-secret
    ;;
  *) die "SENTINEL_AUTH must be spiffe or client-secret, not ${MODE}" ;;
esac

say "Workspace ${WORKSPACE}"
openshell workspace create --name "${WORKSPACE}" 2>/dev/null || true

say "Importing the provider profile"
profile_apply "${PROFILE}" "${WORKSPACE}" \
  || warn "For the SPIFFE path this is the expected first failure: check the token_grant field names against your OpenShell version and record what you find in UNVERIFIED.md."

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
# SENTINEL needs a model credential as well as an OWL one. Its whole
# shape is "wake a model when the pre-filter matches", and without this
# the sandbox has only owl-sentinel attached, so `claude -p` has nothing
# to authenticate with. OWL_SENTINEL_DRY_RUN hides that completely --
# the dry run logs the invocation it would have made and never tries --
# which is why this went unnoticed until the first non-dry run.
#
# Two providers, same reasoning as the humans in 05: one says which
# model the sandbox may talk to, the other whose authority it carries
# into OWL.
# resolve_agent first: create_agent_provider reads AGENT_PROFILE,
# AGENT_PROFILE_ID and AGENT_API_KEY from it, and without it the script
# dies with "AGENT_PROFILE: unbound variable" after the sandbox message
# has already printed.
resolve_agent plain
create_agent_provider "${WORKSPACE}"

CREATE_ARGS=(
  --name "${SANDBOX}"
  --provider owl-sentinel
  --provider owl-llm
  --policy "${POLICY}"
  # Into /sandbox, which is writable. /app is read_only in the policy, so
  # uploading there failed with "ssh tar extract exited with status 2" --
  # non-fatally, so the sandbox came up with no MCP config and the first
  # symptom was a 500 from the server several steps later. PROMPT.md is
  # not uploaded at all now: it is baked into the image, where a
  # read-only path is the right home for standing orders.
  --upload "${MCP_CONFIG}:/sandbox/mcp.json"
  --workspace "${WORKSPACE}"
)
# The image carries owl-sentinel-runner as well as the agent harness.
[[ -z "${SENTINEL_IMAGE:-}" ]] || CREATE_ARGS+=(--from "${SENTINEL_IMAGE}")
openshell sandbox create "${CREATE_ARGS[@]}" --detach || true
# No `provider attach` here: owl-sentinel and owl-llm are both named in
# CREATE_ARGS, and re-attaching would rotate the placeholder that
# substitute_token is about to write.

say "Substituting the access token into the MCP config"
substitute_token "${SANDBOX}" "${WORKSPACE}" /sandbox/mcp.json

RUNNER_LOG=/sandbox/sentinel-runner.log
# /sandbox is the one writable path in the sandbox's filesystem policy.
RUNNER_PIDFILE=/sandbox/sentinel-runner.pid
say "Starting the pre-filter loop"
[[ -n "${OWL_SENTINEL_DRY_RUN:-}" ]] \
  && warn "OWL_SENTINEL_DRY_RUN is set: the loop will log the model invocation instead of making it." \
  || warn "Set OWL_SENTINEL_DRY_RUN=1 to watch the loop match CCIRs without spending tokens."

# Output goes to a file in the sandbox, because there is nowhere else for
# it to go: OpenShell 0.1.2 has NO `sandbox logs` subcommand -- create,
# get, list, delete, stop, start, exec, connect, upload, download,
# ssh-config, provider, template, and that is all. A detached exec's
# stdout is simply lost. UNVERIFIED.md asked whether the runner's output
# reached `sandbox logs`; the answer is that the command does not exist.
#
# Watch it with:
#   scripts/persona.sh sentinel -- openshell sandbox exec -n sentinel-tf1 \
#     --workspace sentinel -- tail -f /sandbox/sentinel-runner.log
# `sandbox exec` has NO --detach flag on 0.1.2. Its flags are --name,
# --workdir, --timeout, --tty/--no-tty, --no-login-shell and --env, and
# nothing else -- so `--detach` was being read as part of the command and
# the sandbox's shell answered "/bin/bash: --: invalid option" and dumped
# its usage. The runner was never started, by this script, ever.
#
# Backgrounding therefore has to happen inside the sandbox: nohup, into
# the log, with the shell released immediately. UNVERIFIED.md asked
# whether --detach keeps the runner alive for a demo; the flag does not
# exist, so the question is now whether nohup does.
#
# --env for the non-secret settings, which is what it is for. The token
# is NOT passed this way: it arrives from the attached provider, and the
# CLI's own help says not to put secrets here.
#
# OWL_SENTINEL_TOKEN is derived from OWL_ACCESS_TOKEN inside the sandbox,
# rather than injected. The provider can only deliver ONE env var -- a
# profile listing two records both, and `provider profile export` shows
# both, but the sandbox receives only the first -- and that one has to be
# OWL_ACCESS_TOKEN, because substitute_token reads it to fill the MCP
# config. The runner reads OWL_SENTINEL_TOKEN (prefilter.rs), and without
# it falls through to minting its own token and exits with
# "OWL_KEYCLOAK_TOKEN_URL must be set". One assignment at launch is
# cheaper than teaching either side about the other.
EXEC_ENV=(
  --env "OWL_FUSION_URL=http://mcp-fusion.${OPENSHELL_NAMESPACE}.svc.cluster.local:8000/mcp"
  --env "OWL_SENTINEL_UNIT=TF-1"
  --env "SENTINEL_AUTH=${MODE}"
  --env "RUST_LOG=info"
  # The runner defaults both of these to /app/agents/sentinel/. The
  # prompt is there, baked into the image; the MCP config cannot be,
  # because it carries a per-deployment token.
  --env "OWL_SENTINEL_MCP_CONFIG=/sandbox/mcp.json"
  --env "OWL_SENTINEL_PROMPT=/app/agents/sentinel/PROMPT.md"
)
[[ -n "${OWL_SENTINEL_DRY_RUN:-}" ]] \
  && EXEC_ENV+=(--env "OWL_SENTINEL_DRY_RUN=${OWL_SENTINEL_DRY_RUN}")

# The harness settings, so `claude -p` has somewhere to send the request
# when a CCIR match wakes it. resolve_agent above populated them.
agent_env
EXEC_ENV+=("${AGENT_ENV[@]}")

# Stop any runner already in there before starting one.
#
# This script is re-run routinely -- to change the harness, to turn the
# dry run off -- and the exec below is the only thing that starts the
# loop. Without this, each re-run left the previous one going: two
# pre-filters polling 15s apart at different offsets, doubling the model
# calls and interleaving two series into one log, which reads like the
# runner having gone haywire rather than like there being two of it.
#
# By pidfile rather than pkill: the sandbox image carries no ps or pkill.
openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" \
  --no-login-shell -- \
  sh -c "[ -f ${RUNNER_PIDFILE} ] && kill \"\$(cat ${RUNNER_PIDFILE})\" 2>/dev/null; \
         rm -f ${RUNNER_PIDFILE}; exit 0" >/dev/null 2>&1 || true

openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" \
  --no-login-shell "${EXEC_ENV[@]}" -- \
  sh -c "OWL_SENTINEL_TOKEN=\"\$OWL_ACCESS_TOKEN\" \
         nohup /usr/local/bin/owl-sentinel-runner >> ${RUNNER_LOG} 2>&1 & \
         echo \$! > ${RUNNER_PIDFILE}; echo \"runner pid \$!\""

say "Runner log: ${RUNNER_LOG} (inside the sandbox)"

printf '    follow it: scripts/persona.sh sentinel -- openshell sandbox exec \\\n'
printf '                 -n %s --workspace %s -- tail -f %s\n' \
  "${SANDBOX}" "${WORKSPACE}" "${RUNNER_LOG}"
