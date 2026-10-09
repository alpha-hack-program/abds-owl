#!/usr/bin/env bash
# Register a persona's gateway and log it in, with no human at a browser.
#
#   scripts/headless-login.sh admin
#   scripts/headless-login.sh amaya
#   scripts/headless-login.sh bruno
#   scripts/headless-login.sh           # all three, in order
#
# WHY THIS EXISTS
#
# `openshell gateway add` with OIDC flags opens a browser and blocks on a
# callback to a random 127.0.0.1 port. That is three manual logins before
# the scene can start, and it makes the guide impossible to run
# unattended -- which in turn means nobody finds out the guide is broken
# until a person sits down to follow it.
#
# HOW IT WORKS
#
# The CLI shells out to `open` on macOS and `xdg-open` on Linux (see
# openshell-cli/src/auth.rs). So a stub of that name, early on PATH,
# captures the URL instead of opening anything. Then Playwright fills in
# the Keycloak form and the redirect completes the CLI's callback.
#
# OPENSHELL_NO_BROWSER=1 is NOT the answer: it makes the CLI give up
# before it binds the listener, and it never prints the URL.
#
# Everything else -- mTLS extraction, the Let's Encrypt chain, the SAN
# check -- is left to scripts/03-connect-gateway.sh, which this wraps
# rather than reimplements.
#
# Adapted from alpha-hack-program/openshell-demos
# docs/headless-browser-automation.md.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need node openshell oc

PW_HOME="${OWL_PLAYWRIGHT_HOME:-${HOME}/.local/state/abds-owl-playwright}"
# Run the COPY that sits beside node_modules, not the one in the repo:
# node resolves `require('playwright')` relative to the script's own
# directory, so the repo copy cannot see the install.
PW_SCRIPT="${PW_HOME}/keycloak-login.js"

# Deliberately NOT under $HOME/.local/state/abds-owl: owl-env captures
# that whole tree into every saved slot, and node_modules plus a bundled
# Chromium would be copied with it.
ensure_playwright() {
  mkdir -p "${PW_HOME}"
  # Copied every run, so an edit in the repo takes effect immediately.
  cp "${OWL_ROOT}/playwright/keycloak-login.js" "${PW_SCRIPT}"
  if [[ -d "${PW_HOME}/node_modules/playwright" ]]; then
    return 0
  fi
  say "Installing Playwright into ${PW_HOME} (first run only)"
  need npm npx
  mkdir -p "${PW_HOME}"
  cp "${OWL_ROOT}/playwright/package.json" "${PW_HOME}/package.json"
  ( cd "${PW_HOME}" && npm install --silent --no-fund --no-audit ) \
    || die "npm install failed in ${PW_HOME}"
  ( cd "${PW_HOME}" && npx --yes playwright install chromium ) \
    || die "could not download Chromium. On Fedora toolbox see docs/HEADLESS.md."
}

# The Keycloak user behind a persona. Only `admin` differs: the platform
# admin is openshell-admin in the realm, because the role is the thing
# being named, not a person in the scene.
persona_user() {
  case "$1" in
    admin) printf 'openshell-admin' ;;
    *)     printf '%s' "$1" ;;
  esac
}

login_one() {
  local persona="$1" user password url i
  user="$(persona_user "${persona}")"
  # Demo passwords equal the username. Stated in the realm export and in
  # the README; no secret of any kind lives in this repository.
  password="${user}"

  ensure_playwright

  # A directory of stubs, early on PATH, for every name a browser could
  # be launched under.
  local fake; fake="$(mktemp -d)"
  local urlfile="${fake}/oauth-url"
  local cmd
  for cmd in open xdg-open firefox google-chrome chromium chromium-browser; do
    printf '#!/bin/sh\nprintf "%%s" "$1" > %s\n' "${urlfile}" > "${fake}/${cmd}"
    chmod +x "${fake}/${cmd}"
  done

  say "Logging ${persona} in as ${user}"
  rm -f "${urlfile}"

  # 03 does the real work. It is run through persona.sh so it lands in
  # this persona's XDG scope, and with the stub PATH so its browser call
  # is captured rather than opening a window.
  (
    export PATH="${fake}:${PATH}"
    export DISPLAY=""
    "${OWL_ROOT}/scripts/persona.sh" "${persona}" -- \
      "${OWL_ROOT}/scripts/03-connect-gateway.sh"
  ) > "${fake}/cli.log" 2>&1 &
  local cli_pid=$!

  url=""
  for i in $(seq 1 90); do
    if [[ -s "${urlfile}" ]]; then url="$(cat "${urlfile}")"; break; fi
    # If 03 died before reaching the browser, stop waiting for a URL that
    # is never coming and show why.
    if ! kill -0 "${cli_pid}" 2>/dev/null; then break; fi
    sleep 1
  done

  if [[ -z "${url}" ]]; then
    wait "${cli_pid}" 2>/dev/null || true
    warn "no authorization URL appeared; 03 said:"
    sed 's/^/    /' "${fake}/cli.log" | tail -25
    rm -rf "${fake}"
    die "headless login for ${persona} failed before the browser step"
  fi

  if ! node "${PW_SCRIPT}" "${url}" "${user}" "${password}"; then
    kill "${cli_pid}" 2>/dev/null || true
    rm -rf "${fake}"
    die "Keycloak login failed for ${user}"
  fi

  wait "${cli_pid}"; local rc=$?
  sed 's/^/    /' "${fake}/cli.log" | tail -12
  rm -rf "${fake}"
  [[ ${rc} -eq 0 ]] || die "03-connect-gateway.sh exited ${rc} for ${persona}"

  # Prove it, rather than trusting the absence of an error. A stale or
  # shared login looks identical until it acts under the wrong name.
  local got
  got="$("${OWL_ROOT}/scripts/persona.sh" "${persona}" -- openshell whoami 2>/dev/null \
         | sed -n 's/^ *Name: *//p' | head -1)"
  [[ "${got}" == "${user}" ]] \
    || die "${persona} logged in as '${got}', expected '${user}'"
  say "${persona} is ${got}"
}

if [[ $# -gt 0 ]]; then
  for p in "$@"; do login_one "${p}"; done
else
  for p in admin amaya bruno; do login_one "${p}"; done
fi

say "Done. Confirm with: scripts/persona.sh list"
