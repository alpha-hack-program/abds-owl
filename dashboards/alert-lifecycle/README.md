# Alert lifecycle dashboard

A static, single-page view of alerts moving through their lifecycle: Generated ->
COAs generated -> COA selected -> Executed, or Approval requested -> Approved/Denied.
No build step, no frameworks — plain HTML, CSS and JS. Dark theme.

## Run it

Open `index.html` directly in a browser, or serve the folder so `fetch("data.json")`
works everywhere (some browsers block `fetch` on `file://`):

```bash
npx serve .
# or
python3 -m http.server 8080
```

## Edit the data

Everything content-related lives in `data.json`:

- `spanMinutes` — width of the timeline axis, in minutes (default 40).
- `now` — the "current" clock time (absolute minutes), used to compute how far
  along a still-pending alert is.
- `stages` — the ordered list of lifecycle stages. Each has a `key` (matches a
  field under an alert's `events`), `label`, `role`, `action` (shown in the
  legend) and `color`. Add an optional `icon` (`play`, `clock`, `check`, `x`) to
  draw a small glyph inside that stage's bubble — see the `<template id="icon-...">`
  elements in `index.html` for the available set.
- `alerts` — one entry per row: `id`, `title`, `severity`
  (`Critical`/`High`/`Medium`/`Low`), and `events`, a map of stage `key` ->
  absolute minute timestamp. Only include the stages an alert has actually
  reached; the app derives its status, elapsed time and bubble positions from
  whichever keys are present, in the order stages are declared.

Reordering, renaming or recoloring a stage, or adding a brand new one, only
needs a `data.json` change — `app.js` reads stage metadata generically and
never hardcodes a stage name except to decide which three stages
(`executed`, `approved`, `denied`) end an alert outright.

Three terminal stages end an alert: `executed`, `approved`, `denied`. Any other
last-reached stage is treated as pending, which draws a dashed line out to a
thin vertical marker at `now - events.generated` minutes.
