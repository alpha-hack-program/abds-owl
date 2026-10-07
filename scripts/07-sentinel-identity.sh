#!/usr/bin/env bash
# Create SENTINEL's OpenShell provider, by whichever path is selected.
#
#   SENTINEL_AUTH=spiffe         (default) JWT-SVID client assertion. PREVIEW.
#   SENTINEL_AUTH=client-secret  Keycloak service account with a secret.
#
# Both produce tokens with the same roles and the same unit/nation/
# compartments claims. Only the proof of identity differs.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq
require_env KEYCLOAK_HOST

MODE="${SENTINEL_AUTH:-spiffe}"
PROFILE="$(mktemp)"; trap 'rm -f "${PROFILE}"' EXIT

case "${MODE}" in
  spiffe)
    say "SPIFFE token grant (PREVIEW -- see docs/SPIFFE.md)"
    sed -e "s|<keycloak-host>|${KEYCLOAK_HOST}|g" \
        -e "s|<namespace>|${OWL_NAMESPACE}|g" \
        "${OWL_ROOT}/providers/sentinel-spiffe-profile.yaml" > "${PROFILE}"
    ;;
  client-secret)
    require_env OWL_SENTINEL_CLIENT_SECRET
    warn "Using the client-secret fallback: SENTINEL now holds a static secret."
    say "Importing the fallback client into Keycloak"
    require_env KEYCLOAK_ADMIN KEYCLOAK_ADMIN_PASSWORD
    BASE="https://${KEYCLOAK_HOST}"
    CURL=(curl -sS ${KEYCLOAK_INSECURE:+-k})
    TOKEN="$("${CURL[@]}" -X POST "${BASE}/realms/master/protocol/openid-connect/token" \
      -d grant_type=password -d client_id=admin-cli \
      -d "username=${KEYCLOAK_ADMIN}" -d "password=${KEYCLOAK_ADMIN_PASSWORD}" \
      | jq -r .access_token)"
    [[ -n "${TOKEN}" && "${TOKEN}" != "null" ]] || die "could not authenticate to Keycloak"
    jq --arg s "${OWL_SENTINEL_CLIENT_SECRET}" '.clients[0].secret = $s' \
      "${OWL_ROOT}/keycloak/realm-sentinel-client-secret.json" \
      | "${CURL[@]}" -o /dev/null -w 'partial import: %{http_code}\n' \
          -X POST "${BASE}/admin/realms/${KEYCLOAK_REALM}/partialImport" \
          -H "Authorization: Bearer ${TOKEN}" -H 'Content-Type: application/json' \
          --data-binary @-

    sed -e "s|<keycloak-host>|${KEYCLOAK_HOST}|g" \
        -e "s|<namespace>|${OWL_NAMESPACE}|g" \
        -e "s|<OWL_SENTINEL_CLIENT_SECRET>|${OWL_SENTINEL_CLIENT_SECRET}|g" \
        "${OWL_ROOT}/providers/sentinel-client-secret-profile.yaml" > "${PROFILE}"
    ;;
  *)
    die "SENTINEL_AUTH must be spiffe or client-secret, not ${MODE}"
    ;;
esac

say "Linting the provider profile"
osh provider profile lint -f "${PROFILE}" \
  || warn "lint failed. For the SPIFFE path this is expected to be the first thing that breaks: check the token_grant field names against your OpenShell version and record what you find in UNVERIFIED.md."

say "Registering the provider profile"
osh provider profile create -f "${PROFILE}" || warn "profile may already exist"

PROFILE_ID="$(grep -m1 '^id:' "${PROFILE}" | awk '{print $2}')"
say "Creating the provider"
osh provider create owl-sentinel --profile "${PROFILE_ID}"

say "Next: scripts/08-provision-sentinel.sh"
