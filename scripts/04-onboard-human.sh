#!/usr/bin/env bash
# Onboard one human: an OpenShell workspace, a per-user provider holding
# their offline refresh token, and a sandbox.
#
# Usage: scripts/04-onboard-human.sh dana
#
# This is upstream's per-user credential pattern unchanged. A sandbox acts
# as the human who owns it, with exactly that human's realm roles -- which
# is why "the staff drafts, the commander decides" needs no enforcement in
# the agent harness at all.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc jq
require_env KEYCLOAK_HOST

USERNAME="${1:-}"
[[ -n "${USERNAME}" ]] || die "usage: $0 <username>   (dana, bob, alice, hq)"

PROFILE="$(mktemp)"; trap 'rm -f "${PROFILE}"' EXIT
sed -e "s|<keycloak-host>|${KEYCLOAK_HOST}|g" \
    -e "s|<namespace>|${OWL_NAMESPACE}|g" \
    "${OWL_ROOT}/providers/staff-user-refresh-profile.yaml" > "${PROFILE}"

say "Linting the provider profile"
osh provider profile lint -f "${PROFILE}" || warn "lint failed; check the profile schema for your OpenShell version"

say "Registering the provider profile"
osh provider profile create -f "${PROFILE}" || warn "profile may already exist"

say "Creating the provider for ${USERNAME} (a browser will open for the login)"
osh provider create "owl-${USERNAME}" \
  --profile owl-user-scoped \
  --user "${USERNAME}"

# A policy is set at sandbox creation, not afterwards: a sandbox that exists
# for even a moment with the default policy has had unrestricted egress.
POLICY="$(mktemp)"; trap 'rm -f "${PROFILE}" "${POLICY}"' EXIT
helm template "owl-${USERNAME}" "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OWL_NAMESPACE}" \
  --set recipe=staff \
  --set "llmHost=${OWL_LLM_HOST:-api.anthropic.com}" > "${POLICY}"

say "Creating the sandbox"
osh sandbox create "${USERNAME}-tf1" \
  --recipe claude-code \
  --provider "owl-${USERNAME}" \
  --policy "${POLICY}" \
  --wait

say "Installing the agent instructions"
osh sandbox cp "${OWL_ROOT}/agents/staff/CLAUDE.md" "${USERNAME}-tf1:/sandbox/CLAUDE.md"

say "Done. Open a shell with: openshell sandbox exec ${USERNAME}-tf1 --workspace ${OWL_WORKSPACE} -- bash"
