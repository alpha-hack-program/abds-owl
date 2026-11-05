#!/usr/bin/env bash
# Enable RFC 8693 token exchange for the MCP Gateway's OWL tenant: the
# gateway (Authorino, really) trades a human's broad Keycloak token for one
# scoped to a single backend server's client, instead of forwarding the
# original token (and its full resource_access) straight through.
#
# The exchanging client is `mcp-gateway-owl`, dedicated to this one purpose
# -- NOT `openshell-gateway` (OpenShell's own platform gateway client,
# carried over from upstream, service-account-enabled with an openly
# documented secret). Reusing openshell-gateway was this script's first
# version; it made the audit trail's azp=openshell-gateway signal
# meaningless as proof of "went through exchange" -- anyone who read this
# repo could mint their own azp=openshell-gateway token via a plain
# client-credentials grant, without ever touching Authorino. A dedicated,
# non-service-account client is what makes azp actually mean something.
# See docs/MCP-GATEWAY-TOKEN-EXCHANGE.md.
#
# Four things, all idempotent -- safe to re-run after a realm re-import, or
# against a cluster that already ran this script's openshell-gateway-based
# first version:
#
#   1. The `mcp-gateway-owl` client (created here if a realm import hasn't
#      already; keycloak/realm-export.json ships it, so this is a no-op on
#      a fresh deploy) needs standard.token.exchange.enabled=true.
#   2. Migration: if `openshell-gateway` still carries
#      standard.token.exchange.enabled from this script's first version,
#      remove it -- it should never have been the exchanging client.
#   3. Keycloak's V2 token exchange refuses to exchange a token that
#      doesn't already carry the exchanging client in its own `aud` -- so
#      `openshell-cli` needs an audience mapper pointed at
#      `mcp-gateway-owl`. Updates the old openshell-gateway-audience
#      mapper in place if found (same migration case as #2), otherwise
#      creates fresh.
#   4. Authorino (not the gateway pod) makes the token-exchange HTTP call,
#      and it only resolves a credential secretRef in ITS OWN namespace --
#      confirmed kuadrant-system on every cluster this has been checked
#      against (shared with every other tenant on this Gateway, OWL's own
#      and the keycloak-oidc demo's). The secret must hold
#      base64(clientId:clientSecret), not the raw pair: Authorino sends it
#      verbatim with "Basic " prepended.
#
# Run this BEFORE scripts/deploy-mcp-gateway-tenant.sh, which turns on
# auth.tokenExchange for OWL's extraTenants entry and points it at the
# secret this script creates.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need curl jq oc

: "${MCP_GATEWAY_AUTHORINO_NAMESPACE:=kuadrant-system}"
: "${MCP_GATEWAY_EXCHANGE_SECRET_NAME:=mcp-gateway-exchange-creds-owl}"
EXCHANGE_CLIENT_ID=mcp-gateway-owl
LEGACY_EXCHANGE_CLIENT_ID=openshell-gateway
CLI_CLIENT_ID=openshell-cli

require_env KEYCLOAK_HOST KEYCLOAK_REALM
TOKEN="$(keycloak_admin_token)"
API="https://${KEYCLOAK_HOST}/admin/realms/${KEYCLOAK_REALM}"
AUTH=(-H "Authorization: Bearer ${TOKEN}")
CURL=(curl -sS ${KEYCLOAK_INSECURE:+-k})

client_internal_id() {
  "${CURL[@]}" -G "${API}/clients" "${AUTH[@]}" --data-urlencode "clientId=$1" \
    | jq -r '.[0].id // empty'
}

say "1/4 ${EXCHANGE_CLIENT_ID} client, standard.token.exchange.enabled=true"
GW_CID="$(client_internal_id "${EXCHANGE_CLIENT_ID}")"
if [[ -z "${GW_CID}" ]]; then
  code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' \
    -X POST "${API}/clients" "${AUTH[@]}" \
    -H 'Content-Type: application/json' -d "{
      \"clientId\": \"${EXCHANGE_CLIENT_ID}\",
      \"description\": \"RFC 8693 token exchange, OWL tenant -- Authorino authenticates as this client, never used to log in.\",
      \"publicClient\": false,
      \"protocol\": \"openid-connect\",
      \"serviceAccountsEnabled\": false,
      \"standardFlowEnabled\": false,
      \"directAccessGrantsEnabled\": false,
      \"attributes\": {\"standard.token.exchange.enabled\": \"true\"}
    }")"
  [[ "${code}" == "201" ]] || die "POST clients (${EXCHANGE_CLIENT_ID}) returned ${code}"
  GW_CID="$(client_internal_id "${EXCHANGE_CLIENT_ID}")"
  [[ -n "${GW_CID}" ]] || die "${EXCHANGE_CLIENT_ID} was not created and cannot be found"
  printf '    created\n'
else
  already="$("${CURL[@]}" "${API}/clients/${GW_CID}" "${AUTH[@]}" \
    | jq -r '.attributes["standard.token.exchange.enabled"] // "false"')"
  if [[ "${already}" == "true" ]]; then
    printf '    already enabled\n'
  else
    # GET-modify-PUT: a blind PUT with only this one field would wipe the
    # rest of the client's config.
    patched="$(owl_tmpfile json exchange-client)"
    "${CURL[@]}" "${API}/clients/${GW_CID}" "${AUTH[@]}" \
      | jq '.attributes = ((.attributes // {}) + {"standard.token.exchange.enabled": "true"})' \
      > "${patched}"
    code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' -X PUT "${API}/clients/${GW_CID}" "${AUTH[@]}" \
      -H 'Content-Type: application/json' --data-binary "@${patched}")"
    [[ "${code}" == "204" ]] || die "PUT ${EXCHANGE_CLIENT_ID} returned ${code}"
    printf '    enabled\n'
  fi
fi

say "2/4 migration: remove standard.token.exchange.enabled from ${LEGACY_EXCHANGE_CLIENT_ID}, if this script's first version set it"
LEGACY_CID="$(client_internal_id "${LEGACY_EXCHANGE_CLIENT_ID}")"
if [[ -n "${LEGACY_CID}" ]]; then
  had_it="$("${CURL[@]}" "${API}/clients/${LEGACY_CID}" "${AUTH[@]}" \
    | jq -r '.attributes["standard.token.exchange.enabled"] // "false"')"
  if [[ "${had_it}" == "true" ]]; then
    # Keycloak's client `attributes` map has merge, not replace, semantics
    # on PUT -- del()-ing the key and PUTting back silently keeps the old
    # value (confirmed live). Setting it to the string "false" is what
    # actually sticks.
    patched="$(owl_tmpfile json legacy-client)"
    "${CURL[@]}" "${API}/clients/${LEGACY_CID}" "${AUTH[@]}" \
      | jq '.attributes["standard.token.exchange.enabled"] = "false"' \
      > "${patched}"
    code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' -X PUT "${API}/clients/${LEGACY_CID}" "${AUTH[@]}" \
      -H 'Content-Type: application/json' --data-binary "@${patched}")"
    [[ "${code}" == "204" ]] || die "PUT ${LEGACY_EXCHANGE_CLIENT_ID} returned ${code}"
    printf '    disabled\n'
  else
    printf '    nothing to remove\n'
  fi
else
  printf '    %s not found, nothing to do\n' "${LEGACY_EXCHANGE_CLIENT_ID}"
fi

CLAIMS_SCOPE_ID="$("${CURL[@]}" "${API}/client-scopes" "${AUTH[@]}" | jq -r '.[] | select(.name == "owl-claims") | .id')"
[[ -n "${CLAIMS_SCOPE_ID}" ]] || die "no owl-claims client scope in realm ${KEYCLOAK_REALM} -- import keycloak/realm-export.json first"

say "3/4 audience mapper on the owl-claims client scope, pointed at ${EXCHANGE_CLIENT_ID}"
# On the shared owl-claims client SCOPE, not a single client -- confirmed
# live the hard way: a mapper added only to openshell-cli (what sandboxes
# authenticate with) left owl-console (what real browser logins use, the
# ops console's /api/call proxy) unable to exchange at all, failing open
# silently with azp=owl-console on every call, no error anywhere. Every
# client in this realm already gets owl-claims as a default scope (same
# place owl-unit/owl-nation/owl-compartments live, for the identical
# reason: one definition every client should pick up, not N copies).
mappers_json="$("${CURL[@]}" "${API}/client-scopes/${CLAIMS_SCOPE_ID}/protocol-mappers/models" "${AUTH[@]}")"
# Keyed on the audience the mapper actually points at, not its name --
# Keycloak's protocol-mapper PUT silently ignores a renamed `name` (the id
# in the URL is what's updated; `name` turns out to behave as a stable
# key, confirmed live), so a mapper created under the old
# openshell-gateway-audience name keeps that name forever even after its
# config is repointed.
done_mapper_id="$(jq -r '.[] | select(.config["included.client.audience"] == "mcp-gateway-owl") | .id' <<<"${mappers_json}")"
legacy_mapper_id="$(jq -r '.[] | select(.name == "openshell-gateway-audience") | .id' <<<"${mappers_json}")"
# The first version of this fix put the mapper on openshell-cli directly,
# which this step's own comment above now explains was the bug. Clean it
# up if found -- harmless to leave, but it is exactly the per-client copy
# the scope-level mapper replaces.
legacy_cli_mapper_id="$("${CURL[@]}" "${API}/clients/$(client_internal_id "${CLI_CLIENT_ID}")/protocol-mappers/models" "${AUTH[@]}" \
  | jq -r '.[] | select(.name == "mcp-gateway-owl-audience" or .name == "openshell-gateway-audience") | .id')"

mapper_body='{
  "name": "mcp-gateway-owl-audience",
  "protocol": "openid-connect",
  "protocolMapper": "oidc-audience-mapper",
  "config": {
    "included.client.audience": "mcp-gateway-owl",
    "id.token.claim": "false",
    "access.token.claim": "true",
    "lightweight.claim": "false",
    "introspection.token.claim": "true"
  }
}'

if [[ -n "${done_mapper_id}" ]]; then
  printf '    already present\n'
elif [[ -n "${legacy_mapper_id}" ]]; then
  # Update config in place; keep its existing name (Keycloak won't rename
  # it anyway) rather than resend one that will just be ignored.
  code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' \
    -X PUT "${API}/client-scopes/${CLAIMS_SCOPE_ID}/protocol-mappers/models/${legacy_mapper_id}" "${AUTH[@]}" \
    -H 'Content-Type: application/json' \
    -d "$(jq --arg id "${legacy_mapper_id}" --arg name "openshell-gateway-audience" '. + {id: $id, name: $name}' <<<"${mapper_body}")")"
  [[ "${code}" == "204" ]] || die "PUT protocol-mappers/${legacy_mapper_id} on owl-claims returned ${code}"
  printf '    repointed openshell-gateway-audience at mcp-gateway-owl\n'
else
  code="$("${CURL[@]}" -o /dev/null -w '%{http_code}' \
    -X POST "${API}/client-scopes/${CLAIMS_SCOPE_ID}/protocol-mappers/models" "${AUTH[@]}" \
    -H 'Content-Type: application/json' -d "${mapper_body}")"
  [[ "${code}" == "201" ]] || die "POST protocol-mappers on owl-claims returned ${code}"
  printf '    added\n'
fi

if [[ -n "${legacy_cli_mapper_id}" ]]; then
  "${CURL[@]}" -X DELETE "${API}/clients/$(client_internal_id "${CLI_CLIENT_ID}")/protocol-mappers/models/${legacy_cli_mapper_id}" "${AUTH[@]}" \
    -o /dev/null
  printf '    removed the now-redundant per-client mapper on %s\n' "${CLI_CLIENT_ID}"
fi

say "4/4 basic-auth credential secret ${MCP_GATEWAY_EXCHANGE_SECRET_NAME} in ${MCP_GATEWAY_AUTHORINO_NAMESPACE}"
GW_SECRET="$("${CURL[@]}" "${API}/clients/${GW_CID}/client-secret" "${AUTH[@]}" | jq -r '.value // empty')"
[[ -n "${GW_SECRET}" ]] || die "could not read ${EXCHANGE_CLIENT_ID}'s client secret"
BASIC_AUTH="$(printf '%s:%s' "${EXCHANGE_CLIENT_ID}" "${GW_SECRET}" | base64 | tr -d '\n')"

oc create secret generic "${MCP_GATEWAY_EXCHANGE_SECRET_NAME}" \
  -n "${MCP_GATEWAY_AUTHORINO_NAMESPACE}" \
  --from-literal=basic-auth="${BASIC_AUTH}" \
  --dry-run=client -o yaml | oc apply -f - \
  || die "could not create/update secret ${MCP_GATEWAY_EXCHANGE_SECRET_NAME}"

say "done. Next: scripts/deploy-mcp-gateway-tenant.sh to turn on auth.tokenExchange for OWL's tenant."
