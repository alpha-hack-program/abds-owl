#!/usr/bin/env bash
# The after-action review: who called what, and what was refused.
#
#   scripts/audit.sh            the last 50 calls
#   scripts/audit.sh denied     refusals only -- the interesting half
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc

FILTER="${1:-}"
WHERE=""
[[ "${FILTER}" == "denied" ]] && WHERE="WHERE outcome = 'DENIED'"

oc -n "${OPENSHELL_NAMESPACE}" exec deployment/owl-postgres -- \
  psql -U "${OWL_POSTGRES_USER:-owl}" -d "${OWL_POSTGRES_DB:-owl}" -P pager=off -c \
  "SELECT to_char(to_timestamp(scenario_time_ms/1000.0) AT TIME ZONE 'UTC', 'HH24:MI:SS')||'Z' AS scenario,
          sub, azp, tool, outcome, coalesce(reason,'') AS reason
   FROM shared.audit ${WHERE}
   ORDER BY wall_time DESC LIMIT 50;"
