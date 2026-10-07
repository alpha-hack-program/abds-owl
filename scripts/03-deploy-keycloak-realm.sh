#!/usr/bin/env bash
# Import the OWL realm into Keycloak.
#
# Assumes a Keycloak is already running (Red Hat build, channel
# stable-v26.6) and that KEYCLOAK_HOST and the admin credentials are in
# .env. Follows upstream's keycloak-oidc demo; the realm is still called
# `openshell` so upstream's own scripts keep working.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need curl jq
require_env KEYCLOAK_HOST KEYCLOAK_ADMIN KEYCLOAK_ADMIN_PASSWORD

BASE="https://${KEYCLOAK_HOST}"
CURL=(curl -sS ${KEYCLOAK_INSECURE:+-k})

say "Getting an admin token"
TOKEN="$("${CURL[@]}" -X POST "${BASE}/realms/master/protocol/openid-connect/token" \
  -d grant_type=password -d client_id=admin-cli \
  -d "username=${KEYCLOAK_ADMIN}" -d "password=${KEYCLOAK_ADMIN_PASSWORD}" \
  | jq -r .access_token)"
[[ -n "${TOKEN}" && "${TOKEN}" != "null" ]] || die "could not authenticate to Keycloak"

REALM_FILE="${OWL_ROOT}/keycloak/realm-export.json"
say "Importing the ${KEYCLOAK_REALM} realm"
STATUS="$("${CURL[@]}" -o /dev/null -w '%{http_code}' -X POST "${BASE}/admin/realms" \
  -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
  --data-binary "@${REALM_FILE}")"
case "${STATUS}" in
  201) say "Realm created" ;;
  409) warn "The realm already exists. Delete it first, or import by hand, to pick up changes." ;;
  *)   die "Keycloak returned ${STATUS}" ;;
esac

say "Users (password = username, demo only): dana, bob, alice, hq, openshell-admin"
warn "Set the owl-console redirect URI once you know the console's hostname (step 02 prints it)."
