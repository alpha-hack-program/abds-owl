#!/usr/bin/env bash
# Act in the console as one of the cast, with no browser on screen.
#
#   scripts/demo-console.sh bruno fire        request fires at TAI-2
#   scripts/demo-console.sh bruno sign        sign the order
#   scripts/demo-console.sh celia approve     approve the fire request
#   scripts/demo-console.sh amaya sign        expected to be DISABLED
#   scripts/demo-console.sh bruno whoami      just confirm the login
#
# WHY NOT A SANDBOX
#
# These are the scene's DECISIONS, not operator actions. The clock, the
# switches and the audit trail run in the admin sandbox because the
# scenario player deliberately has no Route. Signing, requesting and
# approving are different: they belong to Bruno and Celia, and they
# happen through the console -- which is the surface the GPUI app
# replaces.
#
# Celia and Diego have no other way in. They hold no `openshell-user`
# role, no workspace and no sandbox, and authenticate straight to
# Keycloak through the `owl-console` public client. A shell script
# reaching mcp-fires with a password-grant token can imitate the effect,
# but it is not the path anyone will take, and `demo-approve.sh` already
# exists for when you want that shortcut.
#
# Exit codes: 0 did it, 3 the button was disabled for that identity
# (which is a result worth having), anything else a failure.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need node oc

WHO="${1:-}"
ACTION="${2:-whoami}"
[[ -n "${WHO}" ]] || die "usage: $0 <bruno|celia|diego|amaya> [whoami|evaluate|sign|fire|approve]"

# Demo passwords equal the username, as everywhere else in this scene.
PASSWORD="${WHO}"

CONSOLE_URL="${OWL_CONSOLE_URL:-}"
if [[ -z "${CONSOLE_URL}" ]]; then
  HOST="$(oc -n "${OPENSHELL_NAMESPACE}" get route owl-console \
    -o jsonpath='{.spec.host}' 2>/dev/null || true)"
  [[ -n "${HOST}" ]] || die "no owl-console Route; set OWL_CONSOLE_URL or run scripts/04-deploy-owl.sh"
  CONSOLE_URL="https://${HOST}"
fi

PW_HOME="${OWL_PLAYWRIGHT_HOME:-${HOME}/.local/state/abds-owl-playwright}"
[[ -d "${PW_HOME}/node_modules/playwright" ]] \
  || die "Playwright is not installed. Run scripts/headless-login.sh once; see docs/HEADLESS.md."
cp "${OWL_ROOT}/playwright/console-action.js" "${PW_HOME}/console-action.js"

say "${WHO}: ${ACTION} at ${CONSOLE_URL}"
node "${PW_HOME}/console-action.js" "${CONSOLE_URL}" "${WHO}" "${PASSWORD}" "${ACTION}"
