#!/usr/bin/env bash
# Spend execs in one sandbox until it refuses, and say where it stopped.
#
#   scripts/persona.sh admin -- scripts/exec-cap-probe.sh owl-admin canary 4100
#
# This is the measurement behind docs/UPGRADE-0.1.4.md "Done looks like"
# item 6. On v0.1.0-v0.1.2 a sandbox boundary admits 4,096 execs in its
# lifetime and then refuses (NVIDIA/OpenShell#4103); v0.1.3 replaced the
# lifetime cap with retry deadlines (#4105). The release notes say so.
# This script is how you stop taking their word for it.
#
# RUN IT TWICE. Once against the version you are leaving and once
# against the version you arrived at:
#
#   0.1.2  expect it to STOP somewhere around 4,096
#   0.1.4  expect it to COMPLETE
#
# A pass on 0.1.4 alone proves nothing -- it is equally consistent with a
# loop that never stressed the boundary. Only the pair is evidence, which
# is why the count is printed on success too.
#
# THROWAWAY SANDBOXES ONLY. This deliberately destroys the thing it runs
# in: a sandbox that has refused an exec stays refusing until its
# supervisor restarts (docs/OPENSHELL-LIMITS.md, "Recovery"). Never point
# it at amaya-tf1, bruno-tf1, sentinel-tf1 or owl-admin -- the brief says
# "a throwaway sandbox, not amaya's" and means it.
#
# NOT scripts/owl-app.sh. UPGRADE-0.1.4.md spells the loop with
# `scripts/owl-app.sh amaya -- /usr/bin/true`, which cannot honour its own
# "not amaya's": the probe maps persona to sandbox through the compile-time
# PERSONAS table in apps/owl-app-core/src/persona.rs, so `amaya` is always
# amaya-tf1 and there is no flag to aim it elsewhere. It is also three
# gateway round trips and a process spawn per exec. The CLI is one exec per
# call and takes the sandbox as an argument, which is what this needs.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

need openshell

WORKSPACE="${1:-}"
SANDBOX="${2:-}"
COUNT="${3:-4100}"

[[ -n "${WORKSPACE}" && -n "${SANDBOX}" ]] || die "usage: $0 <workspace> <sandbox> [count]

  scripts/persona.sh admin -- $0 owl-admin canary 4100

Create the throwaway first, and delete it afterwards:

  openshell sandbox create -n canary --workspace owl-admin --detach
  openshell sandbox delete canary --workspace owl-admin"

# Refuse the four sandboxes the scene needs. Spending one of these costs a
# re-provision and a re-upload, and on a demo day it costs the demo.
case "${SANDBOX}" in
  amaya-tf1|bruno-tf1|sentinel-tf1|owl-admin)
    die "${SANDBOX} is a scene sandbox; this script would spend it. Use a throwaway." ;;
esac

say "Spending up to ${COUNT} execs in ${WORKSPACE}/${SANDBOX}"
say "Version under test: $(openshell --version 2>&1 | head -1)"

# The error text the cap produces, so a genuine refusal is distinguished
# from the network wobbling.
#
# MEASURED, not quoted. #4103 describes the boundary "rejecting" requests
# and UPGRADE-0.1.4.md predicted the string "boundary generation exec
# request limit reached". A 0.1.2 sandbox says no such thing. What it
# actually emits, on 2026-10-14 against supervisor 0.1.2, is:
#
#   code: 'The service is currently unavailable'
#   message: "exec relay closed before the command reported an exit status"
#
# which names neither execs nor a limit, and reads like a transient
# network fault. That is most of why a spent sandbox cost this project
# two days: the error invites you to retry rather than to count. Both the
# predicted and the observed wordings are matched, so this keeps working
# if a later version starts saying what it means.
CAP_PATTERN='exec request limit|request limit reached|generation exec|admission quota'
CAP_PATTERN+='|exec relay closed|service is currently unavailable'

ERR="$(owl_tmpfile log execfail)"
START="${SECONDS}"
failed_at=0

for ((i = 1; i <= COUNT; i++)); do
  if ! openshell sandbox exec -n "${SANDBOX}" --workspace "${WORKSPACE}" \
         -- /usr/bin/true >/dev/null 2>"${ERR}"; then
    failed_at="${i}"
    break
  fi
  # Progress, because this is tens of minutes and a silent terminal is
  # indistinguishable from a hung one.
  if (( i % 250 == 0 )); then
    say "  ${i} execs, ${SECONDS}s elapsed"
  fi
done

ELAPSED=$(( SECONDS - START ))

if (( failed_at == 0 )); then
  say "COMPLETED ${COUNT} execs in ${ELAPSED}s without a refusal."
  # Only the count is evidence. A short run proves the sandbox is alive and
  # nothing else, and saying "no cap" after 5 execs is how a later reader
  # ends up quoting this script for something it never showed.
  if (( COUNT > 4096 )); then
    say "Past the documented 4,096: no lifetime exec cap on this version."
  else
    warn "${COUNT} execs is below the documented 4,096 cap, so this shows"
    warn "only that the sandbox works. Re-run with a count above 4096 to"
    warn "say anything about the cap."
  fi
  exit 0
fi

warn "STOPPED at exec ${failed_at} after ${ELAPSED}s. The sandbox refused:"
sed 's/^/    /' "${ERR}" >&2

if grep -qEi "${CAP_PATTERN}" "${ERR}"; then
  warn "That is the lifetime exec cap (NVIDIA/OpenShell#4103)."
  # The cap counts the sandbox's WHOLE LIFE, not this run. Anything that
  # execed into it before -- provisioning, an uploaded file, a smoke test,
  # an earlier invocation of this script -- is already spent, so the number
  # below is a floor and the total is what should land on 4,096.
  warn "This run spent ${failed_at}. The cap is per sandbox LIFETIME, so add"
  warn "any execs spent before it (provisioning, smoke tests, earlier runs)"
  warn "to compare against the documented 4,096."
  if (( failed_at > 4096 )); then
    warn "Over 4,096 in this run alone -- the cap is higher than documented,"
    warn "or absent and something else stopped it."
  fi
else
  warn "This does NOT look like the exec cap. Check the sandbox is still Ready"
  warn "and that this is not the ddil switch: scripts/switch-ddil.sh off"
fi
exit 1
