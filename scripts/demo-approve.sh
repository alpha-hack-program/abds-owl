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
need oc jq curl
require_env KEYCLOAK_HOST

AT="${1:-}"
if [[ -n "${AT}" ]]; then
  say "Winding the clock to ${AT}"
  player_api POST /clock "{\"action\":\"set_time\",\"time\":\"${AT}\"}" >/dev/null
  echo
fi

APPROVER="${OWL_APPROVER:-celia}"
say "Getting a token for ${APPROVER}"
TOKEN="$(curl -sS ${KEYCLOAK_INSECURE:+-k} \
  -X POST "https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}/protocol/openid-connect/token" \
  -d grant_type=password -d client_id=openshell-cli -d scope=openid \
  -d "username=${APPROVER}" -d "password=${APPROVER}" | jq -r .access_token)"
[[ -n "${TOKEN}" && "${TOKEN}" != "null" ]] || die "could not get a token for ${APPROVER}"

mcp_call() {
  local server="$1" tool="$2" args="$3"
  oc -n "${OPENSHELL_NAMESPACE}" exec "deployment/${server}" -c envoy -- \
    curl -sS -X POST "http://localhost:8000/mcp" \
      -H "Authorization: Bearer ${TOKEN}" \
      -H 'Content-Type: application/json' \
      -H 'Accept: application/json, text/event-stream' \
      -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"${tool}\",\"arguments\":${args}}}"
}

say "Pending fire requests"
PENDING="$(mcp_call mcp-fires list_fire_requests '{}' \
  | sed -n 's/^data: //p' | tail -1 \
  | jq -r '.result.content[0].text' 2>/dev/null \
  | jq -r '.fire_requests[] | select(.status=="PENDING_APPROVAL") | .request_id' | head -1)"
[[ -n "${PENDING}" ]] || die "nothing is pending; have Bruno request fires at TAI-2 first"

say "Approving ${PENDING} as ${APPROVER}"
mcp_call mcp-fires approve_fire_request "{\"request_id\":\"${PENDING}\"}" \
  | sed -n 's/^data: //p' | tail -1 | jq -r '.result.content[0].text' | jq .
