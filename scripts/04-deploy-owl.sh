#!/usr/bin/env bash
# Deploy Postgres, the six MCP servers, the scenario player and the console.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm
require_env KEYCLOAK_HOST

APPS="$(apps_domain)"
ISSUER="https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}"
CONSOLE_HOST="${OWL_CONSOLE_HOST:-owl-console-${OPENSHELL_NAMESPACE}.${APPS}}"
SIGHTING_CONSOLE_HOST="${OWL_SIGHTING_CONSOLE_HOST:-owl-sighting-console-${OPENSHELL_NAMESPACE}.${APPS}}"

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
# --force-conflicts: this Helm defaults to server-side apply, which records a
# field manager per field. A `oc patch`/`oc rollout restart` run by hand
# between deploys -- exactly what forcing a same-tag image to re-pull takes,
# see the Containerfile note on imagePullPolicy -- leaves `kubectl-patch`
# owning whatever it touched, and the next `helm upgrade` then refuses with
# "Apply failed with 1 conflict" rather than just taking the field back.
# Harmless when nothing has actually touched the chart's objects out of
# band, which is the common case.
helm upgrade --install owl "${OWL_ROOT}/helm/owl" \
  --namespace "${OPENSHELL_NAMESPACE}" \
  --force-conflicts \
  --set "keycloak.issuer=${ISSUER}" \
  --set "namespace=${OPENSHELL_NAMESPACE}" \
  --set "console.host=${CONSOLE_HOST}" \
  --set "sightingConsole.host=${SIGHTING_CONSOLE_HOST}" \
  --set "scenarioPlayer.adminToken=${ADMIN_TOKEN}" \
  ${OWL_IMAGE_REGISTRY:+--set "image.registry=${OWL_IMAGE_REGISTRY}"} \
  ${OWL_IMAGE_REPOSITORY:+--set "image.repository=${OWL_IMAGE_REPOSITORY}"} \
  ${OWL_IMAGE_TAG:+--set "image.tag=${OWL_IMAGE_TAG}"} \
  ${OWL_INGEST:+--set "scenarioPlayer.ingest=${OWL_INGEST}"} \
  ${OWL_INGEST:+--set "sensorFeed.enabled=$([[ "${OWL_INGEST}" == mqtt ]] && echo true || echo false)"} \
  ${OWL_SIGHTING_CONSOLE_ENABLED:+--set "sightingConsole.enabled=${OWL_SIGHTING_CONSOLE_ENABLED}"} \
  ${MCP_GATEWAY_ENABLED:+--set "mcpGateway.enabled=${MCP_GATEWAY_ENABLED}"} \
  ${MCP_GATEWAY_REG_NAMESPACE:+--set "mcpGateway.registrationNamespace=${MCP_GATEWAY_REG_NAMESPACE}"} \
  ${MCP_GATEWAY_SECTION_NAME:+--set "mcpGateway.sectionName=${MCP_GATEWAY_SECTION_NAME}"} \
  ${MCP_GATEWAY_AUTHZ_SECTION_NAME:+--set "mcpGateway.authzSectionName=${MCP_GATEWAY_AUTHZ_SECTION_NAME}"} \
  ${MCP_GATEWAY_CONSOLE_HOST:+--set "mcpGateway.consoleHost=${MCP_GATEWAY_CONSOLE_HOST}"} \
  --wait --timeout 5m

# The audit stack: the collector that receives the session auditor's
# metrics and traces, and the dashboard that reads them back.
#
# These charts existed from the start and nothing installed them, so
# scripts/09 had nowhere to send a signal -- the auditor is a hook that
# fires inside the sandbox and POSTs OTLP to
# owl-audit-collector.<namespace>.svc.cluster.local:4318, baked into its
# image at build time. Without the collector the hook still exits 0 and
# the only symptom is metrics that never arrive.
#
# Needs the Red Hat build of the OpenTelemetry Operator, and
# enableUserWorkload: true on the cluster monitoring config, for the
# ServiceMonitor and PrometheusRule to mean anything.
if [[ "${AUDIT_DASHBOARD_ENABLED:-false}" == "true" ]]; then
  if oc get crd opentelemetrycollectors.opentelemetry.io >/dev/null 2>&1; then
    say "Deploying the audit collector"
    helm upgrade --install owl-audit "${OWL_ROOT}/helm/audit-collector" \
      --namespace "${OPENSHELL_NAMESPACE}" --wait --timeout 5m

    say "Deploying the audit dashboard"
    helm upgrade --install owl-audit-dashboard "${OWL_ROOT}/helm/audit-dashboard" \
      --namespace "${OPENSHELL_NAMESPACE}" --wait --timeout 5m
  else
    warn "No OpenTelemetryCollector CRD; skipping the audit stack. Install the Red Hat build of the OpenTelemetry Operator, then re-run."
  fi
else
  say "AUDIT_DASHBOARD_ENABLED is not true; skipping the audit collector and dashboard"
fi

say "Waiting for the servers"
oc -n "${OPENSHELL_NAMESPACE}" rollout status deployment/owl-postgres --timeout=3m
for server in mcp-fusion mcp-j2-intel mcp-j3-ops mcp-j4-logistics mcp-maneuver mcp-fires; do
  oc -n "${OPENSHELL_NAMESPACE}" rollout status "deployment/${server}" --timeout=3m
done

say "Console: https://${CONSOLE_HOST}"
printf '    sign in as bruno/bruno, celia/celia or diego/diego\n'
if [[ "${OWL_INGEST:-seed}" == "mqtt" ]]; then
  say "Sensor reports arrive over MQTT (owl-mosquitto, no Route). See docs/MQTT.md."
fi
if [[ "${OWL_SIGHTING_CONSOLE_ENABLED:-true}" == "true" ]]; then
  if [[ "${OWL_INGEST:-seed}" != "mqtt" ]]; then
    warn "Sighting console is on but OWL_INGEST is not mqtt; sightings will sit in the inbox, unadmitted."
  fi
  say "Sighting console: https://${SIGHTING_CONSOLE_HOST}"
fi
say "The scenario clock starts PAUSED at 05:12Z. Begin with: scripts/clock.sh start"
say "Next: scripts/05-onboard-human.sh amaya"
