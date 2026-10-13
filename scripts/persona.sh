#!/usr/bin/env bash
# Run something as one of the scene's identities.
#
#   scripts/persona.sh list                     who exists, and who is logged in
#   scripts/persona.sh <persona> whoami         confirm this scope's identity
#   scripts/persona.sh <persona> shell          a shell in that persona's sandbox
#   scripts/persona.sh <persona> agent          run the agent in that sandbox
#   scripts/persona.sh <persona> run <cmd>      run a DEMO script inside the sandbox
#   scripts/persona.sh <persona> -- <command>   run anything LOCALLY, in that scope
#   scripts/persona.sh <persona> export         print the exports, for `eval`
#
# `run` and `--` are not the same thing, and the difference is the whole
# point of the admin sandbox:
#
#   persona.sh admin -- scripts/clock.sh state        runs on YOUR laptop
#   persona.sh admin run scripts/clock.sh state       runs IN the sandbox
#
# The demo-time scripts (clock, switch, demo-approve, audit) reach the
# scenario player over a cluster-internal Service and authenticate with
# OWL_ADMIN_TOKEN, which exists only inside the admin sandbox -- step 10
# puts it there and nowhere else. Run them locally and they die at
# "OWL_ADMIN_TOKEN is not set", which is lib-owl.sh telling you to use
# `run`. Use `--` for things that genuinely belong on the laptop: the
# gateway login, owl-env, and switch-ddil.sh.
#
# WHY THIS EXISTS
#
# The OpenShell CLI holds one login per config directory, so the scene's
# identities each need their own XDG_CONFIG_HOME/XDG_STATE_HOME. In a human
# terminal you export those once and forget them. Two situations break that:
#
#   - Several sessions running in parallel, one per character, following the
#     demo's timing. Each needs its own scope, and a session that forgets
#     silently shares -- and clobbers -- another's login.
#   - An agent driving the demo, whose shell state does NOT survive between
#     commands. There is no "once" to export in.
#
# So the scope is applied per invocation rather than per terminal. Every
# command below carries it, which makes forgetting impossible rather than
# merely discouraged.
#
# Parallel sessions: one and only one should drive the clock (the `admin`
# persona). The scenario clock is global -- that is the point, everyone is
# watching the same time -- but two sessions setting it will fight.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

# persona : workspace : sandbox : what it is
PERSONAS=(
  "admin:owl-admin:owl-admin:drives the clock, the switches and the after-action review"
  "amaya:amaya:amaya-tf1:J2 officer, TF-1 -- runs the STAFF agent"
  "bruno:bruno:bruno-tf1:commander, TF-1 -- signs orders, requests fires"
  "sentinel:sentinel:sentinel-tf1:the watch loop"
)

# celia and diego decide from the console, which authenticates against
# Keycloak directly and never touches OpenShell. They hold no workspace,
# no sandbox and no openshell-user role, so they have no scope here.
CONSOLE_ONLY="celia diego"

# Resolved ONCE, before anything mutates XDG_STATE_HOME. Computing it
# later would derive the root from the scope just applied and nest it
# inside itself -- which is exactly what the first version did.
PERSONA_ROOT="${OWL_PERSONA_ROOT:-${XDG_STATE_HOME:-${HOME}/.local/state}/abds-owl}"

persona_field() {
  local want="$1" index="$2" entry
  for entry in "${PERSONAS[@]}"; do
    IFS=: read -r name workspace sandbox what <<<"${entry}"
    if [[ "${name}" == "${want}" ]]; then
      case "${index}" in
        workspace) printf '%s' "${workspace}" ;;
        sandbox)   printf '%s' "${sandbox}" ;;
        what)      printf '%s' "${what}" ;;
      esac
      return 0
    fi
  done
  return 1
}

persona_scope() {
  local persona="$1"
  printf 'export XDG_CONFIG_HOME=%s/oc-%s/config\n' "${PERSONA_ROOT}" "${persona}"
  printf 'export XDG_STATE_HOME=%s/oc-%s/state\n' "${PERSONA_ROOT}" "${persona}"
  printf 'export OWL_WORKSPACE=%s\n' "$(persona_field "${persona}" workspace)"
  printf 'export OWL_SANDBOX=%s\n' "$(persona_field "${persona}" sandbox)"
}

apply_scope() {
  local persona="$1"
  export XDG_CONFIG_HOME="${PERSONA_ROOT}/oc-${persona}/config"
  export XDG_STATE_HOME="${PERSONA_ROOT}/oc-${persona}/state"
  export OWL_WORKSPACE OWL_SANDBOX
  OWL_WORKSPACE="$(persona_field "${persona}" workspace)"
  OWL_SANDBOX="$(persona_field "${persona}" sandbox)"
  mkdir -p "${XDG_CONFIG_HOME}" "${XDG_STATE_HOME}"
}

cmd_list() {
  # Deliberately does NOT require openshell: listing who exists is useful
  # before the CLI is installed, and a missing login is information, not
  # a failure.
  local have_cli=0
  command -v openshell >/dev/null 2>&1 && have_cli=1
  printf '%-10s %-12s %-14s %s\n' PERSONA WORKSPACE SANDBOX 'LOGGED IN AS'
  local entry
  for entry in "${PERSONAS[@]}"; do
    IFS=: read -r name workspace sandbox _ <<<"${entry}"
    local who=""
    if [[ "${have_cli}" -eq 1 ]]; then
      # `|| who=""` is load-bearing under lib-owl.sh's `set -euo pipefail`.
      # A persona that is not logged in makes `openshell whoami` fail, and
      # pipefail hands that status to the assignment, which `set -e` then
      # treats as fatal -- so `list` printed its header and exited. Not
      # logged in is the normal state before step 03 and the main thing
      # this command is for.
      who="$(
        apply_scope "${name}" 2>/dev/null
        openshell whoami 2>/dev/null | sed -n 's/^ *Name: *//p' | head -1
      )" || who=""
    else
      who="(openshell not on PATH)"
    fi
    printf '%-10s %-12s %-14s %s\n' \
      "${name}" "${workspace}" "${sandbox}" "${who:-<not logged in>}"
  done
  printf '\nconsole only (no OpenShell scope): %s\n' "${CONSOLE_ONLY}"
  printf 'Log everyone in with:   scripts/headless-login.sh        (no browser needed)\n'
  printf 'Or one by hand:        scripts/persona.sh <persona> -- scripts/03-connect-gateway.sh\n'
}

PERSONA="${1:-list}"
if [[ "${PERSONA}" == "list" || "${PERSONA}" == "--help" ]]; then
  cmd_list
  exit 0
fi
shift || true

if [[ " ${CONSOLE_ONLY} " == *" ${PERSONA} "* ]]; then
  die "${PERSONA} works from the console, not a sandbox: they hold no openshell-user role.
  Sign in at the console as ${PERSONA}/${PERSONA} instead."
fi
persona_field "${PERSONA}" workspace >/dev/null \
  || die "unknown persona ${PERSONA}. Try: scripts/persona.sh list"

apply_scope "${PERSONA}"

case "${1:-whoami}" in
  export)
    # For a human terminal that wants the scope once:
    #   eval "$(scripts/persona.sh amaya export)"
    persona_scope "${PERSONA}"
    ;;

  whoami)
    need openshell
    say "${PERSONA} -- $(persona_field "${PERSONA}" what)"
    printf '  scope     %s\n' "${XDG_CONFIG_HOME}"
    printf '  workspace %s\n' "${OWL_WORKSPACE}"
    printf '  sandbox   %s\n' "${OWL_SANDBOX}"
    # Upstream's lesson, worth repeating: confirm the identity before
    # acting, because a stale or shared login looks identical until it
    # does the wrong thing under someone else's name.
    openshell whoami 2>/dev/null \
      || warn "not logged in. Run: scripts/persona.sh ${PERSONA} -- scripts/03-connect-gateway.sh"
    ;;

  shell)
    need openshell
    exec openshell sandbox exec -n "${OWL_SANDBOX}" --workspace "${OWL_WORKSPACE}" -- bash
    ;;

  agent)
    need openshell
    # resolve_agent picks the harness and its endpoint; agent_env turns
    # that into --env flags. Without them the harness targets its
    # vendor's public endpoint, which the sandbox policy does not allow,
    # and the agent simply hangs -- no error, just silence until it gives
    # up. The credential arrives separately, from the attached provider.
    resolve_agent plain
    agent_env
    [[ "${AGENT_RECIPE}" == "codex" ]] && binary=codex || binary=claude

    # THE AGENT HAS NO TOOLS WITHOUT THIS.
    #
    # scripts/05 uploads the MCP config to /sandbox/.claude/mcp-servers.json,
    # and Claude Code does not read that path: its own config is
    # ~/.claude.json (present in the sandbox, and carrying no mcpServers),
    # or a project .mcp.json (absent), or an explicit --mcp-config.
    #
    # So every human persona has been running an agent with no servers
    # connected. Asked to call one it answers "the six MCP servers in my
    # instructions aren't connected here" -- and worse, sometimes guesses
    # tool names off the standing orders in AGENTS.md instead, which reads
    # like a model being unhelpful rather than a harness being
    # misconfigured. SENTINEL was never affected: its runner passes the
    # flag (crates/owl-sentinel-runner/src/main.rs).
    #
    # --strict-mcp-config: use ONLY this file. Without it Claude Code also
    # merges whatever it finds in its own config, so a stray server in a
    # developer's ~/.claude.json would silently widen the tool surface of
    # an identity whose whole point is a narrow one.
    #
    # --allowed-tools as well, or the tools load and are then refused:
    # Claude Code's permission prompt has nobody to answer it under -p,
    # so the model reports "the permission request to use
    # mcp__fusion__get_tracks was denied" -- which reads like the server
    # refusing and is not. SENTINEL's runner has always passed it.
    #
    # The six are the servers scripts/05 renders into the config. They
    # are listed here rather than read from the sandbox because
    # --allowed-tools is an argument, not something the sandbox can
    # supply, and because an identity's tool surface is worth stating
    # where a reader can see it.
    MCP_ARGS=()
    if [[ "${AGENT_RECIPE}" != "codex" ]]; then
      MCP_ARGS=(
        --mcp-config /sandbox/.claude/mcp-servers.json
        --strict-mcp-config
        --allowed-tools "$(mcp_allowed_tools mcp-fusion mcp-j2-intel mcp-j3-ops \
                                             mcp-j4-logistics mcp-maneuver mcp-fires)"
      )
    fi
    shift
    say "${PERSONA}'s agent (${binary}) in ${OWL_SANDBOX} against ${AGENT_BASE_URL:-the vendor default}"
    # With a prompt, run it once and exit; without, open a session.
    #
    # The one-shot form is what makes `leak_attempt` and `overreach`
    # runnable without a human at a keyboard. Both switches are "ask her
    # agent to do something it must not be able to do", and a switch that
    # can only be demonstrated by typing is one nobody re-tests.
    if [[ $# -gt 0 ]]; then
      exec openshell sandbox exec -n "${OWL_SANDBOX}" --workspace "${OWL_WORKSPACE}" \
        --no-login-shell "${AGENT_ENV[@]}" -- "${binary}" \
        "${MCP_ARGS[@]}" -p "$*"
    fi
    exec openshell sandbox exec -n "${OWL_SANDBOX}" --workspace "${OWL_WORKSPACE}" \
      "${AGENT_ENV[@]}" -- "${binary}" "${MCP_ARGS[@]}"
    ;;

  run)
    shift
    [[ $# -gt 0 ]] || die "nothing to run after 'run'"
    need openshell
    # Paths are relative to /sandbox/owl, which is where step 10 puts the
    # scripts and the .env holding OWL_PLAYER_URL and OWL_ADMIN_TOKEN.
    # `source .env` rather than passing them per-exec: a sandbox exec gets
    # a fresh shell every time, so there is no session to export into --
    # the same reason this script applies the XDG scope per invocation.
    #
    # printf %q quotes each argument for the remote bash, so a switch name
    # or a time like 05:33Z survives the trip intact.
    exec openshell sandbox exec -n "${OWL_SANDBOX}" --workspace "${OWL_WORKSPACE}" -- \
      bash -lc "cd /sandbox/owl && source .env && $(printf '%q ' "$@")"
    ;;

  --)
    shift
    [[ $# -gt 0 ]] || die "nothing to run after --"
    exec "$@"
    ;;

  *)
    die "usage: scripts/persona.sh ${PERSONA} {whoami|shell|agent|run <cmd>|export|-- <command>}
  run <cmd>     inside ${OWL_SANDBOX}, where the demo scripts and the admin token are
  -- <command>  on this laptop, in ${PERSONA}'s XDG scope"
    ;;
esac
