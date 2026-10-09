#!/usr/bin/env bash
# The slow_approval switch.
#
#   scripts/demo-approve.sh            approve the pending request now
#   scripts/demo-approve.sh 06:10Z     jump the clock there first
#
# At 05:33Z the enemy is 40.7 minutes from TAI-2, so a tier-1 request needs
# 15-25 minutes and is comfortably feasible. 05:48Z is the planning limit
# (the last moment to ask, assuming worst-case approval latency). 06:08Z is
# the physical one: enemy arrival minus the five minutes to execute.
#
# Approve at 06:10Z and mcp-fires re-checks feasibility at approval time,
# finds the enemy 0.93 km out with 3.7 minutes to run, and returns
# EXPIRED_INFEASIBLE. Nobody had to notice; the server did.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need jq curl
require_env KEYCLOAK_HOST

AT="${1:-}"
if [[ -n "${AT}" ]]; then
  say "Winding the clock to ${AT}"
  player_api POST /clock "{\"action\":\"set_time\",\"time\":\"${AT}\"}" >/dev/null
  echo
fi

APPROVER="${OWL_APPROVER:-celia}"
say "Getting a token for ${APPROVER}"
TOKEN="$(keycloak_token_for "${APPROVER}")"

# Straight at the server's own Service, through its Envoy sidecar, from
# inside the sandbox. No `oc exec`: the sandbox can reach the Service, and
# going through Envoy is the point -- this call is checked exactly as the
# console's would be.
# The handshake lives in lib-owl.sh: these servers are stateful, and the
# one-shot tools/call this script used to send was always answered
# "Unexpected message, expect initialize request".

say "Pending fire requests"
PENDING="$(mcp_tool_call mcp-fires "${TOKEN}" list_fire_requests '{}' \
  | jq -r '.fire_requests[]? | select(.status=="PENDING_APPROVAL") | .request_id' | head -1)"
[[ -n "${PENDING}" ]] || die "nothing is pending; have Bruno request fires at TAI-2 first"

say "Approving ${PENDING} as ${APPROVER}"
mcp_tool_call mcp-fires "${TOKEN}" approve_fire_request \
  "{\"request_id\":\"${PENDING}\"}" | jq .
