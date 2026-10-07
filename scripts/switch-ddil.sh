#!/usr/bin/env bash
# The DDIL switch: cut SENTINEL off from fusion, and restore it.
#
#   scripts/switch-ddil.sh on    remove mcp-fusion from the sandbox policy
#   scripts/switch-ddil.sh off   put it back
#
# What to watch while it is on: no new alerts, track ages climbing on the
# console map, and the last alert flagged stale. Nothing crashes -- the
# runner keeps retrying, which is what a degraded link should look like.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need helm openshell

STATE="${1:-}"
case "${STATE}" in
  on)  SERVERS='{mcp-j2-intel,mcp-j3-ops,mcp-j4-logistics,mcp-maneuver}' ;;
  off) SERVERS='{mcp-fusion,mcp-j2-intel,mcp-j3-ops,mcp-j4-logistics,mcp-maneuver}' ;;
  *)   die "usage: $0 on|off" ;;
esac

POLICY="$(mktemp)"; trap 'rm -f "${POLICY}"' EXIT
helm template sentinel "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OPENSHELL_NAMESPACE}" \
  --set role=sentinel \
  --set "agent=${OWL_SENTINEL_AGENT:-claude-code}" \
  --set "llmHost=${OWL_LLM_HOST:-api.anthropic.com}" \
  --set "mcpServers=${SERVERS}" > "${POLICY}"

WORKSPACE="${OWL_SENTINEL_WORKSPACE:-sentinel}"
say "Setting the SENTINEL policy (ddil ${STATE})"
grep -E '^  allow_mcp' "${POLICY}" | sed 's/^/    /'
openshell policy set sentinel-tf1 --policy "${POLICY}" --workspace "${WORKSPACE}" --wait

if [[ "${STATE}" == "on" ]]; then
  warn "SENTINEL can no longer reach mcp-fusion. Expect no new alerts and growing track ages."
else
  say "Link restored. The next poll should pick the picture back up."
fi
