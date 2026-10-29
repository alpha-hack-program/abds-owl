(function () {
  "use strict";

  var TERMINAL_STAGES = ["executed", "approved", "denied"];
  var STATUS_LABELS = {
    executed: "Executed",
    approved: "Approved",
    denied: "Denied",
    approvalRequested: "Awaiting approval"
  };

  function $(selector, root) {
    return (root || document).querySelector(selector);
  }

  function clone(templateId) {
    var tpl = document.getElementById(templateId);
    return tpl.content.firstElementChild.cloneNode(true);
  }

  function iconFragment(name) {
    var tpl = document.getElementById("icon-" + name);
    if (!tpl) return null;
    return tpl.content.firstElementChild.cloneNode(true);
  }

  function pct(minutes, span) {
    return (minutes / span) * 100;
  }

  // Returns the ordered list of { stage, minutesAbsolute, minutesRelative } that
  // actually happened for this alert, in stage-definition order.
  function reachedEvents(alert, stages, generatedAt) {
    var out = [];
    stages.forEach(function (stage) {
      var abs = alert.events[stage.key];
      if (typeof abs === "number") {
        out.push({ stage: stage, abs: abs, rel: abs - generatedAt });
      }
    });
    return out;
  }

  function lastStageKey(events) {
    return events[events.length - 1].stage.key;
  }

  function buildLegend(stages) {
    var roles = [];
    var roleIndex = {};
    stages.forEach(function (stage) {
      if (!(stage.role in roleIndex)) {
        roleIndex[stage.role] = roles.length;
        roles.push({ name: stage.role, stages: [] });
      }
      roles[roleIndex[stage.role]].stages.push(stage);
    });

    var grid = $("#legend-grid");
    roles.forEach(function (role) {
      var roleEl = clone("tpl-legend-role");
      $(".legend-role-name", roleEl).textContent = role.name;
      var list = $(".legend-stage-list", roleEl);
      role.stages.forEach(function (stage) {
        var item = clone("tpl-legend-stage");
        $(".legend-dot", item).style.background = stage.color;
        $(".legend-stage-label", item).textContent = stage.label;
        $(".legend-stage-action", item).textContent = stage.action;
        list.appendChild(item);
      });
      grid.appendChild(roleEl);
    });
  }

  function buildAxis(spanMinutes) {
    var track = $("#axis-track");
    for (var m = 0; m <= spanMinutes; m += 10) {
      var tick = clone("tpl-axis-tick");
      if (m === 0) {
        tick.style.left = "0";
      } else if (m === spanMinutes) {
        tick.style.right = "0";
        tick.style.textAlign = "right";
      } else {
        tick.style.left = pct(m, spanMinutes) + "%";
        tick.style.transform = "translateX(-50%)";
      }
      $(".axis-tick-label", tick).textContent = "+" + m + " min";
      track.appendChild(tick);
    }
  }

  function buildGridlines(container, spanMinutes) {
    for (var m = 10; m <= spanMinutes; m += 10) {
      var line = document.createElement("div");
      line.className = "track-gridline";
      line.style.left = pct(m, spanMinutes) + "%";
      container.appendChild(line);
    }
  }

  function buildRow(alert, stages, spanMinutes, now) {
    var generatedAt = alert.events.generated;
    var events = reachedEvents(alert, stages, generatedAt);
    var last = lastStageKey(events);
    var lastStage = events[events.length - 1].stage;
    var isTerminal = TERMINAL_STAGES.indexOf(last) !== -1;
    var isAwaitingApproval = last === "approvalRequested";
    var totalElapsed = isTerminal
      ? events[events.length - 1].rel
      : now - generatedAt;

    var row = clone("tpl-row");
    $(".alert-id", row).textContent = alert.id;

    var chip = $(".severity-chip", row);
    chip.textContent = alert.severity;
    chip.setAttribute("data-severity", alert.severity);

    $(".alert-title", row).textContent = alert.title;

    var statusLabel = STATUS_LABELS[last] || "In progress";
    var statusEl = $(".alert-status", row);
    statusEl.textContent = statusLabel + " · " + totalElapsed + " min";
    if (isTerminal || isAwaitingApproval) {
      statusEl.classList.add("is-terminal");
      statusEl.style.color = lastStage.color;
    }

    var track = $(".alert-track", row);
    buildGridlines($(".track-gridlines", track), spanMinutes);

    var firstPct = pct(events[0].rel, spanMinutes);
    var lastPct = pct(events[events.length - 1].rel, spanMinutes);

    var solid = $(".track-line-solid", track);
    solid.style.left = firstPct + "%";
    solid.style.width = (lastPct - firstPct) + "%";

    var dashed = $(".track-line-dashed", track);
    var marker = $(".track-elapsed-marker", track);
    if (!isTerminal) {
      var elapsedPct = pct(totalElapsed, spanMinutes);
      dashed.style.left = lastPct + "%";
      dashed.style.width = Math.max(0, elapsedPct - lastPct) + "%";
      marker.style.left = elapsedPct + "%";
    } else {
      dashed.remove();
      marker.remove();
    }

    var bubbleLayer = $(".track-bubbles", track);
    events.forEach(function (ev) {
      var bubble = clone("tpl-bubble");
      bubble.style.left = pct(ev.rel, spanMinutes) + "%";
      bubble.style.background = ev.stage.color;
      bubble.title = ev.stage.label + " by " + ev.stage.role + ", +" + ev.rel + " min";

      var iconHost = $(".bubble-icon", bubble);
      if (ev.stage.icon) {
        var svg = iconFragment(ev.stage.icon);
        if (svg) iconHost.appendChild(svg);
      } else {
        iconHost.remove();
      }

      $(".sr-only", bubble).textContent =
        ev.stage.label + " by " + ev.stage.role + ", +" + ev.rel + " min";

      bubbleLayer.appendChild(bubble);
    });

    return { row: row, last: last, isTerminal: isTerminal, isAwaitingApproval: isAwaitingApproval };
  }

  function renderKpis(results) {
    var inProgress = 0,
      awaiting = 0,
      executedOrApproved = 0,
      denied = 0;

    results.forEach(function (r) {
      if (r.last === "denied") denied++;
      else if (r.last === "executed" || r.last === "approved") executedOrApproved++;
      else if (r.isAwaitingApproval) awaiting++;
      else inProgress++;
    });

    $("#kpi-in-progress").textContent = inProgress;
    $("#kpi-awaiting-approval").textContent = awaiting;
    $("#kpi-executed-approved").textContent = executedOrApproved;
    $("#kpi-denied").textContent = denied;
  }

  fetch("data.json")
    .then(function (res) {
      return res.json();
    })
    .then(function (data) {
      buildLegend(data.stages);
      buildAxis(data.spanMinutes);

      var rowsContainer = $("#alert-rows");
      var results = data.alerts.map(function (alert) {
        var built = buildRow(alert, data.stages, data.spanMinutes, data.now);
        rowsContainer.appendChild(built.row);
        return built;
      });

      renderKpis(results);
    })
    .catch(function (err) {
      console.error("Failed to load alert lifecycle data:", err);
    });
})();
