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

  # Postgres FIRST, and its secret before that. The operator starts
  # Keycloak as soon as the CR names a database, and a Keycloak that
  # cannot reach one CrashLoopBackOffs instead of waiting.
  oc get ns keycloak >/dev/null 2>&1 || oc create ns keycloak
  if ! oc -n keycloak get secret keycloak-db >/dev/null 2>&1; then
    say "Generating the Keycloak database credential"
    oc -n keycloak create secret generic keycloak-db \
      --from-literal=username=keycloak \
      --from-literal=password="$(openssl rand -hex 24)"
  else
    say "Reusing the existing keycloak-db secret"
  fi
  oc apply -f "${OWL_ROOT}/keycloak/keycloak-postgres.yaml"
  say "Waiting for the Keycloak database"
  oc -n keycloak rollout status deployment/keycloak-postgres --timeout=5m \
    || die "keycloak-postgres did not become ready; Keycloak will not start without it"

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

say "Rendering the realm as ${KEYCLOAK_REALM}"
RENDERED="${OWL_ROOT}/keycloak/realm-export.rendered.json"
# The realm NAME is rendered too, not just the console callback: OWL and the
# keycloak-oidc banking demo are routinely run against the same Keycloak,
# and both would otherwise want a realm called `openshell`.
#
# The SPIFFE bundle endpoint is rendered too. Keycloak's SPIFFE identity
# provider fetches the trust domain's keys from SPIRE's **federation bundle
# endpoint** -- not from the OIDC Discovery Provider, whose JWKS is an
# ordinary one. The SPIFFE bundle carries `spiffe_sequence` and
# `spiffe_refresh_hint` and omits `alg`, and the SPIFFE IdP expects exactly
# that. Pointing this at the discovery provider fails in a way that looks
# like a key mismatch.
# Verified on sandbox341: the chart puts the federation bundle endpoint on
# the `spire-server` Service itself (443 and 8443), not on a separate
# `spire-server-federation` Service, which is what an earlier guess here
# named.
BUNDLE="${SPIRE_BUNDLE_ENDPOINT:-https://spire-server.${SPIRE_NAMESPACE:-owl-spire}.svc.cluster.local:8443}"
# `/ns/<namespace>/` is SENTINEL's SPIFFE subject, and it has to be the
# namespace this environment actually deploys into.
#
# It used to read `/ns/owl/`, hardcoded, and nothing substituted it. That
# is invisible for as long as OPENSHELL_NAMESPACE is `owl` and silently
# fatal the moment it is not: SPIRE issues the supervisor an SVID for
# `/ns/<real-namespace>/sandbox/sentinel-tf1`, Keycloak compares it against
# the `jwt.credential.sub` it was imported with, they differ, and the
# client assertion is rejected. The supervisor reports only "Token grant
# failed" with no reason, so nothing anywhere names the namespace as the
# problem. Found standing a second environment up beside the first.
#
# The console substitution above consumes its own `<namespace>`, so this
# one is anchored to the `/ns/.../` path to avoid matching anything else.
sed -e "s|owl-console-<namespace>.<apps-domain>|${CONSOLE_HOST}|g" \
    -e "s|/ns/<namespace>/|/ns/${OPENSHELL_NAMESPACE}/|g" \
    -e "s|<spire-bundle-endpoint>|${BUNDLE}|g" \
    -e "s|spiffe://esp.owl|spiffe://${SPIRE_TRUST_DOMAIN:-esp.owl}|g" \
    "${OWL_ROOT}/keycloak/realm-export.json" \
  | jq --arg realm "${KEYCLOAK_REALM}" '.realm = $realm' > "${RENDERED}"
# Deliberately NOT sanitized here. This file is the rendered realm, and it
# stays a faithful copy of keycloak/realm-export.json with the hostname
# and realm name filled in -- readable, diffable, and still carrying the
# client scopes and comments. Sanitizing is a transport concern, applied
# by 02 on the way to Keycloak, because what Keycloak accepts is narrower
# than what this file is for.
jq -e . "${RENDERED}" >/dev/null || die "the rendered realm is not valid JSON"
printf '    %s\n' "${RENDERED}"
printf '    console callback: https://%s/callback\n' "${CONSOLE_HOST}"
printf '    spiffe bundle endpoint: %s\n' "${BUNDLE}"

cat <<EOF

======================================================================
Put these in ${OWL_ROOT}/.env:
======================================================================
KEYCLOAK_HOST=${KEYCLOAK_HOST}
KEYCLOAK_REALM=${KEYCLOAK_REALM}
OWL_CONSOLE_HOST=${CONSOLE_HOST}
======================================================================

Realm:  ${KEYCLOAK_REALM}   (NOT \`openshell\` -- that is the keycloak-oidc
        banking demo's realm, and both are often run on one Keycloak)
Cast:   amaya  J2 officer, TF-1        (the STAFF agent)
        bruno  Commander, TF-1         (signs orders, requests fires)
        celia  Division commander      (approves CDE tier 1-2)
        diego  National command        (approves CDE tier 3)

Every password equals its username. Demo only.

Next: scripts/02-install-openshell.sh
EOF
