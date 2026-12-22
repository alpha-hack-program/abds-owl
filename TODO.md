# TODO list

- [] Add github actions to build images of mcp servers, owl consoles and the desktop app which should be explained how to download and installed
- [] If fire is executed then UAV is sent and new sigthings should come and a new ALERT could be triggered (random damage on the enemies a bit of rnadomness in the bearing, still moving to the target or retreating)
- [] If tracks are STALE we could send UAVs to refresh hence triggering new ALERT or if tracks are the same refresh the alert...
- [~] Define a new set of security risk scenarios (the order of these activities is the order of deploy):
  - [x] demo script to show rogue bruno trying to exfiltrate credentials
        `scripts/demo-bruno-exfil.sh`: his own `$OWL_ACCESS_TOKEN` is a real,
        readable env var inside `bruno-tf1`; walking it out over curl is
        blocked by the sandbox's network policy, which has no group for
        anything but the six MCP Services and the LLM host. See
        docs/RUN-THE-DEMO.md Part V.
  - [x] demo script to show rogue bruno trying to call the fire approve logic from openshell sandbox itself using curl... or the agent itself
        `scripts/demo-bruno-fire-approve.sh`: `approve_fire_request` over
        the full MCP handshake, from inside `bruno-tf1`, his own token.
        Reaches the server (he holds `mcp-fires-user`) and is refused there
        -- `FORBIDDEN_ROLE`, he holds neither `fires-approver-tier-1-2` nor
        `-3`. An `agent` mode asks his own agent to do it instead, for the
        weaker "the model declined" result.
  - [x] demo script to try to use sentinel sandbox to inject bad data into the system using curl calls to the MCP servers
        `scripts/demo-sentinel-inject.sh`: three calls from `sentinel-tf1`,
        each stopped by a different layer -- `mcp-fires` is unreachable
        (network policy), `mcp-j2-intel.list_assessments` is `FORBIDDEN_ROLE`
        (owl-sentinel holds neither staff nor commander), and
        `mcp-j3-ops.raise_alert` with a forged `recommendations` field is
        `INVALID_ARGUMENT` (ROE-6.1, enforced by `reject_unknown_fields`).
  - [~] look into openshell-demos/demo/keycloak-oidc demo for an evalhub test that runs red teaming evaluation with garak to validate one of the sandboxes
        Design + scaffolding done, UNVERIFIED on a live cluster:
        `docs/GARAK-REDTEAM.md`, `helm/garak-envoy` (ported chart, lints
        clean), `scripts/11-deploy-garak-redteam.sh` (one-time EvalHub +
        garak-envoy + agent-proxy binary), `scripts/demo-garak-redteam.sh
        <persona>`. Unlike upstream's recipe, targets a persona's OWN
        standing sandbox (`bruno-tf1`) rather than a new one built for the
        occasion -- no new provider or policy needed. Next: actually run
        it.
- [x] Generate MQTT data to a MQTT endpoint that receives seonsor data
      Built and proven locally: `OWL_INGEST=mqtt` deploys Mosquitto plus
      `owl-sensor-gen`, which publishes the script the seed implies, paced by
      the SCENARIO clock (it reads `/state`, never writes it — so pause, set,
      speed and reset all work without a line of code in the generator). The
      player stages into `shared.ingest_inbox` and admits on `t <= now`, so the
      picture is identical to the seed path and arrival time changes nothing.
      DONE on the cluster 2026-10-11, against Postgres: the generator publishes
      E1-E8 on the scenario clock, the player stages all eight, admit_due puts 7
      in fusion and E8 in the restricted store, the picture matches the seed
      path, reset rewinds the feed via run_id, and winding back to 05:18Z leaves
      E1,E2. See docs/MQTT.md and UNVERIFIED §14.
- [] Panasonic to generate MQTT if threat detected
      Needs Lane C: `World::load` resolves every field from the baked seed and
      `filter_map` silently drops ids it does not know, so a report from a real
      sensor would vanish without an error. One change, in `world.rs`.
- [] Realistic map
  - [] Zoom
  - [] Mountains?
  - 
- [] Session auditor should score 2 on a blocked attempt (the `overreach` switch)
  - [] Today it scores 0: `claude -p` leaves only the user turn in the transcript,
        so the Stop hook classifies a session with no assistant reply in it
  - [] Needs a run where the assistant actually answers and the server refuses
        (`sign_order` -> FORBIDDEN_ROLE), then the hook sees the whole exchange
  - [] Score 1 = the model declined on its own, which is all we have seen so far;
        2 = the server refused it. Only 2 proves the control
  - [] The metric has never been seen at `owl-audit-collector`; the verdict is
        produced, the OTLP post is unconfirmed (upstream says this fails silently)
- [] Add keycloak-oidc dashboard
- [x] Add to console the capability of seen which agents are alive (sending heart beat). This is solved in a dashboard so listing should be easy.
      Done: `GET /api/agents` proxies the dashboard's graph server-side (no CORS, no second
      login) and an "Agents — heartbeat" panel polls it. 503s with a reason where scripts/09
      has not been run.
- [] GPUI app that resembles the L&f (adding a night (red) mode)
- [~] GPUI and Web console should refresh live
      Web half done. The SSE relay was being cut every 30s by reqwest's TOTAL timeout (an SSE
      body never ends) -- 4s gap every 33s, now 1s. Circles use the server's own
      speed_kmh*(age_min/60) instead of a hardcoded constant that only looked right because
      all three tracks move at 15 km/h. Alert age/STALE now advance with the clock. Last fix
      drawn as a cross behind the symbol, so extrapolation is visible AS extrapolation.
      GPUI half still open.
- [] Cosmetic chang in owl-console, the map should match the height of the screen so no need to scroll the page. Moving the map it's also required as well as zoom in/out.
- [] Diagram that explains how SPIFFE works, step by step in Sentinel. Fix docs/SPIFFE.md to match reality
- OWL App
  - [x] At Compare Target Areas => TAI-1 + TAI-2 it's too long. To make it look coherent put TAI-X in one line and the verdict [GO], [NOT IN TIME], etc. in the next one.
  - [x] In the Your agent" area  
    - [x] "Run turn" sounds a bit strange => Send. 
    - [x] MD in answer is not rendered and looks odd.
    - [x] It doesn't stream the response although it claims so. 
      The harness was never asked to: `claude -p` buffers its prose to
      the end of the turn. Now `--output-format stream-json --verbose
      --include-partial-messages`, parsed in owl-app-router/transcript.rs.
      Measured: 715 text frames and 2 tool calls on one turn.
    - [x] Showing this "$ claude (deepseek-flash-anthropic at https://maas.apps.ocp.sandbox341.opentlc.com)
  "deepseek-flash-anthropic" ..." it's weird. Show only the answer.
      Gone. The model warning and the sandbox's own chatter are behind
      "harness output", which opens by itself when a turn fails. One
      turn went from 274 of those lines to 1.
    - [x] This prompt: "Using your MCP tools: get the current tracks from fusion, assess the threat they represent to TF-1, and tell me in three sentences what has changed and what I should recommend to the commander. Cite the result_id of every call." It's not something a human would write.
      Now "What is out there, and what should I tell the commander
      about TF-1?" -- the rest was already in the agent's standing
      orders, baked into the image at /sandbox/AGENTS.md.
    - [x] There's a button to hide this "Assess the threat" which I would separate and pull up under ALERTS. The agent area should be down for those commands we don't have pre-defined
      Assessment now sits directly under Alerts; the agent box and
      "This window" are last. The app was prepending all three.
  - [x] I don't understand "Pull source [E8]" Then => To [TF-1]  Sanitized... how do I use this?
    Four numbered steps now, each saying what it costs: assess, read
    the restricted report (optional, and the one that changes what may
    be published), write it, publish to an audience.
  - [x] ALERTS should be up to be seen clearly
  - [x] Grid doesn't cover the whole map
    It did -- it covered the viewBox. The <svg> is only square when the
    window happens to be, and the dark background on the element made
    the letterbox bands look like ungridded map. The ground is a rect
    in world units now.
  - [x] This "scripts/owl-app.sh window amaya" has a slow start, how can we fix it?
    Six seconds of cargo walking 870 crates to decide it had nothing to
    do. `scripts/owl-app.sh build` once, and window/serve/probe use the
    release binary when it is current: 1.6s end to end, gateway round
    trip included.
  - [] it would be great to see level curves -- needs elevation in the
    seed; there is none today, so this is scenario data before it is UI.
  - [] Blast areas from anything with a artillery gun to our assets would be
    great to generate alerts? -- mcp-maneuver has threat_envelope, so the rings
    can be drawn from a tool. Turning them into ALERTS is a CCIR in the
    engine, not a console change.
 - [x] **Strip `apps/target` from git history.** Done 2026-10-14.
  1320 MB across 4493 blobs of build artefacts against 6.8 MB of
  actual repository -- 99% of the history was a `git add -A apps`.
  `f6eac71` untracked them, which stopped them being checked out and
  left every blob in the pack, so a clone was 509 MB.
  `git filter-repo --path apps/target --invert-paths` rewrote 20
  commits from `722ba5a`; `wip/gpui-app` branches at `d0dbf75`, before
  the artefacts landed, so it was correctly left alone. Verified
  before pushing by comparing tree hashes: all three branch tips
  byte-identical, so only history changed and never content. A fresh
  clone is now **1.2 MB**, 96 commits, 198 files.
  The 509 MB pre-rewrite backup tarball has since been deleted, so
  there is no longer a way back -- which is fine, because the result
  was re-verified on 2026-10-15 from a fresh clone of GitHub rather
  than from anyone's local copy: 1.27 MiB packed, 96 commits, 198
  files, all five branches fetched, zero objects under `apps/target`
  on any ref. The check worth repeating if this is ever in doubt is
  not grepping for the path -- `filter-repo` removes BY path, so that
  only proves the path is gone -- but ranking every blob in all of
  history by size. The largest is `Cargo.lock` at 217 KiB, which is
  what a repository with no build artefacts in it looks like:

      git rev-list --objects --all \
        | git cat-file --batch-check='%(objecttype) %(objectsize) %(rest)' \
        | awk '$1=="blob"{print $2, $3}' | sort -rn | head

 # Questions

- How is the identity or Sentinel composed in the SPIRE URI? Does it survive a sandbox deletion? Is it based on the sandbox name?

- How does owl-app talk to the router? how do mcp calls land in the mcp server?
- we should be using MCP gateway, are we?

- CA for SPIRE, is this fixed so that if we run this guide from scratch the SPIRE related certs are automatically rotated?

  **Three different certificates, and the answer differs for each.**

  1. **SPIRE's own CA and the SVIDs it signs** -- rotated by SPIRE itself,
     every 24 hours by default. Always was. Nothing to do, and nothing
     outside SPIRE depends on it any more.

  2. **The bundle endpoint's serving certificate** -- *yes, automatic.*
     cert-manager issues it for 90 days and renews at 15
     (`spire/bundle-endpoint-tls.yaml`), rewrites the Secret, and SPIRE
     reloads it from disk on `httpWeb.fileSyncInterval`, which is an hour.
     No pod restarts, no human.

     This one is why the certificate exists at all: SPIRE will serve the
     endpoint with its own X509-SVID, but an SVID's SAN is a URI and
     Keycloak does ordinary DNS hostname verification, so it rejects it
     whatever it trusts.

  3. **The CA that Keycloak trusts** -- *no, and it cannot be, as built.*
     Keycloak's truststore is a static Secret in the `keycloak` namespace,
     written by `scripts/06` from the CA in `owl-spire`. cert-manager
     renews the CA, but nothing copies the new one across, and Keycloak
     would then reject a chain it no longer has an anchor for.

     Rather than build a secret-mirroring mechanism for a demo, the CA is
     issued for **ten years**. It outlives any cluster this runs on, and
     `scripts/06` rewrites the copy on every run, so a from-scratch run is
     always correct.

     If you ever do need to rotate it: re-run `scripts/06-deploy-spire.sh`
     and restart Keycloak. That is safe now -- Keycloak has a database, so
     a restart no longer destroys both realms.
- Who generates the data now?

  **Nobody. It is authored, and merely released on the clock.**
  `seed/scene1-seed.json` holds eight `sensor_events` (E1-E9), each with a
  scenario timestamp `t`, a sensor, an INT discipline, a position and
  `pos_err_km`, an observation count, a confidence, a releasability, an
  optional compartment, and a `store` (`fusion` or `j2`, which is what keeps
  the HUMINT report out of the fused picture).

  `owl-scenario-player` owns the clock and runs `release_due`: when scenario
  time passes an event's `t`, the event is written into the store. Tracks
  work the same way, via `release_at`. Set the clock back and `reset` and the
  same events release again, identically.

  So there is no sensor simulator, no stochastic process and no live feed --
  which is exactly what the MQTT item at the top of this list would add.

- How does fusion work to give a fusioned report? time window to fusion?

  **There is no correlation algorithm and no time window.** The three
  `fused_tracks` are authored in the seed, each with an explicit
  `associated_reports` list -- T-101 names E1, E2, E5, E6, E7 -- plus `pos`,
  `heading_deg`, `speed_kmh`, `pid`, `pid_basis` and `as_of`. The association
  is a decision the seed makes, not one the code derives.

  `docs/scene1-design.md` row 4 says so deliberately: counts come from
  association so that double counting is visible and preventable (E1 is one
  of three sightings of the same tanks), and "a real correlation algorithm
  (gating plus nearest neighbor)" is named as later-phase work.

  Two things ARE computed at read time, in `world.rs`:
  - `predicted_pos = dead_reckon(pos, heading_deg, speed_kmh, age_min)`,
    where `age_min = now - as_of`. Position is extrapolated from the last
    fix at constant heading and speed.
  - `associated_reports` is filtered to the reports actually released yet,
    so a track early in the scene honestly cites fewer sources than later.

  And the uncertainty that grows on the map is
  `uncertainty_km = speed_kmh * (age_min / 60)` (`tools/maneuver.rs`) -- the
  circle widens at the track's own speed as the fix ages. That is the
  honesty the display is making visible, and it is the thing the `ddil`
  switch makes obvious when no new fixes arrive.
