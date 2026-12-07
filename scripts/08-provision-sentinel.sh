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
    # federated-jwt`, no secret. This step is what turns it into the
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

# The tool surface is no longer rendered here. It is `agents/sentinel/
# mcp.json`, baked into the image, and the main process below fills in
# the namespace and the token.
#
# Five servers, not six: mcp-fires is absent because an alert-only
# identity has no business near the fires chain, and the realm would
# refuse it anyway. Two layers saying the same thing on purpose, and
# `the_sentinel_tool_surface_omits_fires` in crates/owl-core/tests/
# packaging.rs is what keeps them saying it.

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
  # NO --upload. Both the prompt and the MCP config are baked into the
  # image -- see images/sentinel-sandbox/Containerfile. That is what lets
  # the runner be the sandbox's main process below, because OpenShell
  # 0.1.2 refuses `--upload` together with an initial command:
  #   error: the argument '--upload <UPLOAD>' cannot be used with '[COMMAND]...'
  --workspace "${WORKSPACE}"
  # Non-secret, and the only per-deployment value in the MCP config.
  --env "OWL_NAMESPACE=${OPENSHELL_NAMESPACE}"
)
# The image carries owl-sentinel-runner as well as the agent harness.
[[ -z "${SENTINEL_IMAGE:-}" ]] || CREATE_ARGS+=(--from "${SENTINEL_IMAGE}")

# /sandbox is the one writable path in the sandbox's filesystem policy.
RUNNER_LOG=/sandbox/sentinel-runner.log
MCP_IN_SANDBOX=/sandbox/mcp.json
# "0" counts as OFF, because that is what the runner does:
# crates/owl-sentinel-runner/src/main.rs reads `v != "0"`, while this
# script used to test merely for a non-empty value. Setting
# OWL_SENTINEL_DRY_RUN=0 -- the obvious way to turn it off -- therefore
# ran the model for real while this line said it would not.
owl_dry_run() {
  [[ -n "${OWL_SENTINEL_DRY_RUN:-}" && "${OWL_SENTINEL_DRY_RUN}" != "0" ]]
}
if owl_dry_run; then
  warn "OWL_SENTINEL_DRY_RUN is set: the loop will log the model invocation instead of making it."
else
  warn "Set OWL_SENTINEL_DRY_RUN=1 to watch the loop match CCIRs without spending tokens."
fi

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
# `sandbox exec` has NO --detach flag on 0.1.2 -- its flags are --name,
# --workdir, --timeout, --tty/--no-tty, --no-login-shell and --env --
# but `sandbox create` DOES. That asymmetry is the whole reason the
# runner is started at creation rather than afterwards: see the comment
# on the create below. Backgrounding with nohup from a later exec was
# how this worked until 2026-10-11, and it let a re-run of this script
# leave the previous runner going.
#
# --env for the non-secret settings, which is what it is for. The token
# is NOT passed this way: it arrives from the attached provider, and the
# CLI's own help says not to put secrets here.
#
# OWL_SENTINEL_TOKEN is derived from OWL_ACCESS_TOKEN inside the sandbox,
# rather than injected. The provider can only deliver ONE env var -- a
# profile listing two records both, and `provider profile export` shows
# both, but the sandbox receives only the first -- and that one has to be
# OWL_ACCESS_TOKEN, because the main process renders the MCP config from
# it. The runner reads OWL_SENTINEL_TOKEN (prefilter.rs), and without
# it falls through to minting its own token and exits with
# "OWL_KEYCLOAK_TOKEN_URL must be set". One assignment at launch is
# cheaper than teaching either side about the other.
EXEC_ENV=(
  --env "OWL_FUSION_URL=http://mcp-fusion.${OPENSHELL_NAMESPACE}.svc.cluster.local:8000/mcp"
  --env "OWL_SENTINEL_UNIT=TF-1"
  --env "SENTINEL_AUTH=${MODE}"
  --env "RUST_LOG=info"
  # The runner defaults both of these to /app/agents/sentinel/, and both
  # are baked into the image now. The config is rendered from
  # mcp.json.template to /sandbox at startup, because /app is read_only
  # and the namespace and token are only known inside the sandbox.
  --env "OWL_SENTINEL_MCP_CONFIG=${MCP_IN_SANDBOX}"
  --env "OWL_SENTINEL_PROMPT=/app/agents/sentinel/PROMPT.md"
)
owl_dry_run \
  && EXEC_ENV+=(--env "OWL_SENTINEL_DRY_RUN=${OWL_SENTINEL_DRY_RUN}")

# The harness settings, so `claude -p` has somewhere to send the request
# when a CCIR match wakes it. resolve_agent above populated them.
agent_env
EXEC_ENV+=("${AGENT_ENV[@]}")

# THE RUNNER IS THE SANDBOX'S MAIN PROCESS.
#
# It used to be started afterwards with `sandbox exec ... nohup ... &`,
# which worked and had two faults this does not:
#
#   - Re-running this script started another one. Three were once found
#     polling in parallel, which in one log reads like a single runner
#     misbehaving rather than like three behaving correctly.
#   - Nothing brought it back. If the loop died the sandbox stayed up and
#     silent, and the scene looked like an enemy that never moved.
#
# `--detach` starts the canonical main process without attaching, so the
# sandbox comes up already running it. Note that `sandbox exec --detach`
# does NOT exist -- only `create --detach` -- which is why this belongs
# at creation rather than being a flag on the old exec.
#
# Rendering the MCP config is part of the same command, and has to be:
# $OWL_ACCESS_TOKEN is injected by the attached provider and only has a
# value INSIDE the sandbox. Doing it here also removes the post-create
# cold-connection race that substitute_token retried three times for.
say "Creating ${SANDBOX} with the pre-filter as its main process"
CREATE_ARGS+=("${EXEC_ENV[@]}")
openshell sandbox create "${CREATE_ARGS[@]}" --detach -- \
  sh -c "sed -e 's|<namespace>|'\"\$OWL_NAMESPACE\"'|g' \
             -e 's|__OWL_ACCESS_TOKEN__|'\"\$OWL_ACCESS_TOKEN\"'|g' \
             /app/agents/sentinel/mcp.json.template > ${MCP_IN_SANDBOX}; \
         OWL_SENTINEL_TOKEN=\"\$OWL_ACCESS_TOKEN\" \
         exec /usr/local/bin/owl-sentinel-runner >> ${RUNNER_LOG} 2>&1"

say "Runner log: ${RUNNER_LOG} (inside the sandbox)"

printf '    follow it: scripts/persona.sh sentinel -- openshell sandbox exec \\\n'
printf '                 -n %s --workspace %s -- tail -f %s\n' \
  "${SANDBOX}" "${WORKSPACE}" "${RUNNER_LOG}"

# A recreated sandbox is a new pod with a new uid and none of the label the
# ClusterSPIFFEID selects on, so under SPIFFE auth it is attested as the
# generic service account until 07 labels it again. Until then the runner's
# polls fail with 502 and Keycloak logs client_not_found for
# spiffe://.../sa/openshell-sandbox. docs/SPIFFE.md, "why must it be re-run".
if [[ "${SENTINEL_AUTH:-spiffe}" == "spiffe" ]]; then
  warn "SPIFFE auth: run scripts/07-register-spire-entries.sh NOW. This sandbox is new, so until it is re-labelled its token grant fails (502 / client_not_found)."
fi
