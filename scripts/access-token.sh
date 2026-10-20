#!/usr/bin/env bash
# A Keycloak access token for one of the scene identities, printed to
# stdout. Demo-only: the password is assumed to equal the username, same
# as every other credential in this repo.
#
#   scripts/access-token.sh amaya            token for amaya
#   scripts/access-token.sh amaya mypass     token for amaya with a real password
#
# Ported from alpha-hack-program/openshell-demos demo/keycloak-oidc's
# access_token.sh. Thin wrapper over lib-owl.sh's keycloak_token_for() --
# no curl/jq duplicated here, and errors die with the same message that
# every other script in this repo already uses for a bad token fetch.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

[[ -n "${1:-}" ]] || die "usage: $0 <username> [password]"

keycloak_token_for "$1" "${2:-$1}"
echo
