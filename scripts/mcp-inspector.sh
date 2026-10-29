#!/usr/bin/env bash
# Opens MCP Inspector against OWL's own MCP Gateway tenant, optionally
# authenticating as one of the scene identities.
#
#   scripts/mcp-inspector.sh                 no auth (401 if the owl tenant enforces OIDC)
#   scripts/mcp-inspector.sh amaya           authenticate as amaya
#   scripts/mcp-inspector.sh --cli amaya     CLI mode instead of the web UI
#
# The password is assumed to equal the username, same as every other
# credential in this repo.
#
# Ported from alpha-hack-program/openshell-demos demo/keycloak-oidc's
# mcp-inspector.sh, pointed at OWL's own tenant on the shared MCP Gateway
# (owl-mcp.<apps-domain>, NOT that demo's mcp.<apps-domain> -- they are
# different tenants on the same Gateway). Override MCP_GATEWAY_PUBLIC_HOST
# if this tenant's public hostname differs.
#
# Uses --protocol-era legacy to bypass MCP spec OAuth discovery (DCR): the
# MCP Gateway doesn't serve /.well-known/oauth-authorization-server, so the
# modern/auto protocol era fails with a DCR error. This script fetches a
# Keycloak token directly instead and passes it via --header.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

MCP_GATEWAY_URL="https://${MCP_GATEWAY_PUBLIC_HOST:-owl-mcp.$(apps_domain)}/mcp"

MODE="--web"
USERNAME=""

for arg in "$@"; do
  case "$arg" in
    --cli) MODE="--cli" ;;
    --web) MODE="--web" ;;
    *)     USERNAME="$arg" ;;
  esac
done

HEADER_ARGS=()
if [[ -n "$USERNAME" ]]; then
  echo "Fetching token for '${USERNAME}' from Keycloak (realm ${KEYCLOAK_REALM})..." >&2
  TOKEN="$(keycloak_token_for "$USERNAME")"
  echo "THE TOKEN: ${TOKEN}"
  HEADER_ARGS=(--header "Authorization: Bearer ${TOKEN}")
  echo "Authenticated as: ${USERNAME}" >&2
fi

echo "Opening MCP Inspector (${MODE}) -> ${MCP_GATEWAY_URL}" >&2

npx @modelcontextprotocol/inspector "$MODE" \
  --transport http \
  --server-url "$MCP_GATEWAY_URL" \
  --protocol-era legacy \
  "${HEADER_ARGS[@]}"
