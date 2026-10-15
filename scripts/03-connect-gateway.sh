#!/usr/bin/env bash
# Point the local openshell CLI at the cluster's gateway, and turn on
# Providers v2.
#
# Default path is the chart's passthrough Route, which is what upstream's
# keycloak-oidc demo uses and what keeps cluster credentials off the
# laptop. Set OPENSHELL_PORT_FORWARD=true for an `oc port-forward` tunnel
# instead -- useful when the Route is not reachable from where you are.
#
# From alpha-hack-program/openshell-demos demos/base/scripts/
# 03-connect-gateway.sh and demos/keycloak-oidc/scripts/
# 02-apply-oidc-overlay.sh (44b1312).
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc openshell

GATEWAY_NAME="${OPENSHELL_GATEWAY_NAME:-owl}"
# Through XDG, not $HOME/.config. The openshell CLI follows the spec, and
# this script is run once per persona terminal, each with its own
# XDG_CONFIG_HOME -- so hardcoding $HOME/.config wrote every persona's
# mTLS material into the one shared directory while the CLI looked for it
# in the scoped one. The gateway registration would then succeed and the
# next command fail, somewhere unhelpful. Same bug owl-env had.
MTLS_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/openshell/gateways/${GATEWAY_NAME}/mtls"

# The passthrough Route is the default, and the port-forward is the
# explicit opt-out (OPENSHELL_PORT_FORWARD=true). It used to be the other
# way round, which was wrong for OWL twice over:
#
#   - A port-forward needs `oc` and cluster credentials on the laptop.
#     OWL's whole runtime claim is that a laptop needs neither, and that
#     the GPUI app drives sandboxes over the SDK alone.
#   - It binds one 127.0.0.1:8080. The scene runs several personas at
#     once, each in its own XDG scope, and they would all be sharing a
#     single tunnel -- or fighting over the port.
#
# The chart creates the Route itself (`openshiftRoute.enabled: true` in
# both values files), so there is nothing to create here.
if [[ "${OPENSHELL_PORT_FORWARD:-false}" == "true" ]]; then
  GATEWAY_URL="https://127.0.0.1:8080"
else
  ROUTE_HOST="openshell-${OPENSHELL_NAMESPACE}.$(apps_domain)"
  GATEWAY_URL="https://${ROUTE_HOST}:443"
fi

say "Extracting the mTLS client certificates"
mkdir -p "${MTLS_DIR}"
for pair in "ca.crt:ca\.crt" "tls.crt:tls\.crt" "tls.key:tls\.key"; do
  out="${pair%%:*}"; key="${pair##*:}"
  oc -n "${OPENSHELL_NAMESPACE}" get secret openshell-client-tls \
    -o "jsonpath={.data.${key}}" | base64 -d > "${MTLS_DIR}/${out}"
done
printf '    %s\n' "${MTLS_DIR}"

if [[ "${OPENSHELL_PORT_FORWARD:-false}" == "true" ]]; then
  say "Starting a port-forward in the background (opt-out path)"
  oc -n "${OPENSHELL_NAMESPACE}" port-forward svc/openshell 8080:8080 &
  printf '    port-forward PID %s -- kill it when you are done\n' "$!"
  sleep 3
else
  say "Using the chart's passthrough Route"
  oc -n "${OPENSHELL_NAMESPACE}" get route openshell >/dev/null 2>&1 \
    || die "no openshell Route. The chart should have created one; check
  'helm -n ${OPENSHELL_NAMESPACE} get values openshell' for openshiftRoute.enabled."
  printf '    %s\n' "${ROUTE_HOST}"
  # The handshake fails with a name mismatch if 02 did not put this host in
  # a server certificate's SANs. Cheaper to say so here than to let the CLI
  # report a generic TLS error.
  #
  # TWO secrets have to be considered, because which one carries the Route
  # host depends on the issuer. With LETSENCRYPT_CLUSTER_ISSUER set the
  # chart issues a second, external certificate for the Route FQDN alone
  # and the internal one keeps the chart CA's internal names, the gateway
  # choosing between them by SNI; with it unset there is one certificate
  # carrying both. Checking only the internal secret therefore fails the
  # Let's Encrypt path even though it is correctly configured.
  san_has_route() {
    oc -n "${OPENSHELL_NAMESPACE}" get secret "$1" \
      -o jsonpath='{.data.tls\.crt}' 2>/dev/null | base64 -d 2>/dev/null \
      | openssl x509 -noout -ext subjectAltName 2>/dev/null \
      | grep -q "${ROUTE_HOST}"
  }
  if san_has_route openshell-server-external-tls; then
    printf '    certificate: external (Let'"'"'s Encrypt), SNI-selected\n'

    # Two things have to happen before the CLI can talk to this Route, and
    # neither is covered by the helm rollout 02 waits on.
    #
    # First, the ACME exchange has to finish and the pod has to reload onto
    # the new certificate. `helm upgrade` returning success only means the
    # Certificate OBJECT was created.
    say "Waiting for the external certificate and the Route to rotate onto it"
    oc -n "${OPENSHELL_NAMESPACE}" wait --for=condition=Ready \
      certificate/openshell-server-external --timeout=300s >/dev/null \
      || die "the Let's Encrypt certificate was not issued. Check
  'oc -n ${OPENSHELL_NAMESPACE} describe certificate openshell-server-external'
  and the ACME order and challenge objects beside it."
    for _ in $(seq 1 30); do
      ISSUER="$(echo | openssl s_client -connect "${ROUTE_HOST}:443" \
        -servername "${ROUTE_HOST}" 2>/dev/null \
        | openssl x509 -noout -issuer 2>/dev/null)"
      [[ "${ISSUER}" == *"Let's Encrypt"* ]] && break
      sleep 10
    done
    [[ "${ISSUER}" == *"Let's Encrypt"* ]] \
      || die "the Route is still serving ${ISSUER:-no certificate}. It has not
  reloaded onto the Let's Encrypt one yet; wait and re-run."
    printf '    Route is serving the Let'"'"'s Encrypt certificate\n'

    # Second, and this is the one that bites: the CLI's gRPC control
    # channel pins trust to this ca.crt and does NOT fall back to the
    # system trust store. ca.crt as extracted holds the chart's CA, which
    # did not sign what the Route presents, so every command fails with
    # `invalid peer certificate: UnknownIssuer`. Append the issuing chain
    # -- everything the handshake offers after the leaf.
    say "Appending the Let's Encrypt issuing chain to ca.crt"
    echo | openssl s_client -connect "${ROUTE_HOST}:443" \
      -servername "${ROUTE_HOST}" -showcerts 2>/dev/null \
      | awk '/-----BEGIN CERTIFICATE-----/{n++} n>=2' >> "${MTLS_DIR}/ca.crt"
    grep -c 'BEGIN CERTIFICATE' "${MTLS_DIR}/ca.crt" \
      | xargs printf '    ca.crt now holds %s certificates\n'
  elif san_has_route openshell-server-tls; then
    printf '    certificate: internal (chart CA)\n'
  else
    die "${ROUTE_HOST} is in no server certificate's SANs, so the TLS
  handshake will fail. Re-run scripts/02-install-openshell.sh -- it adds it."
  fi
fi

say "Registering the gateway with the local CLI"
# Drop any stale entry so re-registration is clean.
openshell gateway remove "${GATEWAY_NAME}" 2>/dev/null || true
# NOT --local. That registers a gateway with no authentication layer, and
# the CLI then refuses to log in at all: "Gateway 'owl' does not use edge
# or OIDC authentication". The OIDC flags are what make this an OIDC
# gateway, and passing them makes `gateway add` itself open the browser --
# there is no separate first-time `gateway login`.
#
# `offline_access` is not decoration: it is what yields the refresh token
# that Providers v2 stores per user and mints short-lived access tokens
# from. Without it 05's onboarding has nothing to put in a provider.
openshell gateway add "${GATEWAY_URL}" \
  --name "${GATEWAY_NAME}" \
  --oidc-issuer "https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}" \
  --oidc-client-id "${KEYCLOAK_CLIENT_ID_CLI:-openshell-cli}" \
  --oidc-scopes "openid offline_access"

# Providers v2 -- what holds a per-user refresh token and mints short-lived
# access tokens, and what all of 05's onboarding depends on -- needs no
# switch from 0.1.2 on. The setting was REMOVED: openshell-core's settings
# registry carries a test called
# `setting_for_key_rejects_removed_providers_v2_enabled`, and the CLI
# answers `unknown setting key 'providers_v2_enabled'` while listing the
# four that remain (ocsf_json_enabled, ocsf_schema_version,
# agent_policy_proposals_enabled, proposal_approval_mode).
#
# Upstream's guide still has the `settings set` line, which worked on the
# version it was written against. Kept as a comment rather than deleted,
# because its absence here otherwise reads like an omission.
# The version is read from the CLI rather than written here, because the
# previous hardcoded "0.1.2" was still being printed by a 0.1.4 gateway
# during the upgrade -- a line that tells you which version you are on,
# confidently naming the wrong one.
say "Providers v2 is always on in $(openshell --version 2>/dev/null || echo openshell); no setting to enable"

openshell status
say "You should now be doing a real OIDC login against Keycloak."

if [[ -z "${XDG_CONFIG_HOME:-}" ]]; then
  warn "This shell has no persona XDG scope, so the login just made is the shared one."
  cat <<'EOF'
     The scene runs several identities on one cluster and the CLI holds one
     login per config directory. Before onboarding a persona, give its
     terminal its own scope and re-run this script there:

       scripts/persona.sh <persona> -- scripts/03-connect-gateway.sh

     which applies that persona's XDG_CONFIG_HOME and XDG_STATE_HOME for
     the one invocation. See docs/RUN-THE-DEMO.md, "Per-persona terminals".
EOF
else
  say "Persona scope: ${XDG_CONFIG_HOME}"
fi

say "Next: scripts/04-deploy-owl.sh"
