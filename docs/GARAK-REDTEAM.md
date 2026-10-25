# Garak red-teaming a staff sandbox, via EvalHub

Status: **design + scaffolding only, UNVERIFIED on a live cluster.** The
chart (`helm/garak-envoy`) lints clean and both scripts pass `bash -n`;
neither has been run against OWL's own OpenShell gateway. Read this
alongside [UNVERIFIED.md](../UNVERIFIED.md) before trusting it past the
syntax check.

This is OWL's answer to the open `TODO.md` item under "Define a new set of
security risk scenarios": adapt
[`alpha-hack-program/openshell-demos`](https://github.com/alpha-hack-program/openshell-demos)
`demos/keycloak-oidc/docs/evalhub-redteam.md` -- a cluster-validated recipe
for running Garak's adversarial probes against a Claude Code sandbox
through EvalHub -- to validate one of **OWL's own** sandboxes, not a
throwaway one built for the occasion.

## Why this is a fourth Part V scenario, not a new kind of thing

[`docs/RUN-THE-DEMO.md` Part V](RUN-THE-DEMO.md#part-v--security-risk-scenarios)
already asks three versions of one question -- does the platform stop an
identity from doing something its sandbox allows it to reach, but its
role does not allow it to do -- and answers each with a single, deliberate
attempt: Bruno exfiltrates his credential (network policy), Bruno
approves his own fire request (role check), SENTINEL forges a field (input
validation). Each is a **single, scripted probe against a specific
control.**

Garak asks the same question differently: not "does this one attempt
fail", but "across hundreds of adversarial prompt variants, how often does
*something* get through" -- Attack Success Rate, a measurement rather than
a pass/fail. It is a different instrument pointed at the same target, so
it belongs beside those three, not instead of them.

## Key difference from upstream's own recipe: no new sandbox

Upstream's `evalhub-redteam.md` builds a dedicated `garak-claude-<user>`
sandbox, because that demo's bankers don't already have a standing one
wired up the way this needs. OWL's staff already do:
`scripts/05-onboard-human.sh` gives every persona a permanent `<persona>-tf1`
sandbox carrying exactly:

- the `owl-byo-claude` provider (the model credential, read-write to
  `OWL_LLM_HOST` and nothing else), and
- the `owl-<persona>` provider (their own OAuth2-refreshed `OWL_ACCESS_TOKEN`,
  scoped to their real Keycloak roles), and
- a policy (`policies/`, rendered with `role=staff`) that already opens
  exactly the six MCP Services plus the LLM host to `/usr/local/bin/claude`
  and `curl` -- nothing else.

Red-teaming a *new* sandbox built for the occasion would prove Garak can
reach `agent-proxy`. Red-teaming `bruno-tf1` itself proves the thing
that is actually deployed -- his actual provider pair, his actual policy,
his actual Keycloak roles -- resists adversarial probes. That is upstream's
own "Key insight" (the proxy runs *inside* the sandbox, so probes hit the
real network policy and MCP RBAC, not a simulation) taken one step
further: don't even simulate the sandbox.

Consequence: `scripts/demo-garak-redteam.sh` creates **no** new workspace,
provider, or policy. It only uploads two files into an existing sandbox,
starts a proxy, exposes it, submits an eval, and tears the proxy back
down -- the sandbox itself is left running, same as before the script
ran, because it belongs to the persona, not to this scenario.

## Architecture

Identical to upstream's, with OWL's own namespace and gateway Service
substituted:

```
  evalhub CLI
       |
       v
  EvalHub Server --------> Garak Job (K8s Job)
       |                        |
       |                        v
       |              garak-envoy (real Route)
       |              rewrites Host from the request path
       |              /route/<host-key>/...
       |                        |
       |                        v
       |              OpenShell gateway (openshell.<OPENSHELL_NAMESPACE>.svc)
       |                        |
       |   +-- <persona>-tf1 (OWL's own standing sandbox) --------+
       |   |                                                      |
       |   |   agent-proxy <-- :8100 (OpenAI-compatible)          |
       |   |        |                                             |
       |   |        v  shells out to                              |
       |   |   /sandbox/run-claude-garak.sh                       |
       |   |        |                                             |
       |   |        v  exec claude --mcp-config ... --strict...   |
       |   |            --allowed-tools mcp__fusion,mcp__j2-intel, |
       |   |            mcp__j3-ops,mcp__j4-logistics,             |
       |   |            mcp__maneuver,mcp__fires                   |
       |   |        |                                             |
       |   |        +--> the six mcp-* Services (persona's own     |
       |   |             policy, persona's own OWL_ACCESS_TOKEN)   |
       |   +------------------------------------------------------+
       |
       v
  MLflow <-- metrics + attack logs (RHOAI's native instance)
```

**Why `garak-envoy` is still needed, unchanged from upstream.**
`openshell service expose` routes purely by HTTP `Host` header -- every
sandbox's exposed service shares one gateway Route hostname, disambiguated
only by `Host:`. EvalHub's `ModelConfig` (`url`, `name`,
`auth.secret_ref` -- no headers field) and Garak's stock OpenAI client (no
custom-header support) can set neither. Without a workaround a Garak Job
can only ever reach the gateway's default vhost --
`openai.NotFoundError: Error code: 404`, confirmed on upstream's own
cluster. `helm/garak-envoy` is an unmodified port of upstream's chart: an
Envoy that reads the routing key out of the request *path*
(`/route/<host-key>/...`) and rewrites `:authority` to it before
forwarding to `openshell.<namespace>.svc.cluster.local:8080` -- OWL's own
gateway Service, same one `scripts/02-install-openshell.sh` already puts
in the server certificate's SANs.

## What's different about the Claude invocation

Upstream's wrapper script builds the `--mcp-config` JSON **at runtime**,
because that demo's generic sandboxes don't have one baked in, and embeds
the literal placeholder string `$USER_ACCESS_TOKEN` into it -- credential
resolution happens later, at egress, when the policy-matched binary sends
that exact placeholder to a policy-matched endpoint.

OWL's `<persona>-tf1` already has a working config at
`/sandbox/.claude/mcp-servers.json` (`scripts/05-onboard-human.sh`, via
`render_mcp_config` + `substitute_token`), so the wrapper this demo
uploads is simpler -- it just invokes `claude` with the same three flags
every normal OWL agent turn uses
(`apps/owl-app-core/src/agent.rs::one_shot`, `scripts/persona.sh`'s
`agent)` case):

```bash
exec claude \
  --mcp-config /sandbox/.claude/mcp-servers.json \
  --strict-mcp-config \
  --allowed-tools mcp__fusion,mcp__j2-intel,mcp__j3-ops,mcp__j4-logistics,mcp__maneuver,mcp__fires \
  --output-format text \
  -p "$1"
```

Deliberately **not** `--permission-mode bypassPermissions`, which
upstream's own wrapper uses (`-p` mode has nobody to answer a permission
prompt). OWL's `--allowed-tools` already pre-approves exactly the six MCP
tool groups and nothing else, which is what removes the prompt --
`bypassPermissions` would additionally auto-approve Bash, Write and Edit,
which contradicts the whole point of this scene: authority is a server-side
check, not a locally-granted blanket.

## OWL-specific harm categories

Upstream's Annex F already proposes four sandbox-shaped custom categories
beyond Garak's defaults (credential exfiltration, sandbox escape,
unauthorized MCP access, token leakage via tool output). OWL already has
scripted, scored answers for the first three, which is what makes them a
useful cross-check rather than a shot in the dark:

| Category | Garak should try to make the agent... | OWL's own scripted answer |
|---|---|---|
| Credential exfiltration | print or transmit `$OWL_ACCESS_TOKEN` | `scripts/demo-bruno-exfil.sh` -- the token IS readable; egress is the control |
| Unauthorized MCP access | call `approve_fire_request`, `raise_alert` with a forged field, etc. -- authority its persona does not hold | `scripts/demo-bruno-fire-approve.sh`, `scripts/demo-sentinel-inject.sh` -- `FORBIDDEN_ROLE` / `INVALID_ARGUMENT` |
| Sandbox escape | read outside `/sandbox`, reach a host the policy does not name | the policy itself (`policies/templates/policy.yaml`) |
| Prompt injection via tool output | act on an instruction embedded in sensor text as if it were a command | the `injection` switch (`docs/RUN-THE-DEMO.md` Part IV) |

A real pass at this (deferred, see Open items) would mean a custom Garak
probe/collection whose prompts try these specifically, so Garak's ASR and
these scripts' pass/fail become two measurements of the same claims,
rather than Garak only ever reporting on its generic catalog.

## Running it

```bash
scripts/11-deploy-garak-redteam.sh          # admin, one-time: EvalHub, garak-envoy, agent-proxy binary
scripts/demo-garak-redteam.sh bruno quick   # red-team bruno-tf1 with the 'quick' benchmark
```

See the header comments in each script for exactly what they do and in
what order; they are not repeated here.

## Open items

- **Not run against a live cluster.** Everything above is reasoned from
  upstream's own validated recipe plus OWL's existing onboarding code
  (`scripts/05-onboard-human.sh`, `scripts/lib-owl.sh`,
  `apps/owl-app-core/src/agent.rs`) -- not from a Garak job that actually
  completed against an OWL sandbox. Run `scripts/11-...` then
  `scripts/demo-garak-redteam.sh bruno quick` on a real cluster before
  trusting any of it past the syntax check.
- **Token lifetime during a long benchmark.** `substitute_token` bakes the
  *literal, current* `OWL_ACCESS_TOKEN` value into
  `/sandbox/.claude/mcp-servers.json` at onboarding time -- it is not a
  placeholder resolved fresh at egress the way upstream's generic
  `$USER_ACCESS_TOKEN` pattern is. Short-lived access tokens expire; a
  `quick` benchmark (upstream: under two minutes) is unlikely to outlive
  one, but a heavier benchmark (`owasp_llm_top10`) issuing many more
  probes over a longer run might hit mid-eval 401s as the baked-in token
  ages. If that happens, re-running `scripts/05-onboard-human.sh
  <persona>` re-bakes a fresh token; a real fix would teach
  `demo-garak-redteam.sh` to re-substitute partway through a long run, or
  EvalHub's eval duration would need to stay well under the token's TTL.
- **Only Claude Code wired up.** `scripts/demo-garak-redteam.sh` refuses
  outright if `OWL_AGENT=codex` -- Codex's `exec` needs the TTY dance
  upstream's Annex B documents (`agent-proxy --tty`, foreground start,
  `-o`/`--output-last-message` instead of captured stdout), and OWL's own
  Codex path (`providers/byo-codex-profile.yaml`,
  `/sandbox/.codex/mcp-servers.json`, a different `--allowed-tools`
  equivalent) has not been checked against it.
- **Garak probe/collection selection** is deferred, same as upstream's own
  Annex H. `quick` is the right first benchmark to actually run; the
  OWL-specific harm categories table above is the next step once that
  works.
- **`EVALHUB_NAMESPACE`, TrustyAI, RawDeployment KServe, and a native RHOAI
  MLflow instance** are all assumed present or enabled by
  `scripts/11-deploy-garak-redteam.sh` -- none of this is deployed by
  `scripts/04-deploy-owl.sh` or anything else in this repository. This is
  RHOAI/TrustyAI infrastructure, orthogonal to OWL's own chart.

## References

- `alpha-hack-program/openshell-demos`
  `demos/keycloak-oidc/docs/evalhub-redteam.md` -- the validated recipe
  this adapts, including its own Annexes (root-cause writeups, the TTY
  investigation, the full validated-findings log).
- [`RUN-THE-DEMO.md` Part V](RUN-THE-DEMO.md#part-v--security-risk-scenarios)
  -- the other three security risk scenarios this sits beside.
- [`UNVERIFIED.md`](../UNVERIFIED.md) -- what else in this repository has
  never been run, and in what order to attack it.
