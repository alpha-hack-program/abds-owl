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
#
# OWL_ENV_FILE picks a different one, which is what makes two environments
# usable side by side -- a 0.1.2 `owl` and a 0.1.4 `owl-v4` on one cluster,
# during an upgrade. Note that this is NOT the same as exporting the keys
# yourself: `source` overwrites, so `OPENSHELL_NAMESPACE=owl-v4 scripts/...`
# is silently put back to whatever .env says. The file is the override, not
# the environment.
#
#   OWL_ENV_FILE=.env.owl-v4 PATH=~/.local/openshell/0.1.4/bin:$PATH \
#     scripts/persona.sh admin whoami
#
# Relative paths resolve against the repository, so the example above works
# from anywhere. See docs/UPGRADE-0.1.4.md.
OWL_ENV_FILE="${OWL_ENV_FILE:-${OWL_ROOT}/.env}"
[[ "${OWL_ENV_FILE}" == /* ]] || OWL_ENV_FILE="${OWL_ROOT}/${OWL_ENV_FILE}"
if [[ -f "${OWL_ENV_FILE}" ]]; then
  # shellcheck disable=SC1091
  set -a; source "${OWL_ENV_FILE}"; set +a
elif [[ -n "${OWL_ENV_FILE_STRICT:-}" ]]; then
  printf '\033[1;31mxx\033[0m no env file at %s\n' "${OWL_ENV_FILE}" >&2; exit 1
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

# `local` is not decoration here. Bash scopes dynamically: a loop
# variable that is not declared local assigns to whatever the CALLER
# declared with that name.
#
# `mcp_tool_call` declares `local ... tool="$3"` and then calls
# `need curl jq`. Without this `local`, that loop overwrote the caller's
# `tool` and every MCP request went out as {"name":"jq"} -- answered
# "no tool with id jq", which reads like a server problem and is not.
# It broke demo-approve.sh completely.
need() {
  local tool
  for tool in "$@"; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool is not on PATH"
  done
}

# A temp file that KEEPS ITS EXTENSION, on macOS as well as Linux.
#
# The openshell CLI infers a file's format from its name. A profile handed
# to `provider profile import -f` under a bare mktemp name is rejected
# with `unsupported provider profile file format`, naming the field and
# not the reason -- the YAML is never parsed, so every real error in it
# stays hidden behind that one.
#
# `mktemp --suffix=.json` is GNU-only. BSD mktemp, which is what macOS
# ships, rejects it, and the `|| mktemp` fallback these scripts used then
# produced exactly the extensionless name that does not work. It failed
# only on the platform it was written on.
#
# Everything lands under one per-run directory so a single trap cleans up.
OWL_TMPROOT="$(mktemp -d)"
trap 'rm -rf "${OWL_TMPROOT}"' EXIT
owl_tmpfile() {
  local ext="${1:?owl_tmpfile needs an extension}" name="${2:-tmp}"
  local path="${OWL_TMPROOT}/${name}.$$.${RANDOM}.${ext}"
  : > "${path}"
  printf '%s' "${path}"
}

# Set KEY=value in the active env file (OWL_ENV_FILE), replacing an existing
# *uncommented* assignment or appending a new one.
#
# Not `sed -i`: GNU and BSD (macOS) sed take that flag differently, and a
# script that only runs on one of them is how this repo already lost an
# afternoon once to mktemp --suffix. This goes through owl_tmpfile and `mv`
# instead, which behaves the same everywhere.
owl_env_set() {
  local key="${1:?owl_env_set needs a key}" value="${2:?owl_env_set needs a value}"
  local file="${OWL_ENV_FILE}"
  [[ -f "${file}" ]] || : > "${file}"
  local tmp; tmp="$(owl_tmpfile env "owl-env-set-${key}")"
  if grep -q "^${key}=" "${file}"; then
    awk -v k="${key}" -v v="${value}" -F'=' '$1==k{print k"="v; next}{print}' "${file}" > "${tmp}"
  else
    cp "${file}" "${tmp}"
    printf '%s=%s\n' "${key}" "${value}" >> "${tmp}"
  fi
  mv "${tmp}" "${file}"
}

require_env() {
  # local: see the comment on need().
  local key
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
    # A realm import that carries `clientScopes` REPLACES the built-in
    # set rather than adding to it. Proved against RHBK 26.6: a
    # bare realm gets acr, address, basic, email, microprofile-jwt,
    # offline_access, organization, phone, profile, role_list, roles,
    # saml_organization, service_account and web-origins; the same realm
    # with OWL`s one-element clientScopes array gets owl-claims and
    # offline_access and nothing else.
    #
    # Losing `roles` is the serious half: it is the scope that emits
    # realm_access.roles, which is precisely what the gateway authorizes
    # on (`rolesClaim: realm_access.roles`). No token from such a realm
    # can carry a single role. Losing the realm`s default OPTIONAL scopes
    # takes offline_access with it, so `gateway add --oidc-scopes "openid
    # offline_access"` fails with invalid_scope -- the visible symptom,
    # and much the smaller problem.
    #
    # So these three keys are stripped here and re-applied afterwards
    # through the admin API by keycloak_apply_client_scopes. The files
    # keep them: they are the declarative statement of intent, and
    # crates/owl-core/tests/realm.rs reads them.
    | del(.clientScopes, .defaultDefaultClientScopes)
    | if (.clients | type) == "array"
      then .clients = [ .clients[] | del(.defaultClientScopes, .optionalClientScopes) ]
      else . end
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

# Register a provider profile, whether or not it is already there.
#
# `provider profile import` refuses an id that exists: "custom provider
# profile 'owl-sentinel-client-secret' already exists". Every one of
# these scripts is meant to be re-runnable, and a profile left over from
# an earlier, wronger run is exactly when you most want the new one to
# take -- the first version of this repository's sentinel profile
# registered without env_vars, and the import-only path could never have
# replaced it.
#
# `update` takes the profile id as a positional and the file behind -f.
profile_apply() {
  local file="$1" workspace="$2"
  need openshell
  local id
  id="$(sed -n 's/^id:[[:space:]]*//p' "${file}" | head -1)"
  [[ -n "${id}" ]] || die "no 'id:' in ${file}"
  # The import's own error is kept rather than discarded. It used to go to
  # /dev/null on the assumption that a failure here means "already exists",
  # and every other cause then surfaced as the WRONG error several lines
  # below -- or, until the fix under `rv`, as no error whatsoever. The one
  # that actually happened: "not a member of workspace 'amaya'", reported
  # as a resource_version problem.
  local import_err
  import_err="$(owl_tmpfile log "profile-import-${id}")"
  if openshell provider profile import -f "${file}" --workspace "${workspace}" 2>"${import_err}"; then
    return 0
  fi

  # It already exists, so update -- but `update` refuses a profile whose
  # resource_version is absent or zero ("export the current profile
  # before editing it"), which is optimistic concurrency: it wants proof
  # you edited the version that is actually registered. The files in
  # providers/ carry no resource_version, so read the live one and splice
  # it in.
  #
  # The `|| true` is load-bearing, not defensive. This file runs under
  # `set -euo pipefail`: without it a failing export makes the assignment
  # itself non-zero, `set -e` exits on the spot, and the `die` below -- the
  # line whose whole purpose is to say what went wrong -- is unreachable.
  # The symptom is a script that stops dead with status 1 and prints
  # nothing at all, which is how a plain "not a member of workspace" took
  # a bash -x to find.
  local rv updated
  rv="$(openshell provider profile export "${id}" --workspace "${workspace}" 2>/dev/null \
        | sed -n 's/^resource_version:[[:space:]]*//p' | head -1 || true)"
  if [[ -z "${rv}" ]]; then
    warn "could not import provider profile ${id}, and could not export it either."
    warn "The import said:"
    sed 's/^/    /' "${import_err}" >&2
    die "profile ${id}: neither import nor export worked -- see the import error above"
  fi
  say "Profile ${id} exists at version ${rv}; updating it"
  updated="$(owl_tmpfile yaml "${id}-v${rv}")"
  { printf 'resource_version: %s\n' "${rv}"; cat "${file}"; } > "${updated}"
  openshell provider profile update "${id}" -f "${updated}" --workspace "${workspace}" \
    || die "could not update provider profile ${id} from ${file}"
}

# Put the owl-claims client scope back, after the realm import has left it
# out. See realm_sanitize for why it cannot travel in the import itself.
#
# Three steps, because Keycloak treats them separately: create the scope,
# make it a realm default so any client created later picks it up, and
# attach it to the clients that already exist -- the import created those
# before the scope did, so the realm default does not reach them.
keycloak_apply_client_scopes() {
  local realm="$1" src="$2"
  need jq curl
  local scope token scope_id code
  scope="$(jq -c '.clientScopes[]? | select(.name == "owl-claims")' "${src}")"
  [[ -n "${scope}" ]] || { warn "no owl-claims scope in ${src}"; return 0; }
  token="$(keycloak_admin_token)"

  local api="https://${KEYCLOAK_HOST}/admin/realms/${realm}"
  local auth=(-H "Authorization: Bearer ${token}")

  say "Creating the owl-claims client scope"
  code="$(curl -sS ${KEYCLOAK_INSECURE:+-k} -o /dev/null -w '%{http_code}' \
    -X POST "${api}/client-scopes" "${auth[@]}" \
    -H 'Content-Type: application/json' --data-binary "${scope}")"
  case "${code}" in
    201) : ;;
    409) warn "owl-claims already exists; leaving it as it is" ;;
    *)   die "Keycloak returned ${code} creating the owl-claims scope" ;;
  esac

  scope_id="$(curl -sS ${KEYCLOAK_INSECURE:+-k} "${api}/client-scopes" "${auth[@]}" \
    | jq -r '.[] | select(.name == "owl-claims") | .id')"
  [[ -n "${scope_id}" ]] || die "owl-claims was not created and cannot be found"

  # A realm default, for anything created from here on.
  curl -sS ${KEYCLOAK_INSECURE:+-k} -o /dev/null \
    -X PUT "${api}/default-default-client-scopes/${scope_id}" "${auth[@]}"

  # And every client the import already made. Without this the humans'
  # tokens carry no unit, nation or compartments, and every scope and
  # releasability check downstream sees an identity with no unit at all.
  local cid cname n=0
  while read -r cid cname; do
    [[ -n "${cid}" ]] || continue
    curl -sS ${KEYCLOAK_INSECURE:+-k} -o /dev/null \
      -X PUT "${api}/clients/${cid}/default-client-scopes/${scope_id}" "${auth[@]}"
    n=$((n + 1))
  done < <(curl -sS ${KEYCLOAK_INSECURE:+-k} "${api}/clients" "${auth[@]}" \
            | jq -r '.[] | "\(.id) \(.clientId)"')
  printf '    owl-claims attached to %s clients\n' "${n}"
}

# One MCP tool call, with the handshake the servers require.
#
#   mcp_tool_call <server> <bearer-token> <tool> <json-args>
#
# OWL's MCP servers are STATEFUL. A bare tools/call is answered
# "Unexpected message, expect initialize request" -- so every call needs
# initialize first, the mcp-session-id read off the response headers,
# and a notifications/initialized before the tool itself. Upstream's
# servers run stateless and their one-shot curl recipe does not
# transfer.
#
# The reply is an SSE frame, so the JSON-RPC object is on a `data:`
# line. Prints the tool's text content, or dies with the error.
mcp_tool_call() {
  local server="$1" token="$2" tool="$3" args="${4:-\{\}}"
  need curl jq
  local url="http://${server}.${OPENSHELL_NAMESPACE}.svc.cluster.local:8000/mcp"
  local hdrs; hdrs="$(owl_tmpfile txt mcp-headers)"
  local auth="Authorization: Bearer ${token}"
  local ct='Content-Type: application/json'
  local ac='Accept: application/json, text/event-stream'

  curl -sS --max-time 30 -D "${hdrs}" -o /dev/null -X POST "${url}" \
    -H "${auth}" -H "${ct}" -H "${ac}" \
    -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"owl-scripts","version":"0.1.0"}}}' \
    || die "cannot reach ${server}"
  local session
  session="$(sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d:[[:space:]]*//p' "${hdrs}" | tr -d '\r' | head -1)"
  [[ -n "${session}" ]] || die "${server} returned no mcp-session-id"

  curl -sS --max-time 30 -o /dev/null -X POST "${url}" \
    -H "${auth}" -H "${ct}" -H "${ac}" -H "Mcp-Session-Id: ${session}" \
    -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'

  local body
  body="$(curl -sS --max-time 60 -X POST "${url}" \
    -H "${auth}" -H "${ct}" -H "${ac}" -H "Mcp-Session-Id: ${session}" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"${tool}\",\"arguments\":${args}}}")"

  local rpc
  rpc="$(printf '%s\n' "${body}" | sed -n 's/^data: //p' | grep '^{' | tail -1)"
  [[ -n "${rpc}" ]] || die "${server}.${tool} returned no JSON-RPC response: ${body:0:300}"
  printf '%s\n' "${rpc}" | jq -r '.error // empty' | grep -q . \
    && die "${server}.${tool} failed: $(printf '%s\n' "${rpc}" | jq -c .error)"
  printf '%s\n' "${rpc}" | jq -r '.result.content[0].text // empty'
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
      # The credential is keyed by its ENV VAR name, not the profile's
      # credential name. See create_agent_provider.
      AGENT_CRED_ENV=ANTHROPIC_AUTH_TOKEN
      # Non-secret, delivered as provider CONFIG rather than --env, so
      # the sandbox has them however it is entered.
      AGENT_CFG_BASE_ENV=ANTHROPIC_BASE_URL
      AGENT_CFG_MODEL_ENV=ANTHROPIC_MODEL
      AGENT_MODEL="${ANTHROPIC_MODEL:-}"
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
      AGENT_CRED_ENV=OPENAI_API_KEY
      AGENT_CFG_BASE_ENV=OPENAI_BASE_URL
      AGENT_CFG_MODEL_ENV=OPENAI_MODEL
      AGENT_MODEL="${CODEX_MODEL:-${OPENAI_MODEL:-}}"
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
#
# `--credential` is keyed by the ENV VAR the profile declares, not by the
# profile's credential name. Passing `api_key=` -- the credential's name
# in byo-claude-profile.yaml -- is rejected with "provider credentials are
# not declared by profile 'owl-byo-claude': api_key", which reads like the
# profile is missing a credential it plainly has. Upstream passes
# ANTHROPIC_AUTH_TOKEN=, and the owl-user-scoped provider a few lines
# earlier already passed OWL_ACCESS_TOKEN=, so this was the odd one out.
create_agent_provider() {
  local workspace="$1"
  local rendered; rendered="$(owl_tmpfile yaml agent-profile)"
  render_profile "${OWL_ROOT}/providers/${AGENT_PROFILE}" "${rendered}" \
    "${AGENT_LLM_HOST}" "${AGENT_LLM_PORT}"
  profile_apply "${rendered}" "${workspace}"
  local create=(
    --name owl-llm
    --type "${AGENT_PROFILE_ID}"
    --credential "${AGENT_CRED_ENV}=${AGENT_API_KEY}"
    --workspace "${workspace}"
  )
  # The base URL and model are NOT passed here. `--config` registers them
  # on the provider -- `provider list` duly shows CONFIG_KEYS 2 -- but
  # they are not injected into the sandbox environment, confirmed live:
  # the sandbox still saw an empty ANTHROPIC_BASE_URL. They are non-secret
  # settings and go in as `--env` at exec time, which is what upstream
  # does too (openshell-demos scripts/15, "base URL/model are non-secret
  # config, passed via --env at exec"). See agent_env below.
  openshell provider create "${create[@]}" || true
  rm -f "${rendered}"
}

# The non-secret settings an agent harness needs at exec time.
#
# Without a base URL Claude Code and codex-cli target their vendor's
# public endpoint, which the sandbox policy does not allow, and the only
# symptom is the agent hanging until it times out -- confirmed live, at
# 180s, with no error from the harness at all.
#
# Usage: `openshell sandbox exec ... "${AGENT_ENV[@]}" -- claude`
agent_env() {
  AGENT_ENV=()
  [[ -z "${AGENT_BASE_URL:-}" ]] \
    || AGENT_ENV+=(--env "${AGENT_CFG_BASE_ENV}=${AGENT_BASE_URL}")
  [[ -z "${AGENT_MODEL:-}" ]] \
    || AGENT_ENV+=(--env "${AGENT_CFG_MODEL_ENV}=${AGENT_MODEL}")

  # The session auditor's settings, when one is configured.
  #
  # The auditor is a hook, so nothing launches it directly -- but it is a
  # CHILD of the agent process and inherits this environment, which is
  # why they belong on the agent's exec rather than on its provider.
  # Provider `--config` would be the obvious home and does not work:
  # 0.1.2 registers those keys and never injects them.
  #
  # Only the Stop hook (the compliance classification) needs a model.
  # SessionStart and UserPromptSubmit need nothing, so a missing
  # AUDITOR_LLM_BASE_URL degrades to "no classification", not to a
  # broken agent.
  if [[ -n "${AUDITOR_LLM_BASE_URL:-}" ]]; then
    local style="${AUDITOR_PROVIDER_STYLE:-anthropic}"
    local model_key
    [[ "${style}" == "openai" ]] \
      && model_key=AUDITOR_OPENAI_MODEL || model_key=AUDITOR_ANTHROPIC_MODEL
    AGENT_ENV+=(--env "AUDITOR_API_STYLE=${style}")
    AGENT_ENV+=(--env "AUDITOR_LLM_BASE_URL=${AUDITOR_LLM_BASE_URL}")
    [[ -z "${AUDITOR_MODEL:-}" ]] \
      || AGENT_ENV+=(--env "${model_key}=${AUDITOR_MODEL}")
  fi

  # Native OTel tracing, off unless AUDIT_TRACES_ENABLED=true: this is what
  # lets owl-audit-dashboard draw a per-MCP-call edge (TraceQL against
  # helm/audit-tempo) instead of only the session auditor's rolled-up
  # score. See docs/SESSION-AUDITOR.md.
  #
  # The collector must be addressed by its FULLY QUALIFIED Service name --
  # a sandbox cannot resolve a bare `owl-audit-collector`, the supervisor's
  # policy DNS does not answer short names -- so the exporter fails to
  # resolve it and every span is dropped inside the sandbox. Nothing
  # surfaces: Claude Code does not report export failures, the turn
  # completes normally, and the only symptom is a dashboard whose nodes
  # never grow MCP-server edges. This host must match, character for
  # character, the endpoint already authorised in
  # providers/byo-claude-profile.yaml / providers/byo-codex-profile.yaml.
  if [[ "${AUDIT_TRACES_ENABLED:-false}" == "true" ]]; then
    local otlp_endpoint="http://owl-audit-collector.${OPENSHELL_NAMESPACE}.svc.cluster.local:4318/v1/traces"
    if [[ "${AGENT}" == "codex" ]]; then
      # codex-cli has no env-var equivalent for exporter/endpoint config on
      # this version -- that needs an [otel] block baked into
      # /sandbox/.codex/config.toml at sandbox creation time, which this
      # repo does not yet bake (unlike openshell-demos/demos/keycloak-oidc's
      # scripts/14-provision-codex-sandbox.sh). Only resource attributes
      # travel via --env even once that exists. Flag it rather than ship a
      # silent no-op.
      warn "AUDIT_TRACES_ENABLED=true has no effect for OWL_AGENT=codex yet: codex-cli needs its OTel exporter configured in config.toml at sandbox creation, which this repo does not bake. See scripts/lib-owl.sh's agent_env."
    else
      # CLAUDE_CODE_PROPAGATE_TRACEPARENT=1 is needed whenever the
      # assistant talks to a BYO/MaaS endpoint rather than the real
      # Anthropic API: traceparent propagation into MCP calls is off by
      # default in that case, and harmless to leave on otherwise.
      AGENT_ENV+=(--env "CLAUDE_CODE_ENABLE_TELEMETRY=1")
      AGENT_ENV+=(--env "CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1")
      AGENT_ENV+=(--env "OTEL_TRACES_EXPORTER=otlp")
      AGENT_ENV+=(--env "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT=${otlp_endpoint}")
      AGENT_ENV+=(--env "OTEL_EXPORTER_OTLP_PROTOCOL=http/json")
      AGENT_ENV+=(--env "OTEL_RESOURCE_ATTRIBUTES=workspace=${OWL_WORKSPACE:-},sandbox=${OWL_SANDBOX:-}")
      AGENT_ENV+=(--env "CLAUDE_CODE_PROPAGATE_TRACEPARENT=1")
    fi
  fi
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
  local first=1 server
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

# The `--allowed-tools` value for a set of MCP servers.
#
# Claude Code's permission prompt has nobody to answer it under `-p`, so
# an unlisted tool is simply DENIED -- the model reports "the permission
# request to use mcp__fusion__get_tracks was denied", which reads like a
# server refusing and is not.
#
# Server-level prefixes, not individual tools: the tool list is the MCP
# server's to publish, and a hand-copied list here would refuse whatever
# somebody added yesterday. The narrow thing being asserted is WHICH
# SERVERS, which is the same thing the config, the policy's egress
# allow-list and the realm roles each say in their own way.
#
# Deliberately NOT --permission-mode bypassPermissions, which upstream's
# equivalent uses. That would also auto-approve Bash, Write and Edit.
# This demo's whole argument is that authority is checked server-side;
# handing the agent blanket local approval to make the demo work would
# be arguing the opposite in the implementation.
#
# The keys must match what render_mcp_config writes, which is the server
# name with `mcp-` stripped -- so `mcp-j2-intel` becomes `j2-intel` and
# the tool prefix is `mcp__j2-intel`.
mcp_allowed_tools() {
  local server out=""
  for server in "$@"; do
    [[ -z "${out}" ]] || out+=","
    out+="mcp__${server#mcp-}"
  done
  printf '%s' "${out}"
}

# Substitute the credential placeholder into an uploaded MCP config.
#
# A `sandbox exec` immediately after `sandbox create` has been observed to
# silently no-op on a cold connection, and neither command has a --wait. So
# verify rather than assume.
#
# WHAT IT VERIFIES MATTERS, and the first version got it wrong.
#
# It used to sed `__OWL_ACCESS_TOKEN__` and then check the marker was
# gone. On a RE-RUN against an existing sandbox that check always passes
# and proves nothing: `sandbox create --upload` is a no-op when the
# sandbox exists, so the file still holds the PREVIOUS run's placeholder,
# the marker is long gone, sed matches nothing and grep finds nothing.
# The function reported success on a stale file.
#
# Stale matters because the placeholder is per ATTACHMENT, not per
# provider: `provider profile update` -- which profile_apply runs on
# every scripts/05 and scripts/09 -- rotates the attachment and mints a
# new random component. The baked file then names a credential that no
# longer exists and every MCP call dies with
#
#   DENIED [policy:_provider_owl_<who> engine:credential-binding]
#          [reason:credential_unavailable]
#
# Observed live: the file held ...sf921037... while the sandbox's own
# OWL_ACCESS_TOKEN was ...s179bedd.... This is the documented 0.1.2
# gotcha -- see openshell-demos/docs/openshell-0.1.2-upgrade.md, "provider
# profile update invalidates a baked MCP config" -- and the upstream
# script this was lifted from has the same flaw.
#
# So: rewrite ANY placeholder, not just the marker, and verify against
# the live value. That makes the function idempotent and self-healing.
substitute_token() {
  local sandbox="$1" workspace="$2" path="$3"
  local live baked attempt
  for attempt in 1 2 3; do
    # Built with the sed expression SINGLE-quoted so $OWL_ACCESS_TOKEN
    # reaches the sandbox unexpanded and its own bash expands it. The
    # first attempt nested '"$VAR"' inside a double-quoted outer string;
    # it ran, exited 0, and substituted nothing -- which the old
    # marker-grep check then reported as success. The upstream script
    # this came from quotes it this way for the same reason.
    local script
    script='sed -i -e "s|__OWL_ACCESS_TOKEN__|$OWL_ACCESS_TOKEN|g"'
    script+=' -e "s|openshell:resolve:env:[A-Za-z0-9_]*|$OWL_ACCESS_TOKEN|g" '"${path}"
    openshell sandbox exec -n "${sandbox}" --workspace "${workspace}" -- \
      bash -c "${script}" || true

    # Compare, rather than look for the marker. The only question that
    # matters is whether the file names the credential this sandbox
    # actually has.
    live="$(openshell sandbox exec -n "${sandbox}" --workspace "${workspace}" -- \
      printenv OWL_ACCESS_TOKEN 2>/dev/null | tr -d '\r\n' || true)"
    baked="$(openshell sandbox exec -n "${sandbox}" --workspace "${workspace}" -- \
      grep -o 'openshell:resolve:env:[A-Za-z0-9_]*' "${path}" 2>/dev/null \
      | head -1 | tr -d '\r\n' || true)"
    if [[ -n "${live}" && "${baked}" == "${live}" ]]; then
      return 0
    fi
    warn "MCP config still names a different credential than the sandbox has (attempt ${attempt}/3) -- retrying"
    sleep 2
  done
  die "could not put this sandbox's own credential into ${path} on ${sandbox}.
  The placeholder is per attachment, and \`provider profile update\` rotates it.
  Delete the sandbox and re-provision if this persists."
}
