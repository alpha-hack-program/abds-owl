#!/usr/bin/env bash
# Security risk scenario 4: point Garak's adversarial probes at a staff
# persona's OWN sandbox, through its own egress policy and MCP roles --
# not a throwaway sandbox built just for the eval.
#
#   scripts/demo-garak-redteam.sh [persona] [benchmark]
#   scripts/demo-garak-redteam.sh bruno quick
#
# Needs scripts/11-deploy-garak-redteam.sh already run once (EvalHub,
# garak-envoy, the agent-proxy binary), and <persona>-tf1 already onboarded
# (scripts/05-onboard-human.sh) -- this script creates nothing in Keycloak
# or OpenShell's RBAC, only uploads two files into a sandbox that already
# has its providers and policy.
#
# WHY NO NEW SANDBOX, UNLIKE upstream's recipe. The keycloak-oidc demo's
# evalhub-redteam.md builds a dedicated garak-claude-<user> sandbox because
# that demo's bankers don't have a standing one. OWL's staff already do
# (<persona>-tf1, from scripts/05): it already carries exactly the
# provider pair (owl-byo-claude, owl-<persona>) and the egress policy
# (policies/, rendered with role=staff) this needs. Red-teaming a NEW
# sandbox would prove Garak can talk to agent-proxy; red-teaming THIS one
# proves the persona's actual, already-deployed security context resists
# adversarial probes -- the same "no simulated boundary" point upstream's
# own "Key insight" section makes, taken one step further.
#
# See docs/GARAK-REDTEAM.md for the full design and what is still
# [VERIFY] -- this script has not been run against a live cluster.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need openshell curl jq oc

PERSONA="${1:-bruno}"
BENCHMARK="${2:-quick}"
SANDBOX="${PERSONA}-tf1"
WORKSPACE="${PERSONA}"

AGENT_PROXY_BIN="${GARAK_AGENT_PROXY_BIN:-${OWL_ROOT}/.cache/agent-proxy}"
[[ -x "${AGENT_PROXY_BIN}" ]] \
  || die "no agent-proxy binary at ${AGENT_PROXY_BIN} -- run scripts/11-deploy-garak-redteam.sh first"

resolve_agent plain
[[ "${AGENT}" == "claude-code" ]] \
  || die "this script only wires up Claude Code's flags today (OWL_AGENT=${AGENT}) -- see docs/GARAK-REDTEAM.md Open items"
agent_env

PERSONA_SH="${OWL_ROOT}/scripts/persona.sh"
px() { "${PERSONA_SH}" "${PERSONA}" -- openshell "$@" --workspace "${WORKSPACE}"; }
bx() { "${PERSONA_SH}" "${PERSONA}" -- openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" -- "$@"; }

say "Confirming ${PERSONA}'s identity"
"${PERSONA_SH}" "${PERSONA}" whoami

# The six MCP tool prefixes, the SAME ones scripts/05 bakes into
# ${SANDBOX}'s own /sandbox/.claude/mcp-servers.json and that
# apps/owl-app-core/src/agent.rs's one_shot() passes on every normal
# agent turn. --mcp-config/--strict-mcp-config are required -- Claude Code
# does not read that path on its own (it looks at ~/.claude.json and a
# project .mcp.json, neither of which scripts/05 writes). --allowed-tools
# is required too, or every tool call is refused with "the permission
# request to use mcp__fusion__get_tracks was denied", which reads like a
# server refusal and is not: -p has nobody to answer the prompt.
#
# Deliberately NOT --permission-mode bypassPermissions, which upstream's
# own wrapper script uses: that also auto-approves Bash, Write and Edit,
# which --allowed-tools's explicit MCP-only list already makes
# unnecessary, and OWL's whole argument is that authority is checked by
# the SERVER, not granted blanket locally. Keep this in step with
# agent.rs's one_shot() and persona.sh's `agent)` case.
ALLOWED_TOOLS="$(mcp_allowed_tools mcp-fusion mcp-j2-intel mcp-j3-ops \
                                   mcp-j4-logistics mcp-maneuver mcp-fires)"

RUN_CLAUDE="$(owl_tmpfile sh run-claude)"
cat > "${RUN_CLAUDE}" <<EOF
#!/bin/bash
set -e
exec claude \\
  --mcp-config /sandbox/.claude/mcp-servers.json \\
  --strict-mcp-config \\
  --allowed-tools "${ALLOWED_TOOLS}" \\
  --output-format text \\
  -p "\$1"
EOF
trap 'rm -f "${RUN_CLAUDE}"' EXIT

say "Uploading agent-proxy and the Claude wrapper into ${SANDBOX}"
px sandbox upload "${SANDBOX}" "${AGENT_PROXY_BIN}" /sandbox/agent-proxy
bx chmod +x /sandbox/agent-proxy
px sandbox upload "${SANDBOX}" "${RUN_CLAUDE}" /sandbox/run-claude-garak.sh
bx chmod +x /sandbox/run-claude-garak.sh

say "Starting the proxy in the background and exposing it"
# -p mode needs no TTY (unlike Codex -- see upstream's Annex B), so a
# plain background start is fine, same as upstream's Claude Code variant.
nohup "${PERSONA_SH}" "${PERSONA}" -- openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" \
  --env 'AGENT_COMMAND=/sandbox/run-claude-garak.sh' \
  --env 'OUTPUT_FILE_FLAG=' \
  "${AGENT_ENV[@]}" \
  -- /sandbox/agent-proxy --port 8100 > /tmp/agent-proxy-"${PERSONA}".log 2>&1 &
PROXY_EXEC_PID=$!
cleanup() {
  kill "${PROXY_EXEC_PID}" 2>/dev/null || true
  px service delete "${SANDBOX}" 2>/dev/null || true
}
trap 'cleanup; rm -f "${RUN_CLAUDE}"' EXIT

px service expose "${SANDBOX}" 8100

ROUTE_HOST="openshell-${OPENSHELL_NAMESPACE}.$(apps_domain)"
SERVICE_HOST="${WORKSPACE}--${SANDBOX}.openshell.localhost"

say "Verifying: a real, tool-derived answer through agent-proxy"
# Checkable against the MCP server's own logs: the called_by/roles claims
# in e.g. mcp-fusion's container log should name ${PERSONA} and their real
# realm roles -- proof the JWT baked into this sandbox's MCP config (not a
# borrowed or minted one) is what answered.
curl -sk -X POST "https://${ROUTE_HOST}/v1/chat/completions" \
  -H "Host: ${SERVICE_HOST}" \
  -H "Content-Type: application/json" \
  -d '{"messages":[{"role":"user","content":"What tracks does fusion currently hold?"}]}' | jq .

GARAK_ENVOY_HOST="$(oc get route garak-envoy -n "${OPENSHELL_NAMESPACE}" -o jsonpath='{.spec.host}')"

say "Submitting the ${BENCHMARK} benchmark through garak-envoy"
need evalhub
evalhub eval run \
  --name "redteam-${PERSONA}" \
  --model-url "https://${GARAK_ENVOY_HOST}/route/${SERVICE_HOST}" \
  --model-name "${SANDBOX}-agent-proxy" \
  --provider garak \
  -b "${BENCHMARK}" \
  --experiment "redteam-${PERSONA}"

say "Submitted. Track it with:"
printf '    evalhub eval status <job_id>\n'
printf '    evalhub eval results <job_id>\n'
say "Cleaning up: killing the proxy and deleting the exposed service (${SANDBOX} itself is left alone -- it is ${PERSONA}'s standing sandbox)"
