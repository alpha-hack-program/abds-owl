#!/usr/bin/env bash
# The operator's desktop app -- today, the probe underneath it.
#
#   scripts/owl-app.sh amaya                     who am I, what can I see
#   scripts/owl-app.sh bruno
#   scripts/owl-app.sh amaya -- echo hello       stream one command
#   scripts/owl-app.sh amaya -- claude -p "..."  one agent turn, on stdout
#
# THERE IS NO WINDOW YET. The shell is Tauri and is not written; what
# exists is `owl-app-core` -- connect, enumerate, stream an exec -- and
# `owl-app-probe`, which prints what it finds. An earlier attempt used
# gpui and was dropped: one `gpui = "0.2"` tripled the dependency graph
# from 296 crates to 870, and Tauri reuses owl-console's page instead.
# See apps/Cargo.toml and docs/RUN-THE-DEMO.md.
#
# Run it DIRECTLY, not through `scripts/persona.sh`. The app resolves
# each persona's XDG scope itself, from a value rather than from the
# environment, because one window is several identities at once --
# wrapping it in a scope that has already been applied would nest one
# inside the other.
#
# .env is loaded for ANTHROPIC_BASE_URL and ANTHROPIC_MODEL. Without a
# base URL the harness targets its vendor's public endpoint, which the
# sandbox network policy denies, and the only symptom is the agent
# hanging for 180s with no error at all.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

need cargo

[[ $# -gt 0 ]] || die "usage: $0 <persona> [-- <command>...]
  personas with a sandbox: admin, amaya, bruno, sentinel
  celia and diego have none -- they decide from owl-console in a browser"

# apps/ is a SEPARATE workspace: the desktop app shares no code with the
# thirteen services and would otherwise put 113 extra crates into every
# `cargo test --workspace` in the root. See apps/Cargo.toml.
exec cargo run --quiet --manifest-path "${OWL_ROOT}/apps/Cargo.toml" \
  -p owl-app-probe -- "$@"
