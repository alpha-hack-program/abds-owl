#!/usr/bin/env bash
# Provision the Keycloak client roles the MCP Gateway's authz AuthPolicy
# needs, for every OWL server registered against the `owl` tenant.
#
# The gateway's authz CEL checks
# `resource_access["<registrationNamespace>/<server>"].roles` for
# `tool:<toolname>` entries (RHCL 1.4's convention) -- a shape realm roles
# alone cannot produce. This script creates one Keycloak client per server
# (a role container, never actually used to log in) and one `tool:<name>`
# client role per tool that server exposes.
#
# Each tool:<name> role is composited onto the EXACT SAME realm role(s) the
# app's own RoleReq already requires for that tool (crates/owl-core/src/
# tools/*.rs) -- NOT onto the server's coarse mcp-<server>-user role.
#
# An earlier version of this script granted every one of a server's tool
# roles to mcp-<server>-user, on the theory that "anyone who can reach the
# server via Envoy should see the same thing through the gateway". That is
# wrong for any tool whose RoleReq is narrower than the server's full user
# population -- e.g. sign_order requires order-signer (commander only), but
# mcp-j3-ops-user is held by staff too. The gateway's own authz layer ended
# up considering staff authorized for sign_order; only the app's
# independent RoleReq re-check (on the same realm_access.roles claim, same
# token, regardless of transport) actually blocked it. That is
# defense-in-depth catching a provisioning mistake, not something to rely
# on: with tool-filtering (trustedHeadersKey) ever enabled, tools/list
# would show sign_order to staff as if they could call it, and Keycloak's
# own documented tool-revocation workflow (remove a client role from a
# user) would not work as intended for these tools.
#
# RoleReq::ServerOnly tools (no requirement beyond reaching the server at
# all) are composited onto mcp-<server>-user, which is the exact right
# scope for them.
#
# Idempotent: safe to re-run after adding a server or a tool, or after
# changing a tool's role mapping below -- each run resets a tool's
# composites to exactly what role_reqs_for() says, add and remove.
#
# The tool list and role mapping below mirror crates/owl-core/src/tools/
# *.rs's ToolSpec.roles exactly -- keep both in sync if either changes;
# this script has no way to discover either from the running gateway,
# since discovering tools requires the very client roles it creates, and
# RoleReq lives in Rust source, not in anything Keycloak or the gateway
# expose at runtime.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need curl jq

: "${MCP_GATEWAY_REG_NAMESPACE:=mcp-gateway-owl}"

# No associative arrays: the default /bin/bash on macOS is still 3.2 (no
# bash 4+ features), same constraint every other script in this repo
# already respects.
SERVERS="mcp-fusion mcp-j2-intel mcp-j3-ops mcp-j4-logistics mcp-maneuver mcp-fires"
tools_for() {
  case "$1" in
    mcp-fusion)       echo "get_blue_forces get_sensor_events get_tracks" ;;
    mcp-j2-intel)     echo "assess_threat get_assessment get_enemy_coas get_report_source list_assessments publish_assessment" ;;
    mcp-j3-ops)       echo "ack_alert check_position_compliance draft_coa draft_order get_alert get_graphics get_mission list_alerts list_coas raise_alert sign_order" ;;
    mcp-j4-logistics) echo "draft_resupply get_combat_power_summary get_supply_status" ;;
    mcp-maneuver)     echo "combat_power_ratio eta evaluate_coa threat_envelope time_distance" ;;
    mcp-fires)        echo "approve_fire_request deny_fire_request evaluate_target_area list_fire_requests request_fire_support" ;;
    *) die "no known tool list for server '$1' -- add it to tools_for()" ;;
  esac
}

# The realm role(s) crates/owl-core/src/tools/<server>.rs's RoleReq
# actually requires for this exact tool. The sentinel "SERVER_ONLY" means
# RoleReq::ServerOnly -- composite onto mcp-<server>-user instead of a
# specific role list.
role_reqs_for() {
  case "$1:$2" in
    mcp-fusion:get_sensor_events)             echo "SERVER_ONLY" ;;
    mcp-fusion:get_tracks)                    echo "SERVER_ONLY" ;;
    mcp-fusion:get_blue_forces)               echo "SERVER_ONLY" ;;
    mcp-j2-intel:assess_threat)               echo "j2-track-reader staff commander" ;;
    mcp-j2-intel:get_enemy_coas)              echo "staff commander" ;;
    mcp-j2-intel:get_report_source)           echo "j2-source-access" ;;
    mcp-j2-intel:publish_assessment)          echo "assessment-publisher" ;;
    mcp-j2-intel:get_assessment)              echo "staff commander" ;;
    mcp-j2-intel:list_assessments)            echo "staff commander" ;;
    mcp-j3-ops:get_mission)                   echo "staff commander" ;;
    mcp-j3-ops:get_graphics)                  echo "SERVER_ONLY" ;;
    mcp-j3-ops:raise_alert)                   echo "alert-writer" ;;
    mcp-j3-ops:get_alert)                     echo "staff commander" ;;
    mcp-j3-ops:list_alerts)                   echo "staff commander" ;;
    mcp-j3-ops:list_coas)                     echo "staff commander" ;;
    mcp-j3-ops:ack_alert)                     echo "staff commander" ;;
    mcp-j3-ops:check_position_compliance)     echo "staff commander" ;;
    mcp-j3-ops:draft_coa)                     echo "coa-drafter" ;;
    mcp-j3-ops:draft_order)                   echo "order-drafter" ;;
    mcp-j3-ops:sign_order)                    echo "order-signer" ;;
    mcp-j4-logistics:get_combat_power_summary) echo "j4-summary-reader staff commander" ;;
    mcp-j4-logistics:get_supply_status)       echo "staff commander" ;;
    mcp-j4-logistics:draft_resupply)          echo "staff commander" ;;
    mcp-maneuver:eta)                         echo "maneuver-calc staff commander" ;;
    mcp-maneuver:time_distance)               echo "SERVER_ONLY" ;;
    mcp-maneuver:combat_power_ratio)          echo "SERVER_ONLY" ;;
    mcp-maneuver:threat_envelope)             echo "staff commander" ;;
    mcp-maneuver:evaluate_coa)                echo "staff commander" ;;
    mcp-fires:evaluate_target_area)           echo "fires-evaluator fire-requester" ;;
    mcp-fires:request_fire_support)           echo "fire-requester" ;;
    mcp-fires:approve_fire_request)           echo "fires-approver-tier-1-2 fires-approver-tier-3" ;;
    mcp-fires:deny_fire_request)              echo "fires-approver-tier-1-2 fires-approver-tier-3" ;;
    mcp-fires:list_fire_requests)             echo "staff commander fires-approver-tier-1-2 fires-approver-tier-3" ;;
    *) die "no known role mapping for $1/$2 -- add it to role_reqs_for(), matching its RoleReq in crates/owl-core/src/tools/" ;;
  esac
}

TOKEN="$(keycloak_admin_token)"
API="https://${KEYCLOAK_HOST}/admin/realms/${KEYCLOAK_REALM}"
AUTH=(-H "Authorization: Bearer ${TOKEN}")
CURL=(curl -sS ${KEYCLOAK_INSECURE:+-k})

# A client role representation {id,name,containerId,...} by name, from a
# client's already-fetched role list (one jq call per client, not per role).
role_rep() {
  local roles_json="$1" name="$2"
  jq -c --arg n "${name}" '[.[] | select(.name == $n)][0]' <<<"${roles_json}"
}

for server in ${SERVERS}; do
  client_id="${MCP_GATEWAY_REG_NAMESPACE}/${server}"
  say "Client ${client_id}"

  code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' \
    -X POST "${API}/clients" "${AUTH[@]}" \
    -H 'Content-Type: application/json' \
    -d "{\"clientId\":\"${client_id}\",\"description\":\"Role container for the MCP Gateway's authz AuthPolicy -- never used to log in.\",\"bearerOnly\":true,\"publicClient\":false,\"protocol\":\"openid-connect\",\"standardFlowEnabled\":false,\"directAccessGrantsEnabled\":false,\"serviceAccountsEnabled\":false}")"
  case "${code}" in
    201) : ;;
    409) warn "  ${client_id} already exists; leaving it as it is" ;;
    *)   die "Keycloak returned ${code} creating client ${client_id}" ;;
  esac

  internal_id="$("${CURL[@]}" -G "${API}/clients" "${AUTH[@]}" \
    --data-urlencode "clientId=${client_id}" | jq -r '.[0].id // empty')"
  [[ -n "${internal_id}" ]] || die "client ${client_id} was not created and cannot be found"

  for tool in $(tools_for "${server}"); do
    role="tool:${tool}"
    code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' \
      -X POST "${API}/clients/${internal_id}/roles" "${AUTH[@]}" \
      -H 'Content-Type: application/json' \
      -d "{\"name\":\"${role}\"}")"
    case "${code}" in
      201) : ;;
      409) : ;; # already exists
      *)   die "Keycloak returned ${code} creating role ${role} on ${client_id}" ;;
    esac
  done
  printf '    %s tool roles ensured\n' "$(set -- $(tools_for "${server}"); echo "$#")"

  # Reset: remove this server's whole client-role set from mcp-<server>-user
  # first, so a previous (wrong, blanket) run's composites don't linger
  # alongside the correct, per-tool ones added below.
  realm_role="${server}-user"
  server_roles_json="$("${CURL[@]}" "${API}/clients/${internal_id}/roles" "${AUTH[@]}")"
  "${CURL[@]}" -o /dev/null -X DELETE "${API}/roles/${realm_role}/composites" "${AUTH[@]}" \
    -H 'Content-Type: application/json' --data-binary "${server_roles_json}"

  for tool in $(tools_for "${server}"); do
    role="tool:${tool}"
    rep="$(role_rep "${server_roles_json}" "${role}")"
    [[ -n "${rep}" && "${rep}" != "null" ]] || die "role ${role} missing from ${client_id} after creation"

    reqs="$(role_reqs_for "${server}" "${tool}")"
    if [[ "${reqs}" == "SERVER_ONLY" ]]; then
      target_roles="${realm_role}"
    else
      target_roles="${reqs}"
    fi

    for target in ${target_roles}; do
      "${CURL[@]}" -o /dev/null -X POST "${API}/roles/${target}/composites" "${AUTH[@]}" \
        -H 'Content-Type: application/json' --data "[${rep}]" \
        || die "could not composite ${role} onto realm role ${target}"
    done
    printf '    %-10s -> %s\n' "${role}" "${target_roles}"
  done
done

say "Done. Each tool:<name> role now composites onto exactly the realm"
say "role(s) crates/owl-core/src/tools/*.rs's RoleReq requires for that"
say "tool -- anyone holding one of those roles gets the matching"
say "resource_access[\"${MCP_GATEWAY_REG_NAMESPACE}/<server>\"].roles on their"
say "NEXT token. Existing sessions must re-authenticate to pick it up."
