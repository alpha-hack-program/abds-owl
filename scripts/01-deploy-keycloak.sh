#!/usr/bin/env bash
# Deploy the Red Hat build of Keycloak, and render the realm for import.
#
# Two things happen here:
#   1. The rhbk-operator and a Keycloak CR are applied (skip with
#      KEYCLOAK_SKIP_DEPLOY=1 if you already have one).
#   2. keycloak/realm-export.json is rendered into
#      realm-export.rendered.json with the console's real callback URL.
#
# The render is NOT optional. Keycloak enforces an exact redirect URI match,
# so importing the template as-is leaves the console unable to complete a
# login -- and nothing about it looks broken until someone tries.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq sed

APPS="$(apps_domain)"
[[ -n "${APPS}" ]] || die "could not determine the cluster's apps domain; set CLUSTER_APPS_DOMAIN in .env"
KEYCLOAK_HOST="${KEYCLOAK_HOST:-keycloak.${APPS}}"
CONSOLE_HOST="${OWL_CONSOLE_HOST:-owl-console-${OPENSHELL_NAMESPACE}.${APPS}}"

if [[ -z "${KEYCLOAK_SKIP_DEPLOY:-}" ]]; then
  say "Deploying the rhbk-operator and a Keycloak instance"
  warn "Uses the rhbk-operator package from Red Hat Operators, NOT the community keycloak-operator."
  sed "s|<cluster-apps-domain>|${APPS}|g" \
    "${OWL_ROOT}/keycloak/keycloak-instance.yaml" | oc apply -f -

  say "Waiting for the operator"
  for _ in $(seq 1 60); do
    oc -n keycloak get csv -o name 2>/dev/null | grep -q rhbk && break
    sleep 5
  done
  oc -n keycloak get csv | grep rhbk || warn "the rhbk CSV is not visible yet; check OperatorHub"

  say "Waiting for keycloak-0"
  oc -n keycloak rollout status statefulset/keycloak --timeout=10m \
    || warn "keycloak did not become ready in time; check 'oc -n keycloak get pods'"
else
  say "KEYCLOAK_SKIP_DEPLOY is set; using the existing Keycloak at ${KEYCLOAK_HOST}"
fi

say "Admin credentials"
if oc -n keycloak get secret keycloak-initial-admin >/dev/null 2>&1; then
  ADMIN_USER="$(oc -n keycloak get secret keycloak-initial-admin -o jsonpath='{.data.username}' | base64 -d)"
  ADMIN_PASS="$(oc -n keycloak get secret keycloak-initial-admin -o jsonpath='{.data.password}' | base64 -d)"
  printf '    KEYCLOAK_ADMIN_USER=%s\n' "${ADMIN_USER}"
  printf '    KEYCLOAK_ADMIN_PASSWORD=%s\n' "${ADMIN_PASS}"
  warn "Put both in .env before running 02 and 04."
else
  warn "no keycloak-initial-admin secret; set KEYCLOAK_ADMIN_USER/PASSWORD in .env yourself"
fi

say "Rendering the realm"
RENDERED="${OWL_ROOT}/keycloak/realm-export.rendered.json"
sed -e "s|owl-console-<namespace>.<apps-domain>|${CONSOLE_HOST}|g" \
    "${OWL_ROOT}/keycloak/realm-export.json" > "${RENDERED}"
jq -e . "${RENDERED}" >/dev/null || die "the rendered realm is not valid JSON"
printf '    %s\n' "${RENDERED}"
printf '    console callback: https://%s/callback\n' "${CONSOLE_HOST}"

cat <<EOF

======================================================================
Put these in ${OWL_ROOT}/.env:
======================================================================
KEYCLOAK_HOST=${KEYCLOAK_HOST}
KEYCLOAK_REALM=${KEYCLOAK_REALM}
OWL_CONSOLE_HOST=${CONSOLE_HOST}
======================================================================

Every password in this realm equals its username -- dana/dana, bob/bob,
alice/alice, hq/hq, openshell-admin/openshell-admin. Demo only.

Next: scripts/02-install-openshell.sh
EOF
