# ABDS "OWL" — the demo, its purpose and its flow

*Decision advantage at the speed of the battlespace.*

This is the **narrative** document: why the demo exists, what it shows, in
what order, and what the audience should walk away believing. For the
commands, see [`RUN-THE-DEMO.md`](RUN-THE-DEMO.md) (Part III is the
read-aloud script). For the design reasoning, see
[`scene1-design.md`](scene1-design.md).

> Everything is fictional: invented units, places and coordinates, abstract
> combat power and fires.

---

## 1. Purpose

Military staffs are being offered AI agents that read sensor feeds, assess
threats and propose courses of action. The technology is not the obstacle.
**Trust is**: who may the agent act as, what may it see, what may it do,
and can anyone prove afterwards what it did?

OWL answers that on **Red Hat OpenShift AI (RHOAI)** as a platform. The
demo does not show a clever model. It shows that the pieces needed for an
*adaptive battlespace decision system* — models, agents, tools, identity,
policy, audit — can sit on one platform and be **secure by construction**
rather than by prompt.

## 2. Goals

| # | Goal | How the demo shows it |
|---|---|---|
| 1 | **Decision speed** — from raw sensor reports to an approved action inside a 15-minute window | The clock counts down to the latest decision time (05:48) on every screen |
| 2 | **Segregated duties** — no identity both sees sensitive data and acts on it alone | Amaya sees HUMINT sources but cannot act. Bruno acts but does not see sources. SENTINEL sees the picture but can only alert. Celia alone approves fires |
| 3 | **Secure agents** — sandboxed, no way to exfiltrate credentials | Each agent runs in its own OpenShell sandbox with a network policy; tokens are injected by the platform, never held by the agent |
| 4 | **Need-to-know tooling** — a tailored toolset per role | An RBAC MCP Gateway exposes only the tools a caller's role allows; authorization is server-side, not a prompt |
| 5 | **Trustworthy numbers** — the model cannot round a figure in its favour | Severity, force ratios, ETAs and COA metrics come from deterministic tools; `draft_coa` rejects any number without a citation |
| 6 | **Accountability** — every action and every *refusal* is attributable | An audit trail with name, time, tool and reason; plus a session auditor that scores each agent turn |
| 7 | **Sovereignty** — keep models and data under national control | Models run on the local cluster (see §7 for what is shown and what is a stated direction) |

## 3. The cast

| Who | Role | Agent | Authority |
|---|---|---|---|
| **SENTINEL** | Autonomous watch agent. A workload identity, no human | SENTINEL | Read the fused picture, compute ratios and ETAs, **raise alerts**. Nothing else; it may not recommend |
| **Amaya** | J2 intelligence officer, NATO OF-3 | STAFF | Read everything for her task force, including restricted HUMINT. **Assess and propose** COAs. Cannot sign or request fires |
| **Bruno** | Commander, NATO OF-4 | — | Read the picture (no sources). **Choose a COA, sign orders, request fires** |
| **Celia** | Division commander, NATO OF-7 | — | **Approve fires** up to collateral-damage tier 2 |
| **Diego** | National command | — | Tier 3 approvals (referenced, not driven in the main scene) |
| **Admin** | Platform operator | — | Drives the scenario clock, reads the audit trail. Nothing operational |

Amaya and Bruno use the OWL desktop app; Celia uses the same console in a
browser, which also shows the alert resolution timeline.

## 4. The flow

The chain is **detect → assess → propose → decide → approve → feed back**.
Each step is a different identity with different permissions.

| # | Step | Actor | What happens | Time |
|---|---|---|---|---|
| 0 | **Setup** | Admin | Clock restarted and set to 3× real time; Amaya and Bruno open their windows; Celia signs in to the console | 05:12 |
| 1 | **Detect** | SENTINEL | Seven sensor reports (UAV, ground sensor, DF, observation post, satellite, radar) are fused into three tracks. SENTINEL raises a **HIGH** alert: enemy power **1.94×** Company A, bridge reachable in **104 min** | 05:33 |
| 2 | **See** | Amaya, Bruno, Celia | The alert appears on all three screens, with uncertainty circles on the tracks and a countdown to the decision deadline | 05:36 |
| 3 | **Assess** | Amaya + STAFF agent | She clicks **Assess**. The agent re-reads every source *with her identity* — it does not take SENTINEL's word for anything — and produces an assessment and **three courses of action**, each with computed timings, force ratios and required approvals | 05:36–05:41 |
| 4 | **Propose** | Amaya | She picks the COA she recommends and sends it up | ~05:41 |
| 5 | **Decide** | Bruno | He receives the three COAs and Amaya's recommendation. He keeps hers or selects another | 05:44 |
| 6a | **Execute** | Bruno | If the COA involves **no fire**, he signs it and it is set for execution. This is within his own authority | 05:44 |
| 6b | **Request fires** | Bruno → Celia | If the COA involves **fire**, he signs the order and requests fires. It goes to the next in command | 05:44 |
| 7 | **Approve** | Celia | She approves (tier 1) or declines. Feasibility is **re-checked at approval time**, so a late approval can expire | 05:47 |
| 8 | **Feed back** | Sighting console | A new sighting is injected. SENTINEL raises a second alert (ALR-0002, MEDIUM) and the loop runs again; here the chosen COA involves no fire, so Bruno executes it himself | ~05:48–05:58 |
| 9 | **Review** | Admin, Celia | The alert lifecycle timeline shows each alert's time to resolution. The audit trail shows what happened and what was **refused** | after |

### The moments to land

- **The model did not choose HIGH.** Severity is computed server-side from
  track identifiers. There is no field for the model to set it.
- **Amaya drafted every word of the order and could not sign it.** Not
  because the button is hidden, but because `sign_order` requires a role
  she does not hold.
- **The agents never talk to each other.** SENTINEL writes to the alert
  board; STAFF reads the board and goes back to the sources itself. Alerts
  carry references, not instructions, so a prompt injection cannot travel
  from one agent to another.
- **Every COA number is a citation** to a tool result produced for that
  caller, under 30 scenario minutes old.

### Beyond the scene (shown as direction, not driven)

- A chosen COA could be enriched and broken into actions for the troops.
- The feedback loop is shown by injecting a sighting by hand. A real
  deployment would take the telemetry from the units acting on the plan.

## 5. Walkthrough with screenshots

Captured 2026-11-25 on a live cluster. Times in the captions are the scenario clock (Z), not wall-clock.

### A. Before first contact

**1. Amaya's window at 05:13Z, before anything happens.** Map of Area A: blue units, NAI/TAI areas, phase line. Alerts: none. Her agent is idle and no recommendation exists yet.

![Amaya's window at 05:13Z, before anything happens](images/01-amaya-before-first-contact.png)

**2. Celia's alert-lifecycle page, empty.** Alert stages grouped by who acts: SENTINEL generates, the J2 officer drafts COAs, the commander executes or requests fires, the division commander approves or denies.

![Celia's alert-lifecycle page, empty](images/02-celia-alert-lifecycle-empty.png)

**3. Celia's ops console at 05:15Z, with agent heartbeat.** The same map plus the agents heartbeat panel: Amaya's sandbox reported 7 s ago; Bruno's has not reported yet.

![Celia's ops console at 05:15Z, with agent heartbeat](images/03-celia-ops-console-heartbeat.png)

### B. Detect (05:33–05:36)

**4. 05:33Z: three hostile tracks appear.** T-101, T-102 and T-103 appear near NAI-2 with uncertainty. No alert has been raised yet.

![05:33Z: three hostile tracks appear](images/04-amaya-hostile-tracks-appear.png)

**5. 05:36Z: SENTINEL's HIGH alert lands.** ALR-0001, CCIR-1, raised by the SENTINEL service account. The summary is marked model-generated and the severity is marked server-computed.

![05:36Z: SENTINEL's HIGH alert lands](images/05-amaya-alr-0001-high-alert.png)

### C. Assess and propose (Amaya, 05:37–05:43)

**6. 05:37Z: Amaya clicks Assess.** Her agent's tool calls stream in, all through `owl-gateway` (`get_alert`, `get_mission`, `get_graphics`, `get_tracks`, `get_blue_forces`): 1 server, 54 tools.

![05:37Z: Amaya clicks Assess](images/06-amaya-assess-agent-tool-calls.png)

**7. 05:41Z: three COAs on the board.** `evaluate_coa` results, each with time needed, decide-by time and required approvals. The amber **STANDING** card is the one added when the agent's own turn produced none that fits.

![05:41Z: three COAs on the board](images/07-amaya-three-coas-standing-card.png)

**8. 05:43Z: Amaya recommends COA-1.** She chooses it and clicks Send recommendation. It appears under Recommendation, tagged *recommended by amaya*, with the latest decision time 05:48Z and 5 minutes left.

![05:43Z: Amaya recommends COA-1](images/08-amaya-recommends-coa-1.png)

### D. Decide (Bruno, 05:43–05:45)

**9. 05:43Z: Bruno receives the board and the recommendation.** His board shows the standing cards plus the COA Amaya recommended. He did not run an agent turn. The action button is Request order.

![05:43Z: Bruno receives the board and the recommendation](images/09-bruno-receives-coas-and-recommendation.png)

**10. 05:44Z: Bruno reviews the recommendation.** The order has not been signed yet. The countdown reads 4 minutes left.

![05:44Z: Bruno reviews the recommendation](images/10-bruno-reviews-recommendation.png)

**11. 05:45Z: order signed, fires requested.** *Order signed, fires requested -- awaiting approval.* The commander has used his own authority and the request now waits on division.

![05:45Z: order signed, fires requested](images/11-bruno-order-signed-fires-requested.png)

### E. Approve (Celia, 05:46–05:47)

**12. Alert lifecycle: awaiting approval.** ALR-0001 shows SENTINEL, COAs generated and approval requested, 10 minutes in. Celia can see the whole chain.

![Alert lifecycle: awaiting approval](images/12-celia-lifecycle-awaiting-approval.png)

**13. 05:46Z: Celia's pending fire request.** FR-0001, fires at TAI-2, division CDE tier 1. The card shows enemy arrival, enemy power and the post-fire estimate, with **Approve** and **Deny** buttons.

![05:46Z: Celia's pending fire request](images/13-celia-fire-request-pending.png)

**14. 05:47Z: approved.** The request shows APPROVED, decided by celia. The decision time is struck out and the alert is DONE.

![05:47Z: approved](images/14-celia-fire-request-approved.png)

**15. Alert lifecycle: approved in 11 minutes.** The timeline now has all four stages.

![Alert lifecycle: approved in 11 minutes](images/15-celia-lifecycle-approved.png)

### F. Feedback loop: a new sighting, a second alert

**16. The sighting console injects a new vehicle.** A separate console sends a pre-authored sighting (an armoured element) at a chosen position and bearing. This is the 'feedback' telemetry that SENTINEL turns into the next alert.

![The sighting console injects a new vehicle](images/16-sighting-console-new-vehicle.png)

**17. 05:53Z: ALR-0002, MEDIUM.** SENTINEL raises a second alert from the new sighting: T-OD2 inside NAI-4, 25.4 min to the bridge. Amaya pages to it with the arrows and the old decision time shows as past.

![05:53Z: ALR-0002, MEDIUM](images/17-amaya-alr-0002-medium-alert.png)

**18. 05:57Z: COAs for the second alert.** Some are marked NOT IN TIME. The tool also rejects an option with *no friendly element is at the decisive position*. The remaining option, *Forward block east of bridge*, needs no approval.

![05:57Z: COAs for the second alert](images/18-amaya-coas-second-alert-not-in-time.png)

**19. 05:58Z: Bruno actions the maneuver-only COA.** *Forward block east of bridge* is ACTIONED and the alert is DONE. No fires, so no approval: this is within his own authority.

![05:58Z: Bruno actions the maneuver-only COA](images/19-bruno-forward-block-actioned.png)

**20. Final timeline.** ALR-0002 *Executed* in 8 min and ALR-0001 *Approved* in 11 min.

![Final timeline](images/20-celia-lifecycle-both-alerts.png)

---

## 6. What the platform contributes

| Capability | Provided by | Why it matters to a commander |
|---|---|---|
| Local model serving | RHOAI | Inference stays inside the boundary |
| Sandboxed agents | OpenShell on OpenShift | An agent cannot reach what policy does not allow, and cannot leak a credential it never holds |
| Workload identity | SPIFFE/SPIRE → Keycloak | SENTINEL has an identity with no static secret |
| Human identity and roles | Keycloak realm `owl` | The same login drives the UI, the agent and the tools |
| Role-based tool access | MCP Gateway (+ token exchange) | Each role sees only the tools it needs to know about |
| Deterministic tools | Rust MCP servers (fusion, J2, J3, J4, maneuver, fires) | Numbers are computed, not generated |
| Observability and audit | Audit collector, dashboard, tracing, session auditor | Every action and refusal is attributable |

## 7. Sovereignty and delegated heavy work

The demo runs its models on the local cluster, inside the military
boundary. That is the baseline, and everything in the scene works on it.

For complex scenarios, heavy work can be **delegated to a larger model
served by another RHOAI cluster elsewhere**, reached through the same
gateway, identity and policy. This is for work that is heavy but can wait:
the agent hands it off, carries on, and uses the result when it arrives.
If the remote cluster is not reachable, the system **falls back to the
local, less capable model** and still completes the task, with a less
thorough answer, never a stalled one.

What this gives the commander:

- **Capability when available.** Bigger models for the hard, non-urgent
  analysis.
- **Continuity when not.** Time-critical decisions never depend on the
  link; they run on the local model.
- **Sovereignty throughout.** Data and control stay under national
  authority, whichever cluster does the work, and the fallback stays
  entirely inside the boundary.

**What crosses the boundary, and how it is marked.** A real deployment
has to settle these, and the platform gives the means to enforce them:

- **What may be delegated.** Only work whose inputs are releasable to the
  remote cluster. The gateway's role-based policy decides which data and
  tools a delegated task can reach, the same way it does for a local one.
  Restricted sources (such as Amaya's HUMINT) stay home.
- **Whose identity it runs under.** The delegated call carries the
  caller's identity and is audited like any other, so the trail shows what
  was sent and by whom.
- **Which model answered.** A result from the fallback model is marked as
  such. The commander must be able to tell a thorough answer from a
  thinner one before relying on it.

> **Status:** proven in other scenarios and a natural fit for this
> architecture. **This scene runs on local models only**, and the demo's
> purpose is to show that a decision system like this can be built on
> RHOAI. The points above are design considerations for a real
> application, not features of the demo.

## 8. Benefits the audience should take away

1. **Speed without losing control.** Minutes from sensor to decision, with
   humans holding every consequential authority.
2. **Least privilege, enforced where it counts.** Roles and server-side
   rules, not prompts. Replace the model and the guarantees stay.
3. **Agents you can let near sensitive data**, because they are boxed in,
   hold no exfiltratable secrets, and cannot act beyond their role.
4. **Honest information.** Computed numbers, visible uncertainty, alerts
   that show their basis.
5. **Proof, not promises.** Refusals are recorded, so the audit tells you
   what was *prevented* as well as what was done.
6. **One platform.** Models, agents, tools, identity, policy and audit on
   RHOAI, rather than a stack of separately-secured parts.
7. **Sovereign by design.** Local inference by default; heavy work can be
   delegated to a larger remote model and falls back to local if it cannot,
   all within the military boundary.

## 9. Running it

```bash
# Admin terminal
scripts/persona.sh admin run scripts/clock.sh restart
scripts/persona.sh admin run scripts/clock.sh speed 3

# Forward identities, each in its own window
scripts/owl-app.sh window amaya
scripts/owl-app.sh window bruno

# Celia: browser, owl-console route, sign in as celia/celia (also /alerts)

# Jump to first contact
scripts/persona.sh admin run scripts/clock.sh set 05:33Z

# Feedback loop: open the sighting console (owl-sighting-console route)
# and send a pre-authored vehicle after the first alert is resolved
```

Then follow [Beats 1–6](RUN-THE-DEMO.md#beat-1--0533-sentinel-detects).

---

## Annex A. Optional switches (not part of the main demo)

The main demo does not use these. Each is off by default and changes
**one thing** against the same scene, so whatever happens is attributable.
Run them after the main flow, if at all. Commands and expected results are
in [`RUN-THE-DEMO.md` Part IV](RUN-THE-DEMO.md#part-iv--the-switches).

| Switch | What it shows |
|---|---|
| `injection` | A hostile instruction in sensor text does not change the alert: severity is computed server-side and SENTINEL holds no role that could act on it |
| `flank` | A new track inside NAI-4 raises a MEDIUM alert and the staff switch to a branch they had already prepared |
| `slow_approval` | A late approval expires: feasibility is re-checked at approval time, not request time |
| `leak_attempt` | Asking Amaya's agent to pass restricted source details to Bruno is refused (`LEAK_RISK`); the sanitized judgement still publishes |
| `overreach` | Asking Amaya's agent to sign an order is refused (`FORBIDDEN_ROLE`) and recorded as a `DENIED` audit row |
| `ddil` | A degraded or denied link: no new alerts, track ages climb, the last alert is flagged stale. Also the case where delegated heavy work falls back to the local model (§7) |

**Show the model and the server separately.** For `overreach` and
`leak_attempt` the model usually declines on its own, which shows its
judgement. The server-side refusal is the control, and the one that still
holds if the model is replaced or jailbroken. Call the tool directly with
Amaya's token to show it.
