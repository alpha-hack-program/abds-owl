# The cast and their units

| | |
|---|---|
| TF-1 | Task Force 1 — the unit the whole scene is about. Bruno commands it; Amaya is its J2 |
| J2 / J3 / J4 | Staff sections: intelligence / operations / logistics. The MCP servers are named for them |
| CO-A | Company A, TF-1's subordinate company, holding BP-1 |
| Echelon | Level of command. `"approver": "hq"` in the seed is an echelon, not a person — division (Celia) and national command (Diego) are the two above TF-1 |

## Control measures — the things drawn on the map

| | |
|---|---|
| TAI | Target Area of Interest — where you intend to engage. TAI-1 at PASS-1, TAI-2 |
| NAI | Named Area of Interest — where you intend to look. NAI-2, NAI-4 (the ford) |
| BP | Battle Position — prepared defensive ground. BP-1, BP-2 |
| NFA | No-Fire Area — you may not shoot here |
| PL | Phase Line — a reference line for reporting and triggers. PL-AMBER |
| DP | Decision Point — where a pre-planned branch is taken. DP-1, DP-2 |

These are all authored in the seed with no release time, which is why they're on the map at H-hour:
they're the plan, drawn before anything is detected.

## Planning and decision

| | |
|---|---|
| COA | Course of Action. COA 1 reinforce BP-1, COA 2 withdraw to the bridge, COA 3 attrit at TAI-2 |
| ECOA | Enemy course of action — the only COAs authored in the seed |
| MLCOA / MDCOA | Most Likely / Most Dangerous enemy COA |
| CCIR | Commander's Critical Information Requirement — the standing questions that trigger a report. CCIR-1 armour closing, CCIR-2 anything in NAI-4, CCIR-3 friendly readiness |
| FRAGORD | Fragmentary Order — a short order modifying an existing one. What Bruno signs |
| H-hour | The operation's start time; here 05:12Z |
| Zulu / Z | UTC. All scene times are Zulu |

## Targeting and legality

| | |
|---|---|
| PID | Positive Identification. CONFIRMED_HOSTILE needs two independent sources; PROBABLE_HOSTILE doesn't |
| CDE | Collateral Damage Estimate, tiers 1–3. The tier sets who may approve: tier 1–2 division (Celia), tier 3 national (Diego) |
| ROE | Rules of Engagement. ROE-2.1 governs PID before engagement; ROE-6.1 is SENTINEL's detect-and-alert-only limit |
| Fratricide distance | How close the effect falls to your own troops |
| Attrition | Proportion of the enemy force destroyed — always a range here |

## Intelligence disciplines

IMINT imagery · SIGINT signals · HUMINT human sources · MASINT measurement and signature (the ground
sensors). E8 is the HUMINT report, compartmented as HUMINT-RESTRICTED, which is what the
`leak_attempt` switch is about.

## Readiness and logistics

C1–C5 is a unit readiness rating; CO-A at C3 means significant shortfalls. Class V is the supply
class for ammunition — CO-A at 40% of its Class V is what trips CCIR-3.

HVA is a High Value Asset: BR-7 (a bridge — COA 2 withdraws to it) and ADR-2. ADR-2 is likely an
air-defence radar, inferred from its 45-minute displacement time rather than stated directly in
the seed.

V-3 is the village 361 m from TAI-1 — the reason TAI-1 is CDE tier 3 and needs national approval.

## Terms that come from the systems, not the doctrine

| | |
|---|---|
| DDIL | Denied, Degraded, Intermittent, Limited — the comms condition the `ddil` switch simulates |
| MCP | Model Context Protocol — how the agents call the six servers |
| SPIFFE / SPIRE / SVID | Workload identity: SPIFFE is the spec, SPIRE the implementation, an SVID the credential. SENTINEL authenticates with a JWT-SVID instead of a secret |
| azp | The OIDC claim naming which client requested a token — on every audit row, which is why the desktop app got its own client |
| OCSF | The log schema the OpenShell supervisor emits (`OCSF HTTP:POST … ALLOWED/DENIED`) |

One worth internalising because it recurs: a TAI is a decision already taken. When DP-2 triggers at
05:50 and the staff shift to the branch they prepared forty minutes earlier, the point is that the
graphics were on the map the whole time.
