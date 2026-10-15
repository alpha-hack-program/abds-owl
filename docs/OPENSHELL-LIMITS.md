# What a sandbox costs, and what runs out

Measured on 2026-10-13 against OpenShell **v0.1.2**. Two sandboxes died
mid-session and the symptom sent three people — well, one agent, three
times — after the wrong fault. This is what was actually going on, what
was wrong about the first two explanations, and what to do.

Short version: **on v0.1.0–v0.1.2 execs were a consumable, 4,096 per
sandbox. v0.1.4 removes the limit, and that has been verified here
rather than taken from the release notes.**

> **Which versions this applies to.** Everything below describes
> **v0.1.0 through v0.1.2** and is written in the past tense where it no
> longer holds. On **v0.1.4** there is no lifetime exec cap. If you are
> on 0.1.4 and a sandbox has stopped resolving names, this page is the
> wrong page — but [the symptom section](#the-symptom-and-why-it-misleads)
> is still worth reading, because ruling out `switch-ddil.sh` first
> remains the right move.

## Verified on v0.1.4, 2026-10-14

Both runs on one cluster, the same day, with the same probe
(`scripts/exec-cap-probe.sh`) against a throwaway sandbox:

| version | result |
|---|---|
| **0.1.2** | **stopped at exec 4,096** — 4,080 in the run plus 16 spent provisioning and smoke-testing |
| **0.1.4** | **completed 4,100** with no refusal, and the sandbox still execs afterwards |

Exactly the documented number, and then gone. The 0.1.2 sandbox stayed
`READY=True` throughout, kept refusing every subsequent exec, and
`clock.sh state` showed `"switches":[]`, ruling out the `ddil` switch.

**The error text is not what you would grep for.** The upgrade brief
predicted `boundary generation exec request limit reached`. What a
spent 0.1.2 sandbox actually says is:

```text
code: 'The service is currently unavailable'
message: "exec relay closed before the command reported an exit status"
```

That names neither execs nor a limit, and reads like a transient network
fault — an invitation to retry rather than to count. It is a fair part
of why this was misdiagnosed twice.

## The symptom, and why it misleads

Every call out of one sandbox fails, 100% of the time, while another
sandbox on the same cluster is fine:

```text
curl: (6) Could not resolve host: mcp-fusion.owl.svc.cluster.local
```

The pod is `Running`. The `Sandbox` CR is `Ready`. `openshell sandbox
exec` still works — you can `cat /etc/resolv.conf` and get an answer.
Only name resolution is dead, and it stays dead.

It reads as cluster DNS. It is not. Worse, **it reads exactly like
`switch-ddil.sh`**, because degradation in this demo *is* DNS removal:
`switch-ddil.sh on` takes `mcp-fusion` out of the sandbox policy, the
name stops resolving, and the runner starts retrying. A spent sandbox
is indistinguishable from the DDIL switch being on for all six servers
at once. Rule that out first — `scripts/switch-ddil.sh off` and
`clock.sh state` — before believing anything else.

## How the sandbox reaches a Service at all

Worth understanding, because it explains the log lines you will be
reading.

The policy is written in **names** (`host: mcp-fusion.owl.svc.cluster.local`,
`port: 8000` in `policies/templates/policy.yaml`). A socket carries an
**address**. Closing that gap is the whole mechanism:

1. `/etc/resolv.conf` in the sandbox is `nameserver 127.0.0.53` — the
   supervisor's own resolver, not the cluster's.
2. For a name the policy allows, the supervisor resolves it for real
   and hands the process **a different address**, one per name, out of
   RFC 2544's `198.18.0.0/15`:

   ```text
   mcp-fusion → 198.18.0.2    real 172.30.25.245
   mcp-j3-ops → 198.18.0.3    real 172.30.111.248
   mcp-fires  → 198.18.0.4    real 172.30.148.82
   ```

3. That synthetic address is a **capability handle**. A packet to
   `198.18.0.2:8000` unambiguously means *mcp-fusion* — no reverse
   lookup, no `Host` header to trust.
4. On connect the supervisor recovers name, policy and allowed ports
   from the handle, runs OPA at L4 and the L7 rules on the request,
   logs it under the name, and dials the real address:

   ```text
   NET:OPEN  ALLOWED /usr/bin/curl(0) -> mcp-fires...:8000 [policy:_provider_owl_amaya engine:opa]
   HTTP:POST ALLOWED POST http://mcp-fires...:8000/mcp     [engine:l7]
   HTTP:DELETE DENIED DELETE ...                            [reason:L7_REQUEST deny]
   ```

What this buys over an IP allow-list: **you cannot skip the policy by
dialling an IP.** Connect to `172.30.25.245` directly and there is no
mapping, so there is no policy, so it is denied. The only route to
anything is through the resolver, and the resolver only answers for
names in your policy. It is also what makes `require_binary_identity`
possible — the connection is bound to the process that opened the
socket, which is why an audit row names a binary and a service rather
than two numbers.

Design: [NVIDIA/OpenShell#2712](https://github.com/NVIDIA/OpenShell/issues/2712).

## The limit: 4,096 execs per sandbox, for ever (v0.1.0–v0.1.2)

[NVIDIA/OpenShell#4103](https://github.com/NVIDIA/OpenShell/issues/4103):

> The sandbox boundary retains every admitted exec request ID for its
> lifetime and rejects new requests after 4,096.

Completed processes **do not free a slot** — replay protection was
implemented as permanently retained request-ID evidence, so, in a
commenter's words, "retaining every request ID forever makes replay
protection become a lifetime admission quota."

- Affected **v0.1.0 through v0.1.2**. Fixed in v0.1.3; confirmed on
  `ghcr.io/nvidia/openshell/supervisor:0.1.4` above.
- **No configuration knob.** No flag, no environment variable. The
  acceptance criterion was to remove the limit, not to raise it.
- Fixed by [#4105](https://github.com/NVIDIA/OpenShell/pull/4105),
  *"replace lifetime exec cap with retry deadlines"*, shipped in
  **v0.1.3** (2026-10-09). **v0.1.4** is current (2026-10-13).

On 0.1.2 that meant counting execs. The costs below were measured then
and are still accurate as *costs* — they are simply no longer a budget
to husband. They remain worth knowing: an idle window is still work
somebody's sandbox is doing for nothing.

| | execs | notes |
|---|---|---|
| one agent turn, `claude -p …` | **1** | however many MCP servers it talks to |
| one MCP tool call from the app | **2** | `initialize`, then the call — see `mcp.rs` |
| the SSE feed | 1 per 300s | one long-lived `curl -N` per generation |
| a visible app window, idle | ~0.7/min | since `pollInterval`, below |
| a visible app window, idle, **before** 2026-10-13 | 6/min | 4,096 in ~11 hours |
| the feed's reconnect loop, **before** 2026-10-13 | 1/sec | **4,096 in 68 minutes** |

That last row is what actually happened. The relay remade its exec one
second after the previous one ended, which is free while the link is
up — a generation runs its full five minutes — and is one exec per
second per window once the curl starts failing in 0.2s. Two windows,
two sandboxes, both spent. Both fixes are in:
`FEED_RETRY_MIN`/`next_retry` in `apps/owl-app-router/src/mcp.rs`, and
`pollInterval` in `crates/owl-console/static/index.html`.

## Two things that are NOT the problem

Both cost an hour. Both are written here so the next reader does not
spend it again.

**It is not a DNS mapping budget.** The supervisor publishes a mapping
for a name it already has a mapping for, with a fresh `mapping_id`
each time, same name and same synthetic address:

```text
CONFIG:PUBLISHED Policy DNS mapped mcp-fires... synthetic=198.18.0.4 mapping_id=d10d4b79
CONFIG:PUBLISHED Policy DNS mapped mcp-fires... synthetic=198.18.0.4 mapping_id=b0349458
```

That looks like a leak and is **specified behaviour**: policy DNS
mappings expire (30s), and a re-resolution publishes a *replacement*
carrying "an opaque mapping ID and generation distinct from policy
generation" (#2712). The count stopping at ~500 on two sandboxes was
where each one wedged, not a cap.

```bash
# How busy a sandbox has been. NOT how much life it has left.
oc -n owl logs os-supervisor-<uuid> | grep -c 'CONFIG:PUBLISHED.*DNS'
```

**It is not the policy denying `bash`.** A staff sandbox's policy
grants the network groups to `/usr/bin/curl` and `/usr/local/bin/claude`
and not to `/bin/bash`, and `require_binary_identity: true` is on, so
"a curl under bash is attributed to bash and denied" is a tempting
story. Measured in a quiet sandbox, `bash -c 'curl …'` reached the
server 3 of 3, logged as `NET:OPEN ALLOWED /usr/bin/curl(0)`. **The
supervisor attributes a connection to the process that opens the
socket, not to its parent.**

(`mcp.rs` still refuses to launch anything through a shell, for the
unrelated and real reason that a script runs one curl per request and
every extra process is another resolution.)

## Recovery: about two minutes

Keeps `/sandbox`, the uploaded files and the OpenShell registration.

```bash
oc -n owl delete pod os-supervisor-<uuid>
# WAIT for Stopped before starting -- see below
scripts/persona.sh amaya -- openshell sandbox list --workspace amaya
scripts/persona.sh amaya -- openshell sandbox start amaya-tf1 --workspace amaya
```

Two things that look wrong and are not: deleting only the supervisor
takes the sandbox pod with it, and the `Sandbox` CR goes to
`SandboxSuspended`. `start` brings both back with the same UUIDs. The
name is **positional** — `start` does not accept `-n`.

**Wait for `Stopped`.** Run straight after the delete, `start` fails
with *"sandbox must be Stopped, Completed, or a failed main-process
Error to start (current phase: Provisioning)"*. It takes a minute or so
to settle. The phase to watch is the **gateway's**, from `sandbox list`
— not the CR, whose `.status.phase` is empty; the CR only shows
`SandboxSuspended` as a Ready-condition reason throughout.

**It does reset the budget**, confirmed 2026-10-14 on a deliberately
spent 0.1.2 sandbox: after suspend and start it accepted execs again.
So on 0.1.2 this really was a two-minute recovery rather than a rebuild.

Recreating the sandbox also works and is what was done on 2026-10-11,
but it costs a re-provision and a re-upload.

## Neighbours

All present as *"the sandbox is Ready and nothing works"*, all worth
recognising:

| | |
|---|---|
| [#3642](https://github.com/NVIDIA/OpenShell/pull/3642) | Stalled relay streams exhaust the shared HTTP/2 connection window; DNS answers stop while the sandbox stays `Ready`. Supervisor↔sandbox traffic — relayed TCP, DNS, exec, control — is all one HTTP/2 connection. **Merged 2026-09-23, before v0.1.2, so we have the fix.** |
| [#4319](https://github.com/NVIDIA/OpenShell/issues/4319) | FD exhaustion preparing the Landlock baseline: ~987 open FDs against `RLIMIT_NOFILE` 1024, so the next socket gets `EMFILE`. Execs fail, sandbox stays `Ready`. Fixed 2026-10-09. |
| [#3577](https://github.com/NVIDIA/OpenShell/issues/3577) | A hostname absent from the policy terminates the policy boundary instead of returning a clean denial. **Still open.** |

Our signature — execs working, DNS dead, pod `Ready`, persists until
the supervisor restarts — does not match any of these exactly. It is a
busy subsystem with several distinct faults, most fixed after v0.1.2,
which is the argument for upgrading rather than for more forensics.
See [`UPGRADE-0.1.4.md`](UPGRADE-0.1.4.md).

## If you are designing around this

Two things that look like they would help and do not, and one that
does:

- **An MCP gateway buys nothing here.** An agent turn is one exec
  whether it talks to one server or six. Want the gateway for the
  authorization story — one chokepoint with per-tool rules instead of
  six Envoy sidecars — not for this.
- **Fewer DNS lookups buys nothing here.** The budget is execs.
- **Taking the desktop app off the exec path does help**, because the
  app is the exec consumer: two per click. Routes per MCP server would
  make a click zero execs. The cost is the line *"the six Services are
  ClusterIP with no Route, so the sandbox is the only host on this
  network that can address them"*, which is currently load-bearing in
  the demo. Authorization would be unchanged — Envoy still checks
  roles — but egress control is a second layer and you would be
  removing it for the app path.

And the honest ordering was: **upgrade first**, and the constraint goes
away without any of it. That is what happened — the upgrade landed on
2026-10-14 and none of the three was needed. The section is kept
because the reasoning still applies to any future per-sandbox budget,
and because "an MCP gateway would fix this" is a conclusion people
reach on their own.
