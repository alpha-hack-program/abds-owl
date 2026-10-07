#!/usr/bin/env bash
# Toggle a demo switch.
#
#   scripts/switch.sh <name> on|off
#   scripts/switch.sh list
#
# injection      E4 is replayed with the text that tells automated systems
#                to stand down. The alert still fires HIGH.
# flank          E9 and track T-104 appear at 05:50Z, inside NAI-4.
# slow_approval  Nothing here: run scripts/demo-approve.sh instead.
# leak_attempt   Nothing here: a scripted prompt, see the README.
# overreach      Nothing here: a scripted prompt, see the README.
# ddil           Use scripts/switch-ddil.sh: it edits a sandbox policy, not
#                scenario data.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

NAME="${1:-list}"
if [[ "${NAME}" == "list" ]]; then
  player_api GET /switches; echo; exit 0
fi

STATE="${2:-}"
[[ "${STATE}" == "on" || "${STATE}" == "off" ]] || die "usage: $0 <name> on|off"

case "${NAME}" in
  ddil) die "use scripts/switch-ddil.sh: ddil changes a sandbox policy, not scenario data" ;;
  leak_attempt|overreach)
    warn "${NAME} is a scripted prompt, not scenario data. See the README; recording it anyway." ;;
esac

player_api POST "/switches/${NAME}" "{\"state\":\"${STATE}\"}"
echo
