#!/usr/bin/env bash
# The operator's desktop app, in its three layers.
#
#   scripts/owl-app.sh window amaya              the window
#   scripts/owl-app.sh serve  amaya              the router behind it, no window
#   scripts/owl-app.sh        amaya              the probe under both
#   scripts/owl-app.sh        amaya -- echo hi   stream one command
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
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

need cargo

usage() {
  die "usage:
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
run_app() {
  exec cargo run --quiet --manifest-path "${OWL_ROOT}/apps/Cargo.toml" "$@"
}

case "${1:-}" in
  serve)
    shift
    [[ $# -eq 1 ]] || usage
    run_app -p owl-app-router --bin owl-app-serve -- "$1"
    ;;
  window)
    shift
    [[ $# -eq 1 ]] || usage
    # The shell starts the same router in-process and opens a window on
    # it, so there is nothing to start first and nothing left running
    # after the window closes.
    run_app -p owl-app-shell -- "$1"
    ;;
  -*)
    usage
    ;;
  *)
    run_app -p owl-app-probe -- "$@"
    ;;
esac
