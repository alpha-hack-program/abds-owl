#!/usr/bin/env bash
# Shared setup for every OWL script.
#
# Sourced, not executed. Loads .env, provides the helpers the rest use, and
# keeps the two rules upstream learned the hard way in one place:
#
#   1. Every `openshell` command carries --workspace. Without it you operate
#      on the wrong workspace and the failure is silent.
#   2. Each human gets their OWN workspace. A 'user'-role member of a
#      workspace can see and act on every sandbox in it, so sharing one
#      would let Amaya exec into Bruno's sandbox and ride his credentials --
#      which is exactly the separation this demo exists to show.

set -euo pipefail

OWL_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export OWL_ROOT

# .env is gitignored and holds cluster-specific values. .env.example lists
# every key with a comment.
if [[ -f "${OWL_ROOT}/.env" ]]; then
  # shellcheck disable=SC1091
  set -a; source "${OWL_ROOT}/.env"; set +a
fi

# Variable names follow upstream's keycloak-oidc demo, so an operator who
# knows that one can read these without translating.
: "${OPENSHELL_NAMESPACE:=owl}"
# NOT `openshell`: that is the keycloak-oidc banking demo's realm, and the
# two are routinely run against the same Keycloak. See the coexistence
# section in docs/RUN-THE-DEMO.md.
: "${KEYCLOAK_REALM:=owl}"
: "${OWL_LLM_HOST:=api.anthropic.com}"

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

# The cluster's apps domain, discovered unless .env overrides it.
apps_domain() {
  if [[ -n "${CLUSTER_APPS_DOMAIN:-}" ]]; then
    printf '%s' "${CLUSTER_APPS_DOMAIN}"
  else
    oc get ingresses.config/cluster -o jsonpath='{.spec.domain}'
  fi
}

# A Keycloak admin token. Prefers KEYCLOAK_ADMIN_TOKEN if exported (it is
# short-lived and should never be persisted), otherwise logs in.
keycloak_admin_token() {
  if [[ -n "${KEYCLOAK_ADMIN_TOKEN:-}" ]]; then
    printf '%s' "${KEYCLOAK_ADMIN_TOKEN}"
    return
  fi
  require_env KEYCLOAK_HOST KEYCLOAK_ADMIN_USER KEYCLOAK_ADMIN_PASSWORD
  local token
  token="$(curl -sS ${KEYCLOAK_INSECURE:+-k} \
    -X POST "https://${KEYCLOAK_HOST}/realms/master/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=admin-cli \
    -d "username=${KEYCLOAK_ADMIN_USER}" \
    -d "password=${KEYCLOAK_ADMIN_PASSWORD}" | jq -r '.access_token // empty')"
  [[ -n "${token}" ]] || die "could not authenticate to Keycloak as ${KEYCLOAK_ADMIN_USER}"
  printf '%s' "${token}"
}

# A Keycloak user's internal id, which is the OIDC `sub` claim and what
# `openshell workspace member add --subject` wants.
keycloak_user_id() {
  local username="$1" token
  token="$(keycloak_admin_token)"
  curl -sS ${KEYCLOAK_INSECURE:+-k} -H "Authorization: Bearer ${token}" \
    "https://${KEYCLOAK_HOST}/admin/realms/${KEYCLOAK_REALM}/users?username=${username}&exact=true" \
    | jq -r '.[0].id // empty'
}

# Turn OWL's realm files into something Keycloak will actually accept.
#
# The files in keycloak/ are written to be read by people as much as by
# Keycloak, and RHBK 26.6 rejects the whole import with HTTP 400 and
# `{"errorMessage":"unable to read contents from stream"}` -- a parse
# error, so it names nothing -- if any of three things is true. All three
# were, and each had to be bisected out by hand:
#
#   1. An unknown field anywhere. `_comment` at the top level is ours, for
#      the reader. Keycloak deserializes strictly and will not ignore it.
#   2. A `description` longer than 255 characters. The sentinel client's
#      was 366, explaining the SPIFFE preview caveat.
#   3. `serviceAccountsRealmRoles` on a client. It reads like the obvious
#      spelling and is not a field at all. Keycloak's own exports grant a
#      service account its roles through a USER named
#      `service-account-<clientid>` carrying `serviceAccountClientId`.
#
# Rather than flatten the source files, this translates on the way out:
# the repository keeps the comments and the declarative shape the tests
# assert, and Keycloak gets a document it can parse. Used by `01` when it
# renders the realm and by `08` for the fallback client's partial import.
realm_sanitize() {
  need jq
  jq '
    def strip_comments:
      walk(if type == "object"
           then with_entries(select(.key | startswith("_") | not))
           else . end);
    def clamp_descriptions:
      walk(if type == "object" and (.description? | type) == "string"
                and (.description | length) > 255
           then .description = (.description[:252] + "...")
           else . end);

    strip_comments
    | clamp_descriptions
    | (.clients // []) as $clients
    | .users = ((.users // []) + [
        $clients[]
        | select(.serviceAccountsRealmRoles != null)
        | { username: ("service-account-" + (.clientId | ascii_downcase)),
            enabled: true,
            serviceAccountClientId: .clientId,
            realmRoles: .serviceAccountsRealmRoles }
      ])
    | if (.clients | type) == "array"
      then .clients = [ $clients[] | del(.serviceAccountsRealmRoles) ]
      else . end
  '
}

# The scenario player's admin API.
#
# Cluster-internal: the player has no Route, because nothing an agent can
# reach should be able to move the scenario clock. It is reached over the
# in-cluster Service, which means these scripts run FROM A SANDBOX -- the
# admin one -- not from a laptop. The GPUI app drives them the same way,
# through `openshell exec`.
#
# No `oc` anywhere. OWL_PLAYER_URL and OWL_ADMIN_TOKEN come from the
# sandbox's environment; scripts/10-provision-admin-sandbox.sh puts them
# there.
player_api() {
  local method="$1" path="$2" body="${3:-}"
  need curl
  : "${OWL_PLAYER_URL:=http://owl-scenario-player.${OPENSHELL_NAMESPACE}.svc.cluster.local:8090}"
  [[ -n "${OWL_ADMIN_TOKEN:-}" ]] \
    || die "OWL_ADMIN_TOKEN is not set. These scripts run inside the admin sandbox; see docs/RUN-THE-DEMO.md."

  local args=(-sS -X "${method}" -H "x-owl-admin-token: ${OWL_ADMIN_TOKEN}")
  [[ -n "${body}" ]] && args+=(-H 'content-type: application/json' -d "${body}")
  curl "${args[@]}" "${OWL_PLAYER_URL}${path}" \
    || die "cannot reach the scenario player at ${OWL_PLAYER_URL}. Are you inside the admin sandbox?"
}

# A Keycloak access token for one of the scene identities, by password.
#
# Demo-only, and only usable where the password equals the username. The
# real flows are a browser login (humans) or a provider-held refresh token
# (sandboxes); this is for scripted steps that need a token inline.
keycloak_token_for() {
  local user="$1" password="${2:-$1}"
  need curl jq
  require_env KEYCLOAK_HOST
  local token
  token="$(curl -sS ${KEYCLOAK_INSECURE:+-k} \
    -X POST "https://${KEYCLOAK_HOST}/realms/${KEYCLOAK_REALM}/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=openshell-cli -d scope=openid \
    -d "username=${user}" -d "password=${password}" | jq -r '.access_token // empty')"
  [[ -n "${token}" ]] || die "could not get a token for ${user}"
  printf '%s' "${token}"
}

# Resolve OWL_AGENT into the image, provider profile, credential and LLM
# endpoint that go with it. Sets AGENT_* in the caller's shell.
#
# Both harnesses are supported on purpose. Codex has been observed to run
# faster here; which one to keep is a judgement for a real cluster, not one
# to settle in advance.
resolve_agent() {
  local audited="${1:-plain}"
  AGENT="${OWL_AGENT:-claude-code}"
  case "${AGENT}" in
    claude-code)
      AGENT_PROFILE=byo-claude-profile.yaml
      AGENT_PROFILE_ID=owl-byo-claude
      AGENT_API_KEY="${ANTHROPIC_API_KEY:-}"
      AGENT_BASE_URL="${ANTHROPIC_BASE_URL:-https://api.anthropic.com}"
      AGENT_RECIPE=claude-code
      if [[ "${audited}" == "audited" ]]; then
        AGENT_IMAGE="${STAFF_AUDIT_IMAGE:-}"
      else
        AGENT_IMAGE="${STAFF_IMAGE:-}"
      fi
      ;;
    codex)
      AGENT_PROFILE=byo-codex-profile.yaml
      AGENT_PROFILE_ID=owl-byo-codex
      AGENT_API_KEY="${CODEX_API_KEY:-${OPENAI_API_KEY:-}}"
      # Codex needs the OpenAI *Responses* API, which is usually a
      # different endpoint from the Chat Completions one. See
      # providers/byo-codex-profile.yaml.
      AGENT_BASE_URL="${CODEX_BASE_URL:-}"
      AGENT_RECIPE=codex
      if [[ "${audited}" == "audited" ]]; then
        AGENT_IMAGE="${STAFF_AUDIT_IMAGE_CODEX:-}"
      else
        AGENT_IMAGE="${STAFF_IMAGE_CODEX:-}"
      fi
      [[ -n "${AGENT_BASE_URL}" ]] || die \
        "CODEX_BASE_URL must be set for OWL_AGENT=codex: codex-cli needs an OpenAI Responses API endpoint ending in /v1, which is usually not the same one Claude Code uses."
      ;;
    *) die "OWL_AGENT must be claude-code or codex, not ${AGENT}" ;;
  esac
  [[ -n "${AGENT_API_KEY}" ]] || warn "no LLM API key for ${AGENT}; the agent will have no model credential"
  split_host_port "${AGENT_BASE_URL}"
  AGENT_LLM_HOST="${SPLIT_HOST}"
  AGENT_LLM_PORT="${SPLIT_PORT}"
}

# Split a base URL into SPLIT_HOST and SPLIT_PORT.
#
# The port matters: a plain http:// in-cluster endpoint needs its real
# port in the provider's endpoint grant, not a hardcoded 443, or every
# call is network-policy denied -- silently.
split_host_port() {
  local url="${1:-}"
  SPLIT_HOST="${url#*://}"; SPLIT_HOST="${SPLIT_HOST%%/*}"
  if [[ "${SPLIT_HOST}" == *:* ]]; then
    SPLIT_PORT="${SPLIT_HOST##*:}"; SPLIT_HOST="${SPLIT_HOST%%:*}"
  elif [[ "${url}" == http://* ]]; then
    SPLIT_PORT=80
  else
    SPLIT_PORT=443
  fi
}

# Import the agent's LLM provider profile and create the provider.
#
# This is a SEPARATE provider from the human's OWL token: one says which
# model the sandbox may talk to, the other whose authority it carries into
# the scene. Different questions, different blast radius, two providers.
create_agent_provider() {
  local workspace="$1"
  local rendered; rendered="$(mktemp)"
  render_profile "${OWL_ROOT}/providers/${AGENT_PROFILE}" "${rendered}" \
    "${AGENT_LLM_HOST}" "${AGENT_LLM_PORT}"
  openshell provider profile import -f "${rendered}" --workspace "${workspace}" || true
  openshell provider create \
    --name owl-llm \
    --type "${AGENT_PROFILE_ID}" \
    --credential "api_key=${AGENT_API_KEY}" \
    --workspace "${workspace}" || true
  rm -f "${rendered}"
}

# Substitute every placeholder a provider profile can carry.
#
# One helper rather than a sed in each caller: a profile that keeps a
# literal <realm> or <namespace> is refused by the gateway at best, and at
# worst points a token endpoint at a realm that does not exist.
render_profile() {
  local src="$1" dest="$2" llm_host="${3:-}" llm_port="${4:-}"
  sed -e "s|<keycloak-host>|${KEYCLOAK_HOST:-}|g" \
      -e "s|<realm>|${KEYCLOAK_REALM}|g" \
      -e "s|<namespace>|${OPENSHELL_NAMESPACE}|g" \
      -e "s|<llm-host>|${llm_host}|g" \
      -e "s|<llm-port>|${llm_port}|g" \
      "${src}" > "${dest}"
  if grep -qE "<(keycloak-host|realm|namespace|llm-host|llm-port)>" "${dest}"; then
    warn "unsubstituted placeholder left in $(basename "${src}"):"
    grep -nE "<(keycloak-host|realm|namespace|llm-host|llm-port)>" "${dest}" | sed 's/^/    /' >&2
  fi
}

# Render an MCP config for a sandbox.
#
# The bearer token is a literal placeholder here and is substituted inside
# the sandbox after the provider is attached, from the $OWL_ACCESS_TOKEN the
# provider injects. Upstream's pattern, and for its reasons: the real token
# is not known at creation time, and relaying it out of the sandbox and back
# has been observed to silently return empty.
render_mcp_config() {
  local out="$1"; shift
  local first=1
  {
    printf '{"mcpServers":{'
    for server in "$@"; do
      [[ ${first} -eq 1 ]] || printf ','
      first=0
      printf '"%s":{"type":"http","url":"http://%s.%s.svc.cluster.local:8000/mcp","headers":{"Authorization":"Bearer __OWL_ACCESS_TOKEN__"}}' \
        "${server#mcp-}" "${server}" "${OPENSHELL_NAMESPACE}"
    done
    printf '}}'
  } > "${out}"
}

# Substitute the real token into an uploaded MCP config, with retries.
#
# A `sandbox exec` immediately after `sandbox create` has been observed to
# silently no-op on a cold connection, and neither command has a --wait. So
# verify the substitution took rather than assuming it.
substitute_token() {
  local sandbox="$1" workspace="$2" path="$3"
  local remaining
  for attempt in 1 2 3; do
    openshell sandbox exec -n "${sandbox}" --workspace "${workspace}" -- \
      bash -c "sed -i 's|__OWL_ACCESS_TOKEN__|'\"\$OWL_ACCESS_TOKEN\"'|g' ${path}" || true
    remaining="$(openshell sandbox exec -n "${sandbox}" --workspace "${workspace}" -- \
      grep -o __OWL_ACCESS_TOKEN__ "${path}" 2>/dev/null || true)"
    [[ -z "${remaining}" ]] && return 0
    warn "token substitution did not take (attempt ${attempt}/3, the post-create cold-connection race) -- retrying"
    sleep 2
  done
  die "could not substitute the access token into ${path} on ${sandbox}"
}
