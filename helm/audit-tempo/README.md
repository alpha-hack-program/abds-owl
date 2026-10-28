# owl-audit-tempo

A dedicated, OWL-owned `TempoMonolithic` instance that stores the traces
[`helm/audit-collector`](../audit-collector/) forwards to it -- native OTel
tracing from the STAFF sandboxes, propagated onto their outbound MCP calls.
See [`docs/SESSION-AUDITOR.md`](../../docs/SESSION-AUDITOR.md).

## Prerequisites

The Red Hat Tempo Operator must already be installed on the cluster
(`oc get csv -A | grep tempo-operator`). This chart only creates a
`TempoMonolithic` instance -- it doesn't install the operator or its CRDs.

If the cluster already runs a `TempoMonolithic` for a different consumer
(for example a shared RHOAI monitoring instance), don't point
`audit-collector` at it: OWL owns its own trace store, same as it owns its
own namespace and realm.

## Install

```bash
helm upgrade --install owl-audit-tempo helm/audit-tempo \
  --namespace "${OPENSHELL_NAMESPACE}" --wait --timeout 3m
```

Install this **before** upgrading `owl-audit`'s traces pipeline to point at
it (`--set tempo.enabled=true` on the `helm/audit-collector` release) --
the collector's `otlp_http/tempo` exporter needs this instance's Service to
already exist and be resolvable.

Confirmed upstream (same chart, same Operator behaviour): the fixed
`TempoMonolithic` name `audit` produces a Service named `tempo-audit`,
exposing `3200` (Tempo API), `4317` (OTLP grpc) and `4318` (OTLP http) --
that's the endpoint `helm/audit-collector`'s traces exporter targets by
default (`tempo.endpoint: http://tempo-audit:4318` in its `values.yaml`).
If a cluster's other `TempoMonolithic` instances run with
`multitenancy.enabled: true`, they produce a different (gateway-only)
Service topology and are not a usable reference for this default.

Unlike `helm/audit-collector`, this release's name is **not** load-bearing
-- nothing outside this chart hardcodes a hostname for it at compile time.
Renaming the Helm release is safe as long as `helm/audit-collector`'s
`tempo.endpoint` value still points at this chart's Service.

## Verifying it works

```bash
oc get tempomonolithic -n "${OPENSHELL_NAMESPACE}" audit
oc get pods -n "${OPENSHELL_NAMESPACE}" -l app.kubernetes.io/managed-by=tempo-operator
```

Once `owl-audit` (the collector) is wired to push here and
`AUDIT_TRACES_ENABLED=true` is turning on tracing in the sandboxes, traces
from a real sandbox turn are queryable via the Jaeger UI route:

```bash
oc get route -n "${OPENSHELL_NAMESPACE}" -l app.kubernetes.io/managed-by=tempo-operator
```

and via `owl-audit-dashboard` itself, which polls this instance directly
with TraceQL.

## Values reference

| Value | Default | Description |
|---|---|---|
| `jaegerui.enabled` | `true` | Render the Jaeger UI alongside Tempo -- a quick, human-inspectable way to eyeball traces without building anything. Not a substitute for `owl-audit-dashboard`. |
| `jaegerui.route.enabled` | `true` | Expose the Jaeger UI via an OpenShift Route. |
| `searchDefaultSpansPerSpanSet` | `20` | Tempo's own `query_frontend.search.default_spans_per_span_set`, applied via `extraConfig.tempo` (nests one level deeper than `spec.extraConfig.query_frontend` looks like it should -- `oc explain tempomonolithic.spec.extraConfig` confirms `tempo` is the only field). `owl-audit-dashboard`'s TraceQL query never sets `spss` itself, so this server-side default is what actually bounds it. Ceiling is 100 (`max_spans_per_span_set`). |

## Known limitations

- **Ephemeral by design**: `storage.traces.backend: memory` (this field's own documented default) means trace history doesn't survive a pod restart. Fine for a demo; not a real retention story. A trace that has already aged out this way is gone for every query, permanently -- not just slow to answer.
- **No auth on ingest/query** -- the Tempo Operator's own install-time warning is explicit that a `TempoMonolithic` without multi-tenancy provides no authentication or authorization on the ingest or query paths, and is not supported on OpenShift as a production pattern. Acceptable here because the whole audience is already inside the cluster's own auth boundary.
- `spec.jaegerui.enabled` may be flagged deprecated by newer Tempo Operator versions but still functions today -- produces a working `tempo-audit-jaegerui` Service + Route. Re-check this field's replacement before the Operator version bumps far enough to actually remove it.
- Single instance, no HA -- same tradeoff as `audit-collector`.
