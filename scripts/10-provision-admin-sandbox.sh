#!/usr/bin/env bash
# The operator's sandbox: where the demo is actually driven from.
#
#   scripts/10-provision-admin-sandbox.sh
#
# Everything that runs the scene -- the clock, the switches, the fire
# approval, the after-action review -- happens here, over the scenario
# player's in-cluster Service and the MCP servers' own Services. No `oc`
# at demo time, which is the point: the GPUI app drives this sandbox
# through `openshell exec`, and a laptop needs no cluster credentials.
#
# Setup is a different matter. THIS script uses `oc` once, to read the
# player's admin token out of its Secret, because that is admin work done
# before the demo starts.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm openshell
require_env KEYCLOAK_HOST

WORKSPACE="${OWL_ADMIN_WORKSPACE:-owl-admin}"
SANDBOX="${OWL_ADMIN_SANDBOX:-owl-admin}"

say "Reading the scenario player's admin token"
ADMIN_TOKEN="$(oc -n "${OPENSHELL_NAMESPACE}" get secret owl-player-admin \
  -o jsonpath='{.data.admin-token}' 2>/dev/null | base64 -d)" \
  || die "could not read the player admin token; run scripts/04-deploy-owl.sh first"
[[ -n "${ADMIN_TOKEN}" ]] || die "the player admin token is empty"

PLAYER_URL="http://owl-scenario-player.${OPENSHELL_NAMESPACE}.svc.cluster.local:8090"

say "Workspace ${WORKSPACE}"
openshell workspace create --name "${WORKSPACE}" 2>/dev/null || true

POLICY="$(owl_tmpfile yaml policy)"
helm template owl-admin "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OPENSHELL_NAMESPACE}" \
  --set role=admin \
  --set "agent=${OWL_AGENT:-claude-code}" \
  --set "llmHost=${OWL_LLM_HOST}" \
  --set "keycloakHost=${KEYCLOAK_HOST}" > "${POLICY}"

say "Sandbox policy: the player, Keycloak and all six MCP servers"
grep -E '^  allow_' "${POLICY}" | sed 's/^/    /'

say "Creating sandbox ${SANDBOX}"
CREATE_ARGS=(
  --name "${SANDBOX}"
  --policy "${POLICY}"
  --workspace "${WORKSPACE}"
)
[[ -z "${STAFF_IMAGE:-}" ]] || CREATE_ARGS+=(--from "${STAFF_IMAGE}")
openshell sandbox create "${CREATE_ARGS[@]}" --detach || true

say "Uploading the demo scripts"
openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" -- \
  mkdir -p /sandbox/owl/scripts
# `openshell sandbox upload <NAME> <LOCAL_PATH> [DEST]`, and DEST is a
# DIRECTORY -- the file keeps its own basename inside it.
#
# Two ways to get this wrong, both of which happened. There is no
# `sandbox cp`; and upload does not take a `sandbox:/path` destination --
# given one it reports "local path does not exist: owl-admin:/sandbox/..."
# because it is reading that argument as the local file. Naming the file
# in DEST is the subtler one: it silently produced
# /sandbox/owl/scripts/clock.sh/clock.sh, a directory where the script
# should be, and the first thing to notice was `bash: scripts/clock.sh:
# Is a directory` at demo time.
#
# Re-uploading into a tree from a previous run would nest further, so
# clear it first and make this re-runnable.
openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" -- \
  rm -rf /sandbox/owl/scripts
openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" -- \
  mkdir -p /sandbox/owl/scripts
for script in lib-owl.sh clock.sh switch.sh switch-ddil.sh demo-approve.sh audit.sh; do
  openshell sandbox upload "${SANDBOX}" "${OWL_ROOT}/scripts/${script}" \
    /sandbox/owl/scripts --workspace "${WORKSPACE}" \
    || die "could not upload ${script} to ${SANDBOX}"
done

# The scripts need two values and a marker that they are inside the admin
# sandbox. Written to a file the shell sources, rather than passed on every
# exec, so the GPUI app can run a bare `scripts/clock.sh start`.
say "Writing the sandbox environment"
# Named exactly `.env`, in a directory of its own, because upload keeps
# the local basename and DEST is a directory.
ENVDIR="${OWL_TMPROOT}/admin-env"; mkdir -p "${ENVDIR}"
ENVFILE="${ENVDIR}/.env"
cat > "${ENVFILE}" <<EOF
# Written by scripts/10-provision-admin-sandbox.sh. Sourced by the demo
# scripts, which run here rather than on a laptop: the scenario player has
# no Route, and reaching it from inside the cluster is what removes the
# need for \`oc\`.
export OWL_ADMIN_TOKEN='${ADMIN_TOKEN}'
export OWL_PLAYER_URL='${PLAYER_URL}'
export OPENSHELL_NAMESPACE='${OPENSHELL_NAMESPACE}'
export KEYCLOAK_HOST='${KEYCLOAK_HOST}'
export KEYCLOAK_REALM='${KEYCLOAK_REALM}'
export OWL_ROOT=/sandbox/owl
EOF
# DEST is the FILE here, not a directory to drop it in.
#
# Both behaviours exist and which one you get depends on the
# destination, which is why this is worth stating. Uploading to
# /sandbox/owl -- a directory, and by now a non-empty one -- fails:
#
#   tar: owl: Cannot open: File exists
#   ssh tar extract exited with status exit status: 2
#
# retried four times and then fatal. The scripts loop above survives the
# same shape only because it rm -rf's its destination first, which is not
# an option once scripts/ is in there. Naming the full path works and is
# what the file needs anyway.
#
# Not written with `exec ... cat > .env`: that would put OWL_ADMIN_TOKEN
# in a command line, where the supervisor's OCSF log records it.
#
# --no-git-ignore: upload applies .gitignore filtering by default, and a
# file called .env is exactly what a .gitignore excludes.
openshell sandbox upload "${SANDBOX}" "${ENVFILE}" /sandbox/owl/.env \
  --workspace "${WORKSPACE}" --no-git-ignore \
  || die "could not upload the sandbox environment; without it every
  demo-time script dies at 'OWL_ADMIN_TOKEN is not set'"
rm -f "${ENVFILE}"

cat <<EOF

======================================================================
The demo now runs from inside this sandbox, with no oc.
======================================================================

  openshell sandbox exec -n ${SANDBOX} --workspace ${WORKSPACE} -- \\
    bash -lc 'cd /sandbox/owl && source .env && scripts/clock.sh state'

Drive it with the same shape:
  scripts/clock.sh start | set 05:33Z | pause
  scripts/switch.sh injection on
  scripts/demo-approve.sh 06:10Z
  scripts/audit.sh denied

The GPUI app does exactly this over the OpenShell SDK, so a laptop needs
no cluster credentials at all.
EOF
