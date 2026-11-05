#!/usr/bin/env bash
# Re-provision a human's sandbox with the session auditor attached, and
# deploy the collector and dashboard that receive its signal.
#
#   scripts/09-provision-audited-staff.sh amaya
#
# OWL_AGENT=claude-code (default) or codex. One auditor binary serves
# both: they send the same hook fields and it picks its transcript parser
# from the path shape. Only the managed hook config differs, and that is
# baked into each image.
#
# This replaces the sandbox that scripts/05-onboard-human.sh created: the
# auditor is baked into the image and registered through a managed settings
# file, neither of which can be added to a sandbox that already exists.
# The workspace, the provider and the stored refresh token all survive.
#
# What it gives you: a live compliance score per sandbox, pushed by a hook
# the sandbox's own occupant cannot disable, and an alert in OpenShift's
# console when an agent exceeds its authority. The tool-level audit trail
# in Postgres (scripts/audit.sh) already records every denial; this is the
# other half -- what the agent was *trying* to do, judged as a session.
#
# Needs: the Red Hat build of OpenTelemetry Operator, and
# enableUserWorkload: true on the cluster monitoring config.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm jq openshell
require_env KEYCLOAK_HOST

USER_ID="${1:-amaya}"
WORKSPACE="${USER_ID}"
SANDBOX="${USER_ID}-tf1"
STYLE="${AUDITOR_PROVIDER_STYLE:-anthropic}"

resolve_agent audited
say "Harness: ${AGENT}"

if [[ "${AGENT}" == "codex" ]]; then
  IMAGE_VAR=STAFF_AUDIT_IMAGE_CODEX; IMAGE_DIR=staff-audit-codex
else
  IMAGE_VAR=STAFF_AUDIT_IMAGE;       IMAGE_DIR=staff-audit
fi

if [[ -z "${AGENT_IMAGE}" ]]; then
  die "${IMAGE_VAR} must be set. Build it first:
    podman build --build-arg OWL_OTLP_ENDPOINT=http://owl-audit-collector.${OPENSHELL_NAMESPACE}.svc.cluster.local:4318 \\
      -t quay.io/<you>/owl-${IMAGE_DIR}:0.4.0 -f images/${IMAGE_DIR}/Containerfile .
  The OTLP endpoint is compiled in, so it must name this namespace."
fi

warn "Assuming ${IMAGE_VAR} was built with OWL_OTLP_ENDPOINT pointing at
  namespace '${OPENSHELL_NAMESPACE}'. If it was built for a different
  namespace, this fails silently -- the hook still exits 0, and the only
  symptom is a compliance score that never arrives. Rebuild and retag if
  the namespace has changed since that image was built."

case "${STYLE}" in
  anthropic)
    PROFILE_FILE=session-auditor-anthropic-profile.yaml
    PROFILE_ID=owl-session-auditor-anthropic
    # Keyed by the ENV VAR the profile declares, not by the credential's
    # name. `--credential api_key=` is refused with "provider credentials
    # are not declared by profile ...: api_key", which reads like the
    # profile is missing a credential it plainly has.
    KEY_ENV="AUDITOR_ANTHROPIC_API_KEY"
    API_KEY="${AUDITOR_API_KEY:-${ANTHROPIC_API_KEY:-}}"
    MODEL_ENV="AUDITOR_ANTHROPIC_MODEL"
    MODEL="${AUDITOR_MODEL:-${ANTHROPIC_MODEL:-}}"
    BASE_URL="${AUDITOR_LLM_BASE_URL:-${ANTHROPIC_BASE_URL:-https://api.anthropic.com}}"
    ;;
  openai)
    PROFILE_FILE=session-auditor-openai-profile.yaml
    PROFILE_ID=owl-session-auditor-openai
    KEY_ENV="AUDITOR_OPENAI_API_KEY"
    API_KEY="${AUDITOR_API_KEY:-${OPENAI_API_KEY:-}}"
    MODEL_ENV="AUDITOR_OPENAI_MODEL"
    MODEL="${AUDITOR_MODEL:-${OPENAI_MODEL:-}}"
    BASE_URL="${AUDITOR_LLM_BASE_URL:-${OPENAI_BASE_URL:-https://api.openai.com}}"
    ;;
  *) die "AUDITOR_PROVIDER_STYLE must be anthropic or openai, not ${STYLE}" ;;
esac
[[ -n "${API_KEY}" ]] || die "no classification API key; set AUDITOR_API_KEY in .env"
[[ -n "${MODEL}" ]]   || die "no classification model; set AUDITOR_MODEL in .env"

# Pick the host and port out of the base URL. Upstream hardcoded a vendor
# host here once and every classification call was silently network-policy
# denied the moment the endpoint moved -- heartbeats kept arriving, because
# those never call it, so the only symptom was a score that never appeared.
split_host_port "${BASE_URL}"
LLM_HOST="${SPLIT_HOST}"; LLM_PORT="${SPLIT_PORT}"

# --- the receiving end ---------------------------------------------------
TEMPO_ARGS=()
if [[ "${AUDIT_TRACES_ENABLED:-false}" == "true" ]]; then
  say "Deploying owl-audit-tempo (per-MCP-call traces, not just the score)"
  oc get crd tempomonolithics.tempo.grafana.com >/dev/null 2>&1 \
    || die "the Red Hat Tempo Operator is not installed; the TempoMonolithic CRD is missing. Install it, or set AUDIT_TRACES_ENABLED=false."
  # Install this BEFORE the collector's traces pipeline: the exporter needs
  # the chart's Service (tempo-audit) to already exist and be resolvable.
  helm upgrade --install owl-audit-tempo "${OWL_ROOT}/helm/audit-tempo" \
    --namespace "${OPENSHELL_NAMESPACE}" --wait --timeout 3m
  TEMPO_ARGS=(--set tempo.enabled=true)
fi

say "Deploying the audit collector"
oc get crd opentelemetrycollectors.opentelemetry.io >/dev/null 2>&1 \
  || die "the OpenTelemetry Operator is not installed; the collector CRD is missing"
helm upgrade --install owl-audit "${OWL_ROOT}/helm/audit-collector" \
  --namespace "${OPENSHELL_NAMESPACE}" "${TEMPO_ARGS[@]}" --wait --timeout 3m

if [[ "${AUDIT_DASHBOARD_ENABLED:-true}" == "true" ]]; then
  say "Deploying the audit dashboard"
  helm upgrade --install owl-audit-dashboard "${OWL_ROOT}/helm/audit-dashboard" \
    --namespace "${OPENSHELL_NAMESPACE}" \
    ${AUDIT_DASHBOARD_ROUTE_HOST:+--set "route.host=${AUDIT_DASHBOARD_ROUTE_HOST}"} \
    --wait --timeout 3m
  printf '    https://%s\n' \
    "$(oc -n "${OPENSHELL_NAMESPACE}" get route owl-audit-dashboard -o jsonpath='{.spec.host}' 2>/dev/null)"
fi

# --- the auditor's own credential ---------------------------------------
PROFILE="$(owl_tmpfile yaml profile)"; POLICY="$(owl_tmpfile yaml policy)"
MCP_CONFIG="$(owl_tmpfile json mcp)"
trap 'rm -f "${PROFILE}" "${POLICY}" "${MCP_CONFIG}"' EXIT

say "Registering the ${STYLE} auditor provider profile in workspace ${WORKSPACE}"
render_profile "${OWL_ROOT}/providers/${PROFILE_FILE}" "${PROFILE}" \
  "${LLM_HOST}" "${LLM_PORT}"
profile_apply "${PROFILE}" "${WORKSPACE}"

# The credential, and only the credential.
#
# `--config` registers values on the provider -- `provider list` shows
# them -- but 0.1.2 does NOT inject them into the sandbox environment;
# confirmed by dumping env in a sandbox whose provider had three config
# keys and finding none of them. Only credentials arrive.
#
# The auditor's own settings ride in as --env on the exec that starts
# the AGENT, because the hook is a child of that agent process and
# inherits its environment. That is upstream's shape too
# (openshell-demos scripts/16). agent_env in lib-owl.sh builds them, and
# scripts/persona.sh passes them.
openshell provider create \
  --name owl-session-auditor \
  --type "${PROFILE_ID}" \
  --credential "${KEY_ENV}=${API_KEY}" \
  --workspace "${WORKSPACE}" || true

# --- replace the sandbox -------------------------------------------------
warn "Deleting and recreating ${SANDBOX}: the auditor is baked into the image."
openshell sandbox delete "${SANDBOX}" --workspace "${WORKSPACE}" 2>/dev/null || true

render_mcp_config "${MCP_CONFIG}"
# auditor.enabled grants the auditor binary its own egress: the
# classification endpoint and the collector, scoped to it and curl rather
# than to the agent.
helm template "owl-${USER_ID}" "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OPENSHELL_NAMESPACE}" \
  --set role=staff \
  --set "agent=${AGENT}" \
  --set "llmHost=${AGENT_LLM_HOST}" \
  --set auditor.enabled=true \
  --set "auditor.llmHost=${LLM_HOST}" \
  --set "auditor.llmPort=${LLM_PORT}" \
  --set "mcpGatewayHost=${MCP_GATEWAY_PUBLIC_HOST:-owl-mcp.$(apps_domain)}" \
  --set mcpGatewayPort=443 > "${POLICY}"

if [[ "${AGENT}" == "codex" ]]; then
  MCP_PATH=/sandbox/.codex/mcp-servers.json
else
  MCP_PATH=/sandbox/.claude/mcp-servers.json
fi

say "Re-creating the agent's LLM provider"
create_agent_provider "${WORKSPACE}"

# Everything the sandbox needs is attached AT CREATION: all three
# providers, the policy, and the MCP config. A sandbox created without a
# policy sits rejected as ConfigurationInvalid on 0.1.2, and --upload
# does not re-apply to an existing sandbox -- so there is no second
# chance for any of it.
#
# The standing orders are NOT uploaded: they are baked into the image as
# /sandbox/AGENTS.md, because --upload cannot overwrite a file that
# already exists and the base image ships both AGENTS.md and a CLAUDE.md
# symlink to it. See images/staff-sandbox/Containerfile.
#
# No `provider attach` afterwards. It is redundant when the provider is
# already named here, and re-attaching rotates the attachment -- which
# regenerates the credential placeholder and would invalidate the one
# substitute_token is about to write into the MCP config.
say "Creating the audited sandbox"
openshell sandbox create \
  --name "${SANDBOX}" \
  --provider "owl-${USER_ID}" \
  --provider owl-llm \
  --provider owl-session-auditor \
  --policy "${POLICY}" \
  --from "${AGENT_IMAGE}" \
  --upload "${MCP_CONFIG}:${MCP_PATH}" \
  --workspace "${WORKSPACE}" --detach || true

say "Substituting the access token into the MCP config"
substitute_token "${SANDBOX}" "${WORKSPACE}" "${MCP_PATH}"

OTEL_HINT=""
if [[ "${AUDIT_TRACES_ENABLED:-false}" == "true" && "${AGENT}" != "codex" ]]; then
  OTEL_HINT="  --env CLAUDE_CODE_ENABLE_TELEMETRY=1 \\
  --env CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1 \\
  --env OTEL_TRACES_EXPORTER=otlp \\
  --env OTEL_EXPORTER_OTLP_TRACES_ENDPOINT=http://owl-audit-collector.${OPENSHELL_NAMESPACE}.svc.cluster.local:4318/v1/traces \\
  --env OTEL_EXPORTER_OTLP_PROTOCOL=http/json \\
  --env OTEL_RESOURCE_ATTRIBUTES=workspace=${WORKSPACE},sandbox=${SANDBOX} \\
  --env CLAUDE_CODE_PROPAGATE_TRACEPARENT=1 \\
"
fi

cat <<EOF

======================================================================
Start the agent with the auditor's configuration in its environment.
On this OpenShell version a provider's \`config\` values do NOT
auto-inject, so the model and base URL have to be passed explicitly --
only the API key arrives from the provider. Getting this wrong is
silent: heartbeats still appear, the verdict never does.

Simpler: \`scripts/persona.sh ${USER_ID} agent\` builds the same --env
flags via agent_env() in scripts/lib-owl.sh, including the auditor's
settings and, when AUDIT_TRACES_ENABLED=true, the OTel tracing vars below.
======================================================================

openshell sandbox exec -n ${SANDBOX} --workspace ${WORKSPACE} \\
  --env AUDITOR_API_STYLE=${STYLE} \\
  --env ${MODEL_ENV}=${MODEL} \\
  --env AUDITOR_LLM_BASE_URL=${BASE_URL} \\
${OTEL_HINT}  -- ${AGENT_RECIPE/claude-code/claude}

Then watch:
  the graph       the dashboard Route above
  the alert       OpenShift console -> Observe -> Alerting
  the hook's log  openshell sandbox exec -n ${SANDBOX} --workspace ${WORKSPACE} -- cat /tmp/owl-session-auditor.log
  the tool trail  scripts/audit.sh denied
EOF
