#!/usr/bin/env bash
# The after-action review: who called what, and what was refused.
#
#   scripts/audit.sh            the last 50 calls
#   scripts/audit.sh denied     refusals only -- the interesting half
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need curl jq

# Read through the player's role-gated endpoint rather than Postgres, so
# the review is done the same way as everything else: from a sandbox, with
# a named identity, no `oc`. The endpoint requires the openshell-admin
# realm role -- reading who was denied what is a different authority from
# moving the clock, so it is not the operator's shared token that opens it.
: "${OWL_PLAYER_URL:=http://owl-scenario-player.${OPENSHELL_NAMESPACE}.svc.cluster.local:8090}"
TOKEN="${OWL_AUDIT_TOKEN:-$(keycloak_token_for "${OWL_AUDIT_USER:-openshell-admin}")}"

QUERY="limit=${OWL_AUDIT_LIMIT:-50}"
[[ "${1:-}" == "denied" ]] && QUERY="${QUERY}&outcome=DENIED"
[[ -n "${OWL_AUDIT_SUB:-}" ]] && QUERY="${QUERY}&sub=${OWL_AUDIT_SUB}"

curl -sS -H "Authorization: Bearer ${TOKEN}" "${OWL_PLAYER_URL}/audit?${QUERY}" \
  | jq -r '
      if .error then "error: \(.error)"
      else
        "scenario  sub               azp              tool                                outcome  reason",
        "--------  ----------------  ---------------  ----------------------------------  -------  ------",
        (.rows[] |
          "\(.scenario_time)  \(.sub | .[0:16] | . + (" " * (16 - length)))  " +
          "\((.azp // "-") | .[0:15] | . + (" " * (15 - length)))  " +
          "\(.tool | .[0:34] | . + (" " * (34 - length)))  " +
          "\(.outcome | .[0:7] | . + (" " * (7 - length)))  \(.reason // "")")
      end'

