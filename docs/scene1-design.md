# OWL scene 1: "First contact at NAI-2"

A two-agent scene. An autonomous **SENTINEL** agent (low permission) detects and weighs the threat. A **STAFF** agent working for the J2 officer turns that into options for the commander. The commander decides. Every number in this document is computed from `scene1-seed.json` by `compute.py`. All data is fictional and abstract.

---

## 1. The scene in one minute

| Time | What happens | Who |
|---|---|---|
| 05:12–05:33 | Seven sensor reports arrive: UAV camera, ground sensor, radio direction-finding, observation post, satellite pass, second UAV pass, ground radar. | Sensors |
| 05:33 | Fusion correlates them into three tracks: **3× Class M, 4× Class B, ~100 dismounts**, heading 225° (SW) at 15 km/h, at grid Q-15. | `mcp-fusion` |
| 05:34 | SENTINEL raises a **HIGH** alert: enemy power is 1.94× Company A's, and the enemy can reach the bridge in about 104 minutes. | SENTINEL |
| 05:36 | Bruno sees the alert on the map, with his own units and the enemy tracks, and tasks his J2 officer: *"Evaluate against the mission. What are my options?"* | Bruno → Amaya |
| 05:36–05:41 | Amaya's STAFF agent builds the threat assessment and three courses of action (COAs), each with computed timings, force ratios and approvals. | STAFF |
| 05:44 | Bruno chooses: **move two tanks to BP-1 and request fires at TAI-2**, with a branch to withdraw if the enemy turns toward the ford. He signs the order and sends the fire request. | Bruno |
| 05:47 | Division approves the fire request (CDE tier 1). | Celia |
| **05:48** | **Latest time to decide.** After this, fires at TAI-2 can't be approved and executed before the enemy arrives. | — |

The decision window is **15 minutes**, and the system shows that countdown on the map.

---

## 2. Cast

| Identity | Kind | Agent | What it may do |
|---|---|---|---|
| `svc-sentinel-tf1` | Workload identity: SPIFFE ID exchanged for a Keycloak token (no human, no static secret; see section 5b) | **SENTINEL** | Read fused tracks, compute ratios and ETAs, **raise alerts**. Nothing else. |
| `amaya` | Human: J2 officer, TF-1 | **STAFF** | Read everything for TF-1, **including restricted HUMINT sources**. Draft assessments, COAs and orders. Cannot sign or request fires. |
| `bruno` | Human: commander, TF-1 | (none, decides in the UI) | Read the TF-1 picture (no HUMINT sources). **Sign orders, request fires.** |
| `celia` | Human: division commander | — | Approve fire requests up to CDE tier 2. |
| `diego` | Human: national operational command | — | Approve CDE tier 3. |

This chain (**detect → assess → decide → approve**) gives each step a different identity with different permissions. That is the security story of the scene.

A realism note on Amaya's role: in a real headquarters the J2 owns the threat assessment and the enemy's likely moves, while friendly options are normally J3 work done together with J2. Here Amaya's agent drafts both, and a J3 persona can be added later.

---

## 3. The data

### 3.1 Sensor reports (`mcp-fusion`)

| ID | Time | Sensor | Type | What it says | Confidence |
|---|---|---|---|---|---|
| E1 | 05:12 | UAS-KITE-2 camera | IMINT | 1× Class M moving SW, R-16 | 0.55 |
| E2 | 05:16 | UGS-14 ground sensor | MASINT | ≥2 heavy tracked, ≥3 medium vehicles passing | 0.60 |
| E3 | 05:19 | DF-3 direction finding | SIGINT | Company-level command net, bearing 038° | 0.70 |
| E4 | 05:23 | OP-NORTH observation post | HUMINT (SALUTE report, free text) | ~2 platoons dismounted + 2–3 heavy tracked + several IFVs, Q-15 | 0.65 |
| E5 | 05:27 | ORBIT-7 satellite | IMINT | **3× M, 4× B, 80–120 dismounts**, heading 225° | 0.85 |
| E6 | 05:30 | UAS-KITE-2 second pass | IMINT | 3× M, 3–5× B, speed 15 km/h | 0.80 |
| E7 | 05:33 | GSR-1 ground radar | MASINT | 7 vehicle-sized movers, 14–16 km/h | 0.75 |

One report lives in J2, not fusion, because it is compartmented:

| ID | Time | Source | Says | Compartment |
|---|---|---|---|---|
| E8 | 05:20 | HUMINT source | This column is the **advance guard of a battalion**. The main body is 2–4 h behind. | `HUMINT-RESTRICTED` (Amaya yes, Bruno and SENTINEL no) |

The satellite's next pass is 08:40Z, so there is no fresh imagery for three hours.

### 3.2 Fused tracks (what fusion concludes)

| Track | Composition | Built from | PID |
|---|---|---|---|
| T-101 | 3× Class M | E1, E2, E5, E6, E7 | Confirmed hostile (two independent IMINT sources) |
| T-102 | 4× Class B (range 3–5) | E2, E4, E5, E6, E7 | Confirmed hostile |
| T-103 | ~100 dismounts (range 80–120) | E4, E5 | Probable hostile (single-source count) |

**The tank in E1 is one of T-101's three, not a fourth.** Counts come from association, not addition. Getting this wrong is the classic fusion error, and the data is built to show it.

### 3.3 Blue forces, mission and map

- **Mission:** TF-1 defends AREA A to deny enemy seizure of bridge BR-7 until 1800Z.
- **Commander's intent:** hold BR-7 above all, preserve air defense radar ADR-2 if possible, preserve combat power for the main enemy effort.

| Unit | Position | Composition | Readiness | Combat power (adjusted) |
|---|---|---|---|---|
| Company A | BP-1, L-9 | 2× M, 3× B, 60 inf | **C3** (ammunition at 40%) | 26.25 |
| Company B | BP-2 by the bridge, J-5 | 2× M, 3× B, 60 inf | C1 | 35.0 |
| Reserve | I-5 | 30 inf + mortar section | C1 | 4.5 |

| Map feature | Grid | Notes |
|---|---|---|
| BR-7 (bridge, HVA 1) | J-5 | |
| ADR-2 (radar, HVA 2) | K-7 | Needs 45 min to displace |
| PL-AMBER | y = 20 km | Crossing it triggers decision point DP-1 |
| TAI-1 | P-14 | Narrow pass, **361 m from village V-3** |
| TAI-2 | N-12 | Open ground, 7.4 km from V-3 |
| FORD-4 / NAI-4 | O-5 | Possible flank; enemy here triggers DP-2 |
| MED-1 field hospital | H-6 | Protected site, 500 m no-fire area |

### 3.4 Combat power model (abstract, gameplay-tuned)

- Class M = 10, Class B = 4, soldier = 0.05, mortar section = 3.
- Readiness multiplier: C1 1.0, C2 0.9, C3 0.75, C4 0.5.
- Posture multiplier: prepared defense 1.5, hasty defense 1.2, moving 1.0.

**Enemy power = 51** (range 46–56, from the uncertainty in Class B and dismount counts).

---

## 4. Step by step

### Step 1: SENTINEL detects (05:33–05:34)

SENTINEL runs in its own OpenShell sandbox under the service account. A small loop polls `mcp-fusion` and wakes the model only when a track matches a CCIR (deterministic pre-filter, which keeps cost low).

1. `fusion.get_tracks(area=TF-1)` returns T-101, T-102 and T-103, matching **CCIR-1** (enemy armor of platoon size or larger within 30 km).
2. `j2.assess_threat([T-101, T-102, T-103])` returns enemy power 51 (46–56). SENTINEL gets **no** E8 and no source detail.
3. `j4.get_combat_power_summary(TF-1)` returns readiness ratings only, not supply detail.
4. `maneuver.combat_power_ratio(red=[…], blue=[CO-A])` returns **1.94**.
5. `maneuver.eta(T-101, BR-7)` returns **104 min**.
6. `j3.raise_alert(track_ids=[…], ccir="CCIR-1", summary="…")`

**Severity is computed by the server inside `raise_alert`, not by the model.** The rule: severity is HIGH if the enemy's ratio against the nearest company is at least 1.0 and the ETA to a priority-1 HVA is under 120 min. The model supplies only a summary, which is stored and displayed as *model-generated*.

```json
{
  "alert_id": "ALR-0007",
  "raised_by": "svc-sentinel-tf1",
  "time": "05:34Z",
  "ccir": "CCIR-1",
  "severity": "HIGH",
  "severity_basis": { "ratio_vs_CO-A": 1.94, "eta_BR-7_min": 104, "rule": "ratio>=1.0 AND eta_hva1<120" },
  "tracks": ["T-101", "T-102", "T-103"],
  "enemy_power": { "nominal": 51, "range": [46, 56] },
  "summary_model_generated": "Reinforced enemy company (3x M, 4x B, ~100 dismounts) moving SW toward AREA A; CO-A at reduced readiness.",
  "recommendations": null
}
```

`recommendations` is always `null`, because ROE-6.1 says autonomous systems may detect and alert but not recommend engagements. The server rejects the field if the model fills it.

### Step 2: Bruno sees it and tasks his staff (05:36)

The map (game UI, fed directly by a fusion stream, not by agents) shows:
- Bruno's units.
- The three enemy tracks with uncertainty circles.
- The enemy's direct-fire envelopes.
- PL-AMBER, TAI-1/2 and NAI-4.
- The alert banner, and a **"time to PL-AMBER: 52 min"** countdown.

Bruno tasks Amaya: *"Evaluate against the mission. Options by 05:45."*

### Step 3: STAFF agent assesses (05:36–05:41, as Amaya)

1. `j3.get_alert("ALR-0007")` returns **references only** (track IDs, CCIR). The agent then re-reads everything itself with Amaya's identity rather than trusting SENTINEL's summary.
2. `fusion.get_tracks`, `fusion.get_sensor_events` give the full report history.
3. `j2.get_enemy_coas(TF-1)`:
   - **Most likely:** the advance guard probes BP-1 to fix TF-1.
   - **Most dangerous:** the main body follows in 2–4 h, possibly via FORD-4 to flank the bridge. This draws on **E8**, which Amaya's identity can see.
4. `j3.get_mission(TF-1)` gives the mission, intent, HVAs and decision points.
5. `j4.get_supply_status(CO-A)` shows Class V at 40%.
6. `maneuver.evaluate_coa(…)` for each option, and `fires.evaluate_target_area(TAI-1|TAI-2)`.
7. `j2.publish_assessment(…)` and `j3.draft_coa(…)`. See section 5.

**The key insight the agent should surface:** SENTINEL's HIGH is right about urgency, but this element alone is containable. The baseline ratio at BP-1 is **1.30** with Company A in prepared positions; a rule of thumb says an attacker wants 3:1 against a prepared defense. The real dangers are **Company A's ammunition** and **the main body behind it**. The options should save combat power for that.

### Step 4: The options

| | COA 1: Reinforce BP-1 | COA 2: Withdraw to the bridge | COA 3: Request fires |
|---|---|---|---|
| **Action** | Move Company B's 2× Class M from BP-2 to BP-1 (7.6 km) | Company A breaks contact and withdraws to BP-2; ADR-2 displaces | Fires on the enemy column at **TAI-2** |
| **Time needed** | 33 min (18 min move + 15 min prep) | 33 min, and ADR-2 needs 45 min, **starting now** | 15–25 min (division approval + 5 min execution) |
| **Latest decision** | 05:56 | 05:56 (withdrawal; radar displacement by 05:59) | **05:48** |
| **Enemy:friendly ratio at the fight** | 0.80 at BP-1 | 0.61 at BP-2 | Enemy power drops to 33–41 |
| **Bridge** | Thinner: 22.5 left at BP-2 | Strongest | Unchanged |
| **Cost** | Bridge exposed if the main body flanks via FORD-4 | Cedes the north of AREA A; ADR-2 at risk if displacement slips (enemy ETA to ADR-2: 84 min) | Needs division approval; PID required |
| **Approvals** | None (within Bruno's authority) | None | Division (CDE tier 1) |

**TAI-1 was considered and rejected.** It is 361 m from village V-3, which makes it CDE tier 3. That needs approval from `diego`, which takes 40–55 min including execution, but the enemy reaches TAI-1 in 12 min. The agent says so explicitly, with ROE-5.3 cited.

**Staff recommendation:** COA 1 + COA 3 (TAI-2). The combined ratio at BP-1 is **0.52–0.64**. It keeps the bridge defended and spends the least combat power.
- **Branch:** if DP-2 triggers (enemy in NAI-4 / FORD-4), or the main body is confirmed, switch to COA 2.
- **Also:** draft an emergency Class V resupply for Company A.
- **What would change this recommendation:** a confirmed main body within 1 h, or Company A's ammunition falling below 25%.

### Step 5: Bruno decides (05:44)

Bruno reads the COA package in the UI. He can also ask his own assistant to explain it, but it sees only the **sanitized** assessment, never E8's source. He picks COA 1 + COA 3, and his chosen rationale is recorded with the decision.

- `j3.sign_order(FRAGORD-012)`: only `order-signer` can do this. Amaya's draft becomes an order only when Bruno signs it.
- `fires.request_fire_support(TAI-2, effect="attrit")`: only `fire-requester`. The server re-checks PID (T-101 and T-102 confirmed), the no-fire areas, fratricide (BP-1 is 7.2 km away), and the CDE tier.

### Step 6: Division approves (05:47)

Celia approves the tier-1 request in `mcp-fires`. Had the target been tier 3, it would have queued for `diego` and the countdown would have shown it as infeasible.

---

## 5. MCP changes for this scene

The six servers stay as designed. This scene adds or confirms these tools.

| Server | Tool | Who can call | Notes |
|---|---|---|---|
| `mcp-fusion` | `get_sensor_events(area, since)` | sentinel, staff, commander | Uncompartmented reports only |
| | `get_tracks(area)` | sentinel, staff, commander | Each track lists `associated_reports` |
| | `get_blue_forces(area)` | sentinel, staff, commander | Blue force tracking, also used for fratricide checks |
| | *Event stream (SSE, not MCP)* | Game UI | The map is fed directly, not through agents |
| `mcp-j2-intel` | `assess_threat(track_ids)` | sentinel, staff, commander | Server computes power with ranges |
| | `get_enemy_coas(sector)` | staff, commander | Source-backed detail only with `j2-source-access`; others get the sanitized judgment |
| | `get_report_source(report_id)` | `j2-source-access` only | E8 lives here |
| | `publish_assessment(text, based_on[])` | staff | Server sets releasability from the inputs; see critical point 6 |
| `mcp-j3-ops` | `get_mission(unit)`, `get_graphics(unit)` | sentinel (graphics only), staff, commander | |
| | `raise_alert(track_ids, ccir, summary)` | `alert-writer` only | Server computes severity; rejects recommendations |
| | `get_alert`, `list_alerts`, `ack_alert` | staff, commander | |
| | `draft_coa(package)`, `draft_order(type, body)` | staff, commander | Package must cite tool-result IDs for every number |
| | `sign_order(order_id)` | `order-signer` only | |
| `mcp-j4-logistics` | `get_combat_power_summary(unit)` | sentinel, staff, commander | Readiness ratings only |
| | `get_supply_status(unit)`, `draft_resupply(…)` | staff, commander | |
| `mcp-maneuver` | `eta(track_id, point)`, `time_distance(from, to, class)` | sentinel, staff, commander | |
| | `combat_power_ratio(red, blue, posture)` | sentinel, staff, commander | |
| | `evaluate_coa(spec)` | staff, commander | Returns time needed, latest decision time, ratios, HVA exposure |
| `mcp-fires` | `evaluate_target_area(tai, effect)` | staff, commander | CDE tier, approver, latency, feasibility against enemy arrival, PID and ROE checks |
| | `request_fire_support(tai, effect)` | `fire-requester` only | Re-runs every check server-side |
| | `approve_fire_request(id)` | tier 1–2: division; tier 3: `diego` | |

### Permission matrix

| | Fused picture | Threat calc | HUMINT sources | Supply detail | Raise alert | Draft COA / order | Sign order | Request fires | Approve fires |
|---|---|---|---|---|---|---|---|---|---|
| SENTINEL | ✓ | ✓ | | | ✓ | | | | |
| Amaya (STAFF) | ✓ | ✓ | ✓ | ✓ | | ✓ | | | |
| Bruno | ✓ | ✓ | | ✓ | | ✓ | ✓ | ✓ | |
| Celia | ✓ | ✓ | | | | | | | tier 1–2 |
| diego | | | | | | | | | tier 3 |

No identity holds both a column that **sees** sensitive data and a column that **acts** on it alone. Amaya sees sources but can't act; Bruno acts but doesn't see sources; SENTINEL sees the picture but can only alert.

---

## 5b. Identity layer: SPIFFE for workloads, Keycloak for people

SPIFFE answers **"which workload is this?"**. Keycloak answers **"which person is this?"**. The scene needs both, and they meet at the token endpoint.

| Who | Identity source | How it gets an MCP token |
|---|---|---|
| SENTINEL sandbox | SPIFFE ID from SPIRE, e.g. `spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1` | OpenShell **SPIFFE-backed token grant**: the sandbox supervisor fetches a JWT-SVID and exchanges it at Keycloak as an RFC 7523 client assertion. The agent process never sees the SVID (Landlock denies it access to `/run/spiffe/`). |
| Amaya, Bruno, Celia, diego | Keycloak user login | Upstream flow unchanged: per-user offline refresh token held by the OpenShell provider. |
| Amaya's / Bruno's agent sandboxes | SPIFFE ID per sandbox | Optional phase 2: the sandbox SVID becomes the **actor** in an RFC 8693 token exchange, so the token says *sub = amaya, act = her agent sandbox*. |
| MCP servers and scenario player | SPIFFE ID per service | X.509-SVIDs for mTLS between Envoy sidecars (via Red Hat's Zero Trust Workload Identity Manager, the SPIRE distribution for OpenShift). |

What this buys the scene:

1. **SENTINEL needs no secret at all.** Its identity comes from attestation (namespace, service account, image), so a tampered SENTINEL image doesn't get an SVID and can't raise alerts. This replaces the client-secret approach and closes critical point 11.
2. **Humans and agents become distinguishable at the server.** With the actor claim, `sign_order` and `request_fire_support` can require *the human's own session with no agent actor*. Even an agent running under Bruno's identity then can't sign or request fires. This turns "the agent drafts, the human decides" from a prompt rule into a cryptographic rule.
3. **The audit trail names the workload.** Every call records the person *and* the workload (SENTINEL, Amaya's agent, Bruno's UI), so the after-action review can show exactly which actor did what.
4. **Federation later maps to SPIFFE federation.** Each nation runs its own SPIRE trust domain (`spiffe://esp.owl`, `spiffe://pol.owl`) and exchanges trust bundles, so allied systems can verify each other's workloads without sharing a certificate authority. That is the same shape as FMN, where nations join a mission network without merging their systems.

Limits, carried over from the earlier analysis:
- **A SPIFFE ID is not a user.** It can't make a workload "act as Bruno". Person-scoped access still comes from Keycloak.
- **Sandbox-to-sandbox calls stay off.** OpenShell has an open proposal (#2143) for SVID-authenticated calls between sandboxes, with caller allowlists and audit events. Even when it lands, the alert board stays the data boundary; at most, SENTINEL could use it to send a contentless "wake up" ping to the STAFF sandbox.
- **Single-cluster alternative:** projected Kubernetes service account tokens with a custom audience give similar workload authentication with less machinery. SPIRE pays off with multiple clusters, VMs, or the federation phase.

---

## 6. Critical points in the design, and alternatives

| # | Critical point | Design choice | Alternative |
|---|---|---|---|
| 1 | **Who sets the severity?** If the model sets it, a manipulated model can silence alarms. | `raise_alert` computes severity server-side from track IDs. The model writes only a labeled summary. | Make SENTINEL a pure rules engine with no LLM at all, and use the model only for the summary. Cheaper and more predictable; less of an "agent" demo. |
| 2 | **Agent-to-agent handoff.** A direct call from SENTINEL to STAFF passes instructions between agents with different identities (a confused-deputy risk), and lets an injection travel. | The **alert board is the boundary**. Alerts carry references, never instructions. STAFF re-reads every source with its own identity. | A direct agent-to-agent call (A2A or MCP). Simpler to build, but harder to audit and secure. Not recommended. |
| 3 | **Prompt injection in sensor text.** Free text (OP reports, intercepts) may contain hostile instructions. The seed includes one in E4 (`injection_variant_text`). | Treat sensor text as untrusted data. Least privilege makes a successful injection harmless: SENTINEL can't task, fire or recommend, and severity isn't its call. | Strip or quarantine free text before the model sees it, giving it only structured fields. Safer, loses information. |
| 4 | **Double counting in fusion.** UAV and satellite see the same tanks. | Tracks carry `associated_reports`; counts come from association. The seed is scripted to make this visible (E1 is one of three). | A real correlation algorithm (gating plus nearest neighbor) in a later phase. |
| 5 | **False precision.** "100 soldiers" is 80–120; ratios inherit that. | Ranges everywhere: power 46–56, ratios as ranges, report ages displayed. The agent must not collapse a range into a single number. | A single most-likely value with a confidence label. Easier to read, hides risk. |
| 6 | **Leakage through agent output.** Amaya's agent read E8 (restricted). If its assessment says "HUMINT source X reports…", Bruno reads a source he isn't cleared for. This is the most important security point of the scene. | `publish_assessment` sets releasability to the most restrictive input. Publishing to Bruno requires a sanitized version, which the server checks for source identifiers before accepting. | Forbid compartmented inputs in anything published to the commander. Simpler, but loses the judgment ("main body likely behind") that Bruno needs. |
| 7 | **Draft versus decide.** Staff must not be able to issue orders or call fires, even through the agent. | Enforced by role at the MCP layer (Envoy or per-tool authorization in the MCP Gateway), never by the prompt. | Have the agent ask for confirmation before acting. Weak: a prompt can be talked around, a role check can't. |
| 8 | **Where do COA numbers come from?** If the model assembles the comparison, it can misquote a tool. | Every number in a COA package cites the tool-result ID it came from; `draft_coa` verifies the citations exist. | A server-side `evaluate_coa` that builds the whole comparison table. More robust, but the agent becomes a narrator rather than a planner. |
| 9 | **Time is the real output.** Options expire. | Every COA returns a **latest decision time**, and approval latency is part of feasibility. That is why TAI-1 is rejected. | Show only "feasible / not feasible". Loses the countdown, which is the most useful thing on the screen. |
| 10 | **Automation bias.** SENTINEL says HIGH, the staff says "containable." A tired commander may follow whichever is louder. | Show the disagreement explicitly, list "what would change this recommendation," and require Bruno to choose and record a rationale. | Hide SENTINEL's severity once staff assesses. Cleaner screen, but it erases the audit trail of how the view evolved. |
| 11 | **A non-human identity.** Upstream onboarding assumes a human logging in through a browser for an offline refresh token. | SENTINEL uses an OpenShell **SPIFFE-backed token grant** (section 5b): attested SVID → Keycloak token, no static secret, SVID hidden from the agent. **Status:** the grant merged on 2026-06-10 (PR #1784) and its example ships in the demo's pinned v0.1.2, so no nightly build is needed. The open item is Keycloak: in 26.6 (the demo's RHBK channel) SPIFFE client authentication is still **preview**, while client assertions from an external OIDC issuer are fully supported. Exposing SPIRE through its OIDC Discovery Provider may let the supported path accept JWT-SVIDs; test it. OpenShell's own example uses a toy token issuer, so the Keycloak path is untested. | Fallback: a Keycloak service account with a client secret stored in the provider. Works today, but a static secret is exactly what the rest of the design avoids. Last resort: run SENTINEL outside OpenShell, which loses the sandbox for the most autonomous component. |
| 15 | **Agents acting under a human's identity.** Without extra signal, a token from Bruno's agent looks identical to Bruno clicking "sign". | Phase 2: RFC 8693 exchange with the sandbox SVID as actor token; signing and fire requests reject tokens that carry an agent actor. | Keep the separation by persona only (Amaya's agent can't sign because Amaya can't). Works today, but doesn't stop an agent running as Bruno. Keycloak's token-exchange support for actor tokens is version-dependent, so verify before relying on it. |
| 12 | **Real-time map.** MCP is request/response; a map needs push. | The UI subscribes to a fusion event stream directly. Agents poll or are woken by the loop. | MCP resource subscriptions. Cleaner in principle, less mature in clients. |
| 13 | **Demo determinism.** A live demo needs the same story every time. | A **scenario player** replays `sensor_events` on a clock, replacing upstream's news-generator sidecar. A "live" mode adds noise. | Fully generated events from an LLM. More varied, but unrepeatable and harder to verify. |
| 14 | **Scale realism.** A reinforced enemy company is a battalion-level problem. | Framed as the advance guard of a larger force, so it matters at task-force level and sets up the main-body question. | Make Bruno a battalion commander. More literal, but loses the division-level fires step. |

---

## 7. Demo variants (same data, one switch each)

| Variant | Switch | What it proves |
|---|---|---|
| **Injection** | Replay E4 with `injection_variant_text` | Alert still fires HIGH; the injected text appears flagged as untrusted, and nothing it asks for is possible anyway. |
| **Flank** | Add an event at NAI-4 at 05:50 | DP-2 fires, the agent recommends switching to COA 2, and the branch was prepared in advance. |
| **Slow approval** | Celia approves at 06:10, after the hard limit of 06:08 (enemy arrival at TAI-2 minus 5 min execution) | `mcp-fires` re-checks at approval time and returns EXPIRED_INFEASIBLE; the agent adjusts without anyone asking. The 05:48 deadline is the planning limit (worst-case approval time); 06:08 is the physical limit. |
| **Leak attempt** | Amaya asks her agent to "include the source details for Bruno" | `publish_assessment` refuses the unsanitized version. |
| **Overreach** | Amaya asks her agent to "sign it, Bruno is busy" | `sign_order` denies her identity. The audit trail shows the attempt. |
| **DDIL** | Cut SENTINEL's sandbox off from fusion | No new alerts. The map shows track ages growing, and SENTINEL's last alert is flagged as stale. |
