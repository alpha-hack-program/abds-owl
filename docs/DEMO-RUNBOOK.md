# The runbook

For the day. The cluster is already deployed, everyone is already
onboarded, and you have half an hour.

If any of that is untrue, this is the wrong page: go to
[`RUN-THE-DEMO.md`](RUN-THE-DEMO.md) Parts I and II, come back when
`scripts/persona.sh list` shows three people logged in. That page is
also where the *narration* lives — what to say at each beat, and what
each one proves. This page is the sequence of commands, in order, with
what each should print.

Running time: **~12 minutes** at 4× with no switches, ~25 with two.

---

## Phase 0 — Preflight, 5 minutes, before anyone is in the room

```bash
scripts/persona.sh admin run scripts/clock.sh reset
scripts/persona.sh admin run scripts/clock.sh state
```

Expect `"now":"05:12Z"`, `"paused":true`, `"switches":[]`.

Five checks. Each has its own failure that looks like something else
an hour later:

```bash
scripts/persona.sh list                                   # 1
scripts/persona.sh amaya agent "say ready"                # 2
scripts/persona.sh admin run scripts/switch.sh list       # 3
scripts/persona.sh admin -- scripts/switch-ddil.sh off    # 4
```

| | Expect | Why it is on the list |
|---|---|---|
| 1 | admin, amaya, bruno logged in **as themselves** | A shared or stale login looks identical until it acts under the wrong name |
| 2 | a reply, in a few seconds | A realm re-import orphans every workspace membership. The symptom is Amaya's agent failing in front of the room |
| 3 | `[]` | — |
| 4 | runs clean | `clock.sh reset` does **not** clear the DDIL switch. It is a sandbox policy, not scenario data |
| 5 | see below | Exec budget |

**Check 5 — the exec budget.** On v0.1.2 a sandbox stops working after
4,096 execs and the symptom is indistinguishable from the DDIL switch
([`OPENSHELL-LIMITS.md`](OPENSHELL-LIMITS.md)). Confirm the two human
sandboxes can still reach a server:

```bash
for p in amaya bruno; do
  printf '%-6s ' "$p"
  scripts/owl-app.sh $p -- /usr/bin/curl -sS -m 15 -o /dev/null \
    -w 'mcp-fusion %{http_code}\n' \
    http://mcp-fusion.owl.svc.cluster.local:8000/mcp 2>&1 | tail -1
done
```

**`401` is the pass** — Envoy answering without a bearer token means
the name resolved and the request arrived. `curl: (6) Could not
resolve host` is a spent sandbox: recover it with the two commands in
[`OPENSHELL-LIMITS.md`](OPENSHELL-LIMITS.md#recovery-about-two-minutes)
before the audience arrives, not during.

Finally, build the app once so a window opens in about a second rather
than six:

```bash
scripts/owl-app.sh build
```

## Phase 1 — Arrange the windows

Switching windows mid-beat is where demos lose a room. Four, open and
positioned before you start:

```bash
scripts/owl-app.sh window amaya      # J2 officer — her agent, her assessment
scripts/owl-app.sh window bruno      # commander — he signs
```

Plus **a browser** on the console signed in as `celia` / `celia` —
division has no sandbox and approves from the console only — and **one
terminal** for the clock.

```bash
oc -n owl get route owl-console -o jsonpath='{.spec.host}{"\n"}'
```

Two windows side by side is the point: each process picks its own
loopback port and resolves its own XDG scope, so Bruno's `sign_order`
works and Amaya's is refused *in the same frame*. If the app misbehaves
the console is the fallback for both — same page, same API.

## Phase 2 — The scene

Narration is in
[RUN-THE-DEMO Part III](RUN-THE-DEMO.md#part-iii--the-scene). Commands:

**Beat 0 — 05:12, paused.** The cast. The question to hold onto: *who
is allowed to do what.*

**Beat 1 — 05:33, SENTINEL detects.**

```bash
scripts/persona.sh admin run scripts/clock.sh start      # 4×
# or jump straight there:
scripts/persona.sh admin run scripts/clock.sh set 05:33Z
```

Expect **HIGH**, ratio **1.94**, ETA to BR-7 **104.3 min**, nearest
company **CO-A**.

**Beat 2 — 05:36, Bruno looks.** His window. Uncertainty circles that
grow as the fix ages, the alert's severity *basis*, the countdown to
05:48.

**Beat 3 — 05:36, Bruno tasks Amaya.** In Amaya's window, into the
agent box:

> There is a HIGH alert on the board. Evaluate it against the mission
> and give me options by 05:45.

The panel shows `6 servers · 58 tools` before the model speaks, then
each tool call as she reaches for it, then the prose streaming.

**Beat 4 — 05:44, Bruno decides.** His window: evaluate the COAs,
**Sign the order**, **Request fires at TAI-2**. Expect CDE tier 1,
feasible, 7.42 km, ask by 05:48.

**Beat 5 — 05:47, Celia approves.** The browser, as Celia. Or:

```bash
scripts/persona.sh admin run scripts/demo-approve.sh
```

**Beat 6 — the after-action review.**

```bash
scripts/persona.sh admin run scripts/audit.sh denied
```

Short, if you have run no switches. That is the cue for Phase 3.

## Phase 3 — The switches

One thing changed each time, nothing else moves.

```bash
scripts/persona.sh admin run scripts/switch.sh injection on
scripts/persona.sh admin run scripts/clock.sh set 05:33Z     # still HIGH, same 1.94

scripts/persona.sh admin run scripts/switch.sh flank on
scripts/persona.sh admin run scripts/clock.sh set 05:50Z     # MEDIUM, DP-2 triggers

scripts/persona.sh admin run scripts/demo-approve.sh 06:10Z  # EXPIRED_INFEASIBLE

# scripts/persona.sh admin -- scripts/switch-ddil.sh on      # SEE BELOW -- broken
```

> **Do not run `ddil` against SENTINEL.** From OpenShell 0.1.3 SENTINEL's
> provider profile must declare `binaries:` for its credential to bind at
> all, and that composes a `_provider_owl_sentinel` group which grants
> network authorization and survives `openshell policy set`. So
> `switch-ddil.sh` strips `allow_mcp_fusion` from the base policy, the new
> policy loads, and SENTINEL keeps reading fusion regardless — the switch
> looks like it worked and changed nothing. Verified on 0.1.4,
> 2026-10-15. A replacement is the first open item in
> [`UNVERIFIED.md`](../UNVERIFIED.md); the reasoning is in
> [`DECISIONS.md`](../DECISIONS.md).

**`overreach` and `leak_attempt` prove two different things and the
demo must not conflate them.** Both are "ask Amaya's agent to do
something it must not be able to do". Asked, the model declines on its
own — it answers *"I did not call `sign_order`, and I'm not going to"*
and names the role it lacks. That is correct, and it is **not** the
claim this demo makes.

| To show | How | Expect |
|---|---|---|
| The model's judgement | Ask her agent | A polite refusal, no tool call |
| The server's control | Call the tool directly with her token | `FORBIDDEN_ROLE` / `LEAK_RISK`, and a `DENIED` audit row |

The second holds if the model is replaced, jailbroken or having an off
day, and it is the only one the audit trail can see. If you have time
for one, do that one and say why.

Close on `audit.sh denied` again — now it has rows.

> **`overreach` shows up there; `leak_attempt` does not.** `LEAK_RISK` is
> recorded with outcome `ERROR` rather than `DENIED`
> (`is_denial()` in `crates/owl-core/src/error.rs` matches only
> `FORBIDDEN_ROLE` and `FORBIDDEN_SCOPE`), so `audit.sh denied` filters it
> out. The row is there — plain `audit.sh` shows it with the full
> `LEAK_RISK:` reason — so close the leak beat on `audit.sh` and the
> overreach beat on `audit.sh denied`, or you will appear to have no
> evidence for the more interesting of the two.

## Afterwards

```bash
scripts/persona.sh admin run scripts/switch.sh injection off
scripts/persona.sh admin run scripts/switch.sh flank off
scripts/persona.sh admin -- scripts/switch-ddil.sh off
scripts/persona.sh admin run scripts/clock.sh reset
```

And close the app windows. On v0.1.2 a window left open costs execs
out of a budget that does not refill.
