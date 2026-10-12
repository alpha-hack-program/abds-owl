#!/usr/bin/env bash
# Build and run the OWL desktop app.
#
#   scripts/owl-app.sh                             amaya's window
#   scripts/owl-app.sh --persona bruno
#   scripts/owl-app.sh --probe                     no window: who am I, what can I see
#   scripts/owl-app.sh --probe --prompt "status?"  one agent turn, on stdout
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

# gpui runs bindgen over the macOS SDK headers, and bindgen loads
# whatever libclang LIBCLANG_PATH names.
#
# This cost an afternoon: an esp-rs toolchain on this machine exports
# LIBCLANG_PATH pointing at an *xtensa* clang. bindgen then compiles
# macOS headers for a 32-bit embedded target and the build dies in
# `/usr/include/sys/cdefs.h: error: Unsupported architecture`, followed
# by `assertion left == right failed: "x86_64-apple-darwin"
# "x86_64-apple-darwin" left: 4 right: 8` -- which names the right
# target twice and looks like a gpui bug. It is not: 4 is the pointer
# width that cross-compiler reported.
if [[ "$(uname -s)" == "Darwin" ]]; then
  xcode_lib="$(xcode-select -p 2>/dev/null)/Toolchains/XcodeDefault.xctoolchain/usr/lib"
  if [[ -f "${xcode_lib}/libclang.dylib" ]]; then
    if [[ -n "${LIBCLANG_PATH:-}" && "${LIBCLANG_PATH}" != "${xcode_lib}" ]]; then
      warn "overriding LIBCLANG_PATH=${LIBCLANG_PATH} with Xcode's, for gpui's bindgen"
    fi
    export LIBCLANG_PATH="${xcode_lib}"
  fi
fi

exec cargo run --quiet -p owl-app-gpui -- "$@"
