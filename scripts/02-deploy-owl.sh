#!/usr/bin/env bash
# Deploy Postgres, the six MCP servers, the scenario player and the console.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm
require_env KEYCLOAK_HOST

ISSUER="https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}"
APPS_DOMAIN="${OWL_APPS_DOMAIN:-$(oc get ingresses.config/cluster -o jsonpath='{.spec.domain}')}"
CONSOLE_HOST="${OWL_CONSOLE_HOST:-owl-console-${OWL_NAMESPACE}.${APPS_DOMAIN}}"

# One admin token per deployment, generated rather than taken from the
# chart default. It never leaves the cluster: scripts reach the player by
# `oc exec`, not through a Route.
ADMIN_TOKEN="$(oc -n "${OWL_NAMESPACE}" get secret owl-player-admin \
  -o jsonpath='{.data.admin-token}' 2>/dev/null | base64 -d || true)"
if [[ -z "${ADMIN_TOKEN}" ]]; then
  ADMIN_TOKEN="$(head -c 32 /dev/urandom | base64 | tr -d '/+=' | head -c 32)"
  say "Generated a scenario-player admin token"
fi

say "Deploying to ${OWL_NAMESPACE} (issuer ${ISSUER})"
helm upgrade --install owl "${OWL_ROOT}/helm/owl" \
  --namespace "${OWL_NAMESPACE}" \
  --set "keycloak.issuer=${ISSUER}" \
  --set "namespace=${OWL_NAMESPACE}" \
  --set "console.host=${CONSOLE_HOST}" \
  --set "scenarioPlayer.adminToken=${ADMIN_TOKEN}" \
  ${OWL_IMAGE_REGISTRY:+--set "image.registry=${OWL_IMAGE_REGISTRY}"} \
  ${OWL_IMAGE_REPOSITORY:+--set "image.repository=${OWL_IMAGE_REPOSITORY}"} \
  ${OWL_IMAGE_TAG:+--set "image.tag=${OWL_IMAGE_TAG}"} \
  ${OWL_MCP_GATEWAY_ENABLED:+--set "mcpGateway.enabled=${OWL_MCP_GATEWAY_ENABLED}"} \
  --wait --timeout 5m

say "Waiting for the servers"
oc -n "${OWL_NAMESPACE}" rollout status deployment/owl-postgres --timeout=3m
for server in mcp-fusion mcp-j2-intel mcp-j3-ops mcp-j4-logistics mcp-maneuver mcp-fires; do
  oc -n "${OWL_NAMESPACE}" rollout status "deployment/${server}" --timeout=3m
done

say "Console: https://${CONSOLE_HOST}"
warn "Add https://${CONSOLE_HOST}/callback to the owl-console client's redirect URIs in Keycloak."
say "The scenario clock starts PAUSED. Begin the scene with: scripts/clock.sh start"
