#!/usr/bin/env bash
# The operator's desktop app, in its three layers.
#
#   scripts/owl-app.sh build                     once, before a demo
#   scripts/owl-app.sh window amaya              the window
#   scripts/owl-app.sh serve  amaya              the router behind it, no window
#   scripts/owl-app.sh        amaya              the probe under both
#   scripts/owl-app.sh        amaya -- echo hi   stream one command
#
# TWO WINDOWS AT ONCE IS THE POINT. Each process picks its own loopback
# port and resolves its own XDG scope, so Amaya drafting beside Bruno
# signing is two terminals and no configuration:
#
#   scripts/owl-app.sh window amaya
#   scripts/owl-app.sh window bruno
#
# Run `build` first or each of them costs six seconds of cargo deciding
# it has nothing to do.
#
# THE LAYERS, bottom up. Each one stays after the one above it works,
# because each is the diagnostic for the next:
#
#   owl-app-core    connect, enumerate, stream an exec
#   owl-app-probe   prints what it found -- "does the gateway agree?"
#   owl-app-router  axum on 127.0.0.1, an EPHEMERAL port, serving
#                   owl-console's page and its API -- "is the thing
#                   behind the window answering?" The port is in the
#                   first log line; `curl -s localhost:<port>/api/me`.
#                   Pin it with OWL_APP_BIND=127.0.0.1:8765 if you want
#                   a fixed one.
#   owl-app-shell   Tauri: a window pointed at that URL, and nothing else
#
# When the window is blank, go down a layer. That ordering is why the
# probe exists at all; see apps/owl-app-probe/src/main.rs.
#
# Run it DIRECTLY, not through `scripts/persona.sh`. The app resolves
# each persona's XDG scope itself, from a value rather than from the
# environment, because one window is several identities at once --
# wrapping it in a scope that has already been applied would nest one
# inside the other.
#
# .env is loaded for:
#   ANTHROPIC_BASE_URL / ANTHROPIC_MODEL  without a base URL the harness
#     targets its vendor's public endpoint, which the sandbox network
#     policy denies, and the only symptom is a 180s hang with no error
#   CLUSTER_APPS_DOMAIN                   where the audit dashboard's
#     Route is. It is the one thing the app fetches from the laptop;
#     everything else goes through the sandbox, because the six mcp-*
#     Services are ClusterIP and have no Route at all
#   OPENSHELL_NAMESPACE                   which namespace those
#     Services are in, as seen from inside the sandbox
#   AUDIT_TRACES_ENABLED                  turns on the same native OTel
#     tracing env scripts/persona.sh's agent_env would set -- without
#     this, a turn run from the window never shows up in
#     owl-audit-dashboard's MCP-server graph, with no error anywhere.
#     See AgentSettings::otel_environment in apps/owl-app-core.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

# cargo is needed only to build, and checked where it is: a machine running
# the release binaries has none.

# Routes mcp::call -- the manual tool-call panel (list_fire_requests,
# sign_order, ...) -- through the shared MCP Gateway instead of the six
# direct Services. See apps/owl-app-router/src/mcp.rs's mcp_url. The AI
# agent's own turns (agent.rs) are gateway-routed separately, via the
# sandbox's own uploaded mcp-servers.json (scripts/05-onboard-human.sh),
# not this variable. `cargo run` inherits this from the shell, same as
# every other OWL_*/ANTHROPIC_* var lib-owl.sh's `.env` sourcing already
# exports; no --env flag needed.
export OWL_MCP_GATEWAY_URL="https://${MCP_GATEWAY_PUBLIC_HOST:-owl-mcp.$(apps_domain)}"

usage() {
  die "usage:
  $0 build                     compile all three, once, for an instant start
  $0 window <persona>          open the window
  $0 serve  <persona>          the router only, on a loopback port it prints
  $0 <persona> [-- <cmd>...]   the probe

  personas with a sandbox: admin, amaya, bruno, sentinel
  celia and diego have none -- they decide from owl-console in a browser"
}

[[ $# -gt 0 ]] || usage

# apps/ is a SEPARATE workspace: the desktop app shares no code with the
# thirteen services and would otherwise put a hundred-odd extra crates
# into every `cargo test --workspace` in the root. See apps/Cargo.toml.
MANIFEST="${OWL_ROOT}/apps/Cargo.toml"
RELEASE_DIR="${OWL_ROOT}/apps/target/release"

run_app() {
  local what="$1"; shift
  command -v cargo >/dev/null 2>&1 || die "no ${what} on PATH and no cargo to build one. \
Install the binaries from the GitHub Release (docs/RUN-THE-DEMO.md, 'Running the demo from a release'), \
or install a Rust toolchain."
  exec cargo run --quiet --manifest-path "${MANIFEST}" "$@"
}

# Has anything the binary was built from changed since it was built?
#
# `find -newer` rather than comparing timestamps: `stat` takes -c on
# GNU and -f on BSD, and this repository has already been bitten once
# by assuming the GNU spelling (owl_tmpfile, and `mktemp --suffix`).
#
# The console's page is in the list because owl-app-router compiles it
# in with include_str!: editing it changes the window and nothing in
# apps/ at all, which is exactly the stale binary nobody would suspect.
stale() {
  local binary="$1"
  [[ -x "${binary}" ]] || return 0
  [[ -n "$(find "${OWL_ROOT}/apps" -name target -prune -o -type f \
             \( -name '*.rs' -o -name '*.toml' -o -name '*.html' -o -name '*.json' \) \
             -newer "${binary}" -print -quit)" ]] && return 0
  [[ "${OWL_ROOT}/crates/owl-console/static/index.html" -nt "${binary}" ]]
}

# The fast path, and why it is opt-in.
#
# `cargo run` on this workspace is six seconds before anything happens
# even when nothing has changed -- that is cargo walking 870 crates to
# decide it has nothing to do, and on a demo it is six seconds of a
# dead terminal per window. A release binary starts immediately.
#
# It is never built implicitly: a first release build of Tauri is
# minutes, and a script that silently does that when somebody expected
# a window is worse than one that is slow. So `build` is a command, and
# everything else uses the result only if it is there and current.
#
# A binary on PATH is the other fast path, and the only one a machine
# without a Rust toolchain has: the release tarball's binaries are put
# on PATH and there is no apps/target/release. It is used when there is
# no repo build, or when the repo build is stale and there is no cargo to
# rebuild it. It is NOT checked for staleness -- install the release that
# matches your checkout.
prefer_built() {
  local name="$1" binary="${RELEASE_DIR}/$1"; shift
  if [[ -x "${binary}" ]]; then
    if stale "${binary}"; then
      command -v cargo >/dev/null 2>&1 \
        && warn "${binary##*/} was built before the last edit -- using cargo. Re-run: $0 build"
    else
      exec "${binary}" "$@"
    fi
  fi
  local installed
  installed="$(command -v "${name}" 2>/dev/null || true)"
  if [[ -n "${installed}" ]] && { [[ ! -x "${binary}" ]] || ! command -v cargo >/dev/null 2>&1; }; then
    exec "${installed}" "$@"
  fi
}

case "${1:-}" in
  build)
    shift
    [[ $# -eq 0 ]] || usage
    need cargo
    say "building all three in release. The first one is slow; after that a window opens at once."
    exec cargo build --release --manifest-path "${MANIFEST}" \
      -p owl-app-shell -p owl-app-router -p owl-app-probe
    ;;
  serve)
    shift
    [[ $# -eq 1 ]] || usage
    prefer_built owl-app-serve "$1"
    run_app owl-app-serve -p owl-app-router --bin owl-app-serve -- "$1"
    ;;
  window)
    shift
    [[ $# -eq 1 ]] || usage
    # The shell starts the same router in-process and opens a window on
    # it, so there is nothing to start first and nothing left running
    # after the window closes.
    prefer_built owl-app-shell "$1"
    run_app owl-app-shell -p owl-app-shell -- "$1"
    ;;
  -*)
    usage
    ;;
  *)
    prefer_built owl-app-probe "$@"
    run_app owl-app-probe -p owl-app-probe -- "$@"
    ;;
esac
