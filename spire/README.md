# SPIRE for the `esp.owl` trust domain

Workload identity for SENTINEL. On OpenShift this is Red Hat's **Zero Trust
Workload Identity Manager**, which is the SPIRE distribution for OpenShift;
the values here are the SPIRE Helm chart's, which that operator manages.

Everything in this directory is **preview**. See `../docs/SPIFFE.md` for what
is and is not known to work, and `../UNVERIFIED.md` for what was never run.

## What it is for

SPIFFE answers *"which workload is this?"*. Keycloak answers *"which person
is this?"*. SENTINEL is a workload with no person behind it, so it needs the
first to get the second:

```
SPIRE attests the pod (namespace, service account, image)
  -> issues a JWT-SVID for spiffe://esp.owl/ns/owl/sandbox/sentinel-tf1
    -> OpenShell presents it to Keycloak as an RFC 7523 client assertion
      -> Keycloak returns an access token with the owl-sentinel role
```

The pay-off is that SENTINEL holds **no secret at all**. Its identity comes
from attestation, so a tampered image fails attestation, never gets an SVID,
and can never raise an alert. A client secret could simply be copied out of
the pod.

## Trust domain

`esp.owl` — one per nation, which is also how the federation phase works
later: `esp.owl` and `pol.owl` exchange trust bundles, so allied systems can
verify each other's workloads without sharing a certificate authority. That
is the same shape as a mission network where nations join without merging
their systems.

## Registration

`../scripts/06-register-spire-entries.sh` creates the entry. Confirm the
sandbox pod's **actual** namespace, service account and labels first — do
not assume they match anything else in the cluster. Upstream learned this
one the hard way.

## Files

| File | What it is |
|---|---|
| `values-spire-server.yaml` | SPIRE server: trust domain, the OIDC discovery provider |
| `values-spire-agent.yaml` | SPIRE agent: node attestation, the Workload API socket |
