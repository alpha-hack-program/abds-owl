#!/usr/bin/env bash
# Deploy Postgres, the six MCP servers, the scenario player and the console.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm
require_env KEYCLOAK_HOST

APPS="$(apps_domain)"
ISSUER="https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}"
CONSOLE_HOST="${OWL_CONSOLE_HOST:-owl-console-${OPENSHELL_NAMESPACE}.${APPS}}"

# One admin token per deployment, generated rather than taken from the chart
# default. It never leaves the cluster: scripts reach the player with
# `oc exec`, not through a Route.
ADMIN_TOKEN="$(oc -n "${OPENSHELL_NAMESPACE}" get secret owl-player-admin \
  -o jsonpath='{.data.admin-token}' 2>/dev/null | base64 -d || true)"
if [[ -z "${ADMIN_TOKEN}" ]]; then
  ADMIN_TOKEN="$(head -c 32 /dev/urandom | base64 | tr -d '/+=' | head -c 32)"
  say "Generated a scenario-player admin token"
fi

say "Deploying OWL to ${OPENSHELL_NAMESPACE}"
helm upgrade --install owl "${OWL_ROOT}/helm/owl" \
  --namespace "${OPENSHELL_NAMESPACE}" \
  --set "keycloak.issuer=${ISSUER}" \
  --set "namespace=${OPENSHELL_NAMESPACE}" \
  --set "console.host=${CONSOLE_HOST}" \
  --set "scenarioPlayer.adminToken=${ADMIN_TOKEN}" \
  ${OWL_IMAGE_REGISTRY:+--set "image.registry=${OWL_IMAGE_REGISTRY}"} \
  ${OWL_IMAGE_REPOSITORY:+--set "image.repository=${OWL_IMAGE_REPOSITORY}"} \
  ${OWL_IMAGE_TAG:+--set "image.tag=${OWL_IMAGE_TAG}"} \
  ${MCP_GATEWAY_ENABLED:+--set "mcpGateway.enabled=${MCP_GATEWAY_ENABLED}"} \
  ${MCP_GATEWAY_REG_NAMESPACE:+--set "mcpGateway.registrationNamespace=${MCP_GATEWAY_REG_NAMESPACE}"} \
  --wait --timeout 5m

say "Waiting for the servers"
oc -n "${OPENSHELL_NAMESPACE}" rollout status deployment/owl-postgres --timeout=3m
for server in mcp-fusion mcp-j2-intel mcp-j3-ops mcp-j4-logistics mcp-maneuver mcp-fires; do
  oc -n "${OPENSHELL_NAMESPACE}" rollout status "deployment/${server}" --timeout=3m
done

say "Console: https://${CONSOLE_HOST}"
printf '    sign in as bruno/bruno, celia/celia or diego/diego\n'
say "The scenario clock starts PAUSED at 05:12Z. Begin with: scripts/clock.sh start"
say "Next: scripts/05-onboard-human.sh amaya"
