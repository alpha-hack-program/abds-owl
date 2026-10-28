#!/usr/bin/env bash
# Drive the scenario clock.
#
#   scripts/clock.sh start           begin the scene
#   scripts/clock.sh pause
#   scripts/clock.sh resume
#   scripts/clock.sh set 05:33Z      jump to an instant (the reference time)
#   scripts/clock.sh speed 4         scenario seconds per wall second
#   scripts/clock.sh state           what time is it, and what is switched on
#   scripts/clock.sh restart         reset, then start -- a fresh run from
#                                    H-hour, not wherever `set`/`speed` or a
#                                    prior run left the clock. `reset` alone
#                                    leaves it paused at the seed's start
#                                    time; a `set` left over from a previous
#                                    debugging session (jumping straight to
#                                    the alert-worthy instant, then leaving
#                                    the clock running) is otherwise easy to
#                                    mistake for "the scene is broken": the
#                                    clock keeps climbing, enemy tracks from
#                                    that one jump go stale relative to
#                                    `now`, and SENTINEL correctly stops
#                                    matching anything.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

case "${1:-state}" in
  start|resume) player_api POST /clock '{"action":"resume"}' ;;
  pause)        player_api POST /clock '{"action":"pause"}' ;;
  set)
    [[ -n "${2:-}" ]] || die "usage: $0 set HH:MMZ"
    player_api POST /clock "{\"action\":\"set_time\",\"time\":\"$2\"}" ;;
  speed)
    [[ -n "${2:-}" ]] || die "usage: $0 speed <factor>"
    player_api POST /clock "{\"action\":\"speed\",\"speed_factor\":$2}" ;;
  state)        player_api GET /state ;;
  reset)        player_api POST /reset ;;
  restart)
    player_api POST /reset >/dev/null
    player_api POST /clock '{"action":"resume"}' ;;
  *) die "usage: $0 {start|pause|resume|set HH:MMZ|speed N|state|reset|restart}" ;;
esac
echo
