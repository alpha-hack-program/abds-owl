#!/usr/bin/env bash
# Shared setup for every OWL script.
#
# Sourced, not executed. Loads .env, checks the tools a script needs, and
# provides the small helpers the rest use.

set -euo pipefail

OWL_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export OWL_ROOT

# .env is gitignored and holds cluster-specific values. .env.example lists
# every key with a comment.
if [[ -f "${OWL_ROOT}/.env" ]]; then
  # shellcheck disable=SC1091
  set -a; source "${OWL_ROOT}/.env"; set +a
fi

: "${OWL_NAMESPACE:=owl}"
: "${OWL_WORKSPACE:=owl}"
: "${KEYCLOAK_REALM:=openshell}"

say()  { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m!!\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31mxx\033[0m %s\n' "$*" >&2; exit 1; }

need() {
  for tool in "$@"; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool is not on PATH"
  done
}

require_env() {
  for key in "$@"; do
    [[ -n "${!key:-}" ]] || die "$key must be set (put it in ${OWL_ROOT}/.env; see .env.example)"
  done
}

# Every openshell command needs --workspace. Upstream's hardest-won lesson:
# without it you operate on the wrong workspace and the failure is silent.
osh() {
  need openshell
  openshell "$@" --workspace "${OWL_WORKSPACE}"
}

# The scenario player's admin API, which is cluster-internal only. Reached
# by exec-ing into the pod rather than by exposing a Route: nothing outside
# the cluster should be able to move the scenario clock.
player_api() {
  local method="$1" path="$2" body="${3:-}"
  need oc
  local token
  token="$(oc -n "${OWL_NAMESPACE}" get secret owl-player-admin \
    -o jsonpath='{.data.admin-token}' 2>/dev/null | base64 -d)" \
    || die "could not read the player admin token; is OWL deployed?"
  local pod
  pod="$(oc -n "${OWL_NAMESPACE}" get pod \
    -l app.kubernetes.io/name=owl-scenario-player \
    -o jsonpath='{.items[0].metadata.name}')" \
    || die "the scenario player is not running"

  local args=(-sS -X "${method}" -H "x-owl-admin-token: ${token}")
  [[ -n "${body}" ]] && args+=(-H 'content-type: application/json' -d "${body}")
  oc -n "${OWL_NAMESPACE}" exec "${pod}" -- \
    curl "${args[@]}" "http://localhost:8090${path}"
}
