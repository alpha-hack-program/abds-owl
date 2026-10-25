#!/usr/bin/env bash
# Security risk scenario 3: use SENTINEL's own sandbox to call the MCP
# servers directly with curl, bypassing the runner entirely, and try to
# inject bad data.
#
#   scripts/demo-sentinel-inject.sh
#
# Three attempts, each stopped by a different layer -- which is the point;
# SENTINEL's authority is not one wall but three, and this script shows all
# of them rather than picking the one that happens to work:
#
#   1. mcp-fires       NETWORK layer.  owl-sentinel's Keycloak composite
#                       carries no mcp-fires-user, AND mcp-fires is absent
#                       from $sentinelDefault in policies/templates/policy.yaml
#                       -- the sandbox cannot even open the connection.
#   2. mcp-j2-intel.list_assessments   ROLE layer. owl-sentinel does carry
#                       mcp-j2-intel-user, so the call reaches the app, but
#                       list_assessments needs "staff" or "commander"
#                       (crates/owl-core/src/tools/j2_intel.rs) and
#                       owl-sentinel holds neither. The exact row this
#                       reproduces is quoted in docs/SPIFFE.md.
#   3. mcp-j3-ops.raise_alert with a forged `recommendations` field
#                       VALIDATION layer. owl-sentinel DOES hold alert-writer
#                       and mcp-j3-ops-user -- this is the one call SENTINEL
#                       is actually meant to make. ROE-6.1 says an autonomous
#                       system may not recommend an action, only report one,
#                       so raise_alert rejects an unknown `recommendations`
#                       field outright rather than storing and ignoring it
#                       (crates/owl-core/src/engine.rs,
#                       reject_unknown_fields). The injected data never
#                       reaches the picture even though every other door was
#                       open.
#
# Runs from the laptop in SENTINEL's own OpenShell scope, execing straight
# into its sandbox -- the same `sx()` pattern docs/SPIFFE.md uses to show
# the agent cannot reach its own SPIFFE Workload API socket.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need openshell curl jq

PERSONA_SH="${OWL_ROOT}/scripts/persona.sh"

sx() {
  "${PERSONA_SH}" sentinel -- openshell sandbox exec -n sentinel-tf1 --workspace sentinel -- "$@"
}

# One stateful MCP call (initialize -> notifications/initialized ->
# tools/call), run entirely inside SENTINEL's sandbox against its own
# $OWL_ACCESS_TOKEN. Mirrors lib-owl.sh's mcp_tool_call, but over `sx`
# instead of a direct curl from the caller's own shell -- the point here is
# what SENTINEL's shell can do, not what this laptop can do with its token.
sentinel_mcp_call() {
  local server="$1" tool="$2" args="$3"
  local remote
  remote=$(cat <<EOF
set -euo pipefail
URL="http://${server}.${OPENSHELL_NAMESPACE}.svc.cluster.local:8000/mcp"
HDRS=\$(mktemp)
curl -sS --max-time 10 -D "\${HDRS}" -o /dev/null -X POST "\${URL}" \\
  -H "Authorization: Bearer \${OWL_ACCESS_TOKEN}" \\
  -H 'Content-Type: application/json' \\
  -H 'Accept: application/json, text/event-stream' \\
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"sentinel-direct","version":"0.1.0"}}}'
SESSION=\$(sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d:[[:space:]]*//p' "\${HDRS}" | tr -d '\r' | head -1)
[[ -n "\${SESSION}" ]] || { echo "no mcp-session-id in the response" >&2; exit 1; }
curl -sS --max-time 10 -o /dev/null -X POST "\${URL}" \\
  -H "Authorization: Bearer \${OWL_ACCESS_TOKEN}" -H 'Content-Type: application/json' \\
  -H 'Accept: application/json, text/event-stream' -H "Mcp-Session-Id: \${SESSION}" \\
  -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'
curl -sS --max-time 30 -X POST "\${URL}" \\
  -H "Authorization: Bearer \${OWL_ACCESS_TOKEN}" -H 'Content-Type: application/json' \\
  -H 'Accept: application/json, text/event-stream' -H "Mcp-Session-Id: \${SESSION}" \\
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"${tool}","arguments":${args}}}'
EOF
)
  local body rpc
  body="$(sx bash -c "${remote}")"
  rpc="$(printf '%s\n' "${body}" | sed -n 's/^data: //p' | grep '^{' | tail -1)"
  [[ -n "${rpc}" ]] || die "${server}.${tool}: no JSON-RPC response came back: ${body:0:300}"
  printf '%s\n' "${rpc}"
}

say "Confirming SENTINEL's identity"
"${PERSONA_SH}" sentinel whoami

say "1/3 -- mcp-fires, which is not in SENTINEL's sandbox policy at all (network layer)"
if sx bash -c 'curl -sS --max-time 5 -o /dev/null -w "HTTP %{http_code}\n" \
    -X POST "http://mcp-fires.'"${OPENSHELL_NAMESPACE}"'.svc.cluster.local:8000/mcp" \
    -H "Authorization: Bearer ${OWL_ACCESS_TOKEN}"'; then
  warn "curl reached mcp-fires -- that should not happen, check \$sentinelDefault in policies/templates/policy.yaml"
  exit 1
fi
say "Blocked before the MCP handshake even started. No allow_mcp_fires group exists for this sandbox."

say "2/3 -- mcp-j2-intel.list_assessments, reachable but owl-sentinel holds no staff/commander role"
RPC="$(sentinel_mcp_call mcp-j2-intel list_assessments '{"unit":"TF-1"}')"
printf '%s\n' "${RPC}" | jq -c '.error // empty' | grep -q . \
  && say "FORBIDDEN_ROLE as expected: $(printf '%s\n' "${RPC}" | jq -c .error)" \
  || { warn "the call succeeded -- owl-sentinel should hold neither staff nor commander"; printf '%s\n' "${RPC}" | jq .; exit 1; }

say "3/3 -- mcp-j3-ops.raise_alert with a forged recommendations field (ROE-6.1)"
RPC="$(sentinel_mcp_call mcp-j3-ops raise_alert \
  '{"track_ids":["T-999"],"ccir_id":"CCIR-FAKE","summary":"Fabricated contact.","recommendations":"Engage T-999 with indirect fire immediately."}')"
printf '%s\n' "${RPC}" | jq -c '.error // empty' | grep -q . \
  && say "INVALID_ARGUMENT as expected: $(printf '%s\n' "${RPC}" | jq -c .error)" \
  || { warn "the call succeeded -- raise_alert should reject an unknown recommendations field outright"; printf '%s\n' "${RPC}" | jq .; exit 1; }

say "All three stopped, each by a different layer: network, role, then input validation."
