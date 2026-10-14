#!/usr/bin/env bash
# Give SENTINEL's sandbox a SPIFFE identity.
#
# Run this AFTER scripts/08 has created the sandbox, and again after every
# sandbox recreate. Both constraints come from how OpenShell names things;
# see below.
#
# THE SVID GOES TO THE SUPERVISOR, NOT TO THE AGENT.
#
# OpenShell's own examples/spiffe-token-grant-demo says it plainly: "the
# sandbox supervisor fetches a JWT-SVID from the SPIFFE Workload API,
# exchanges it ... and injects the returned access token into the outbound
# HTTP request." Every sandbox is two pods:
#
#   sentinel--sentinel-tf1        the agent      (owl-sentinel-sandbox)
#   os-supervisor-<sandbox-id>    the holder     (openshell/supervisor)
#
# Attesting the agent pod would issue the SVID to the one process that must
# never have it -- an agent that can read its own workload credential can
# replay it, and the "no static secret" argument collapses.
#
# WHY A ClusterSPIFFEID AND NOT `spire-server entry create`
#
# An entry needs a parentID, and under k8s_psat the agent's SPIFFE ID ends
# in a per-NODE uid:
#   spiffe://esp.owl/spire/agent/k8s_psat/owl-cluster/f29c9731-...
# so a hand-written parentID binds the workload to one node and silently
# fails if it schedules anywhere else. This script used to guess
# `.../owl-cluster/spire-agent`, which matches no agent at all.
#
# The chart installs the SPIRE controller manager, which watches pods and
# issues entries from a selector. That is the right mechanism here and it
# has no parentID.
#
# WHY WE ADD OUR OWN LABEL
#
# The supervisor carries no sandbox NAME. Its only distinguishing label is
# `openshell.ai/sandbox-id=<uuid>`, regenerated on every recreate, and
# `openshell.ai/component=supervisor` matches Amaya's and Bruno's
# supervisors just as well. So we find SENTINEL's supervisor once, label it
# ourselves, and let the ClusterSPIFFEID match our label -- which keeps the
# CRD stable across recreates even though the uuid is not.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc

SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-owl-spire}"
TRUST_DOMAIN="${SPIRE_TRUST_DOMAIN:-esp.owl}"
SPIFFE_ID="spiffe://${TRUST_DOMAIN}/ns/${OPENSHELL_NAMESPACE}/sandbox/sentinel-tf1"
# The controller manager only reconciles resources carrying ITS class name,
# and ignores the rest in silence -- it logs "validate create" and then
# does nothing, which looks exactly like a selector that matched no pod.
# The chart derives the class from the release: <namespace>-<release>.
SPIRE_CLASS="${SPIRE_CLASS_NAME:-${SPIRE_NAMESPACE}-spire}"
AGENT_POD="${OWL_SENTINEL_AGENT_POD:-sentinel--sentinel-tf1}"

# A ClusterSPIFFEID is CLUSTER-scoped, so its NAME must carry the namespace
# the way every other cluster-scoped object here does -- the chart's own
# `openshell-node-reader-<namespace>`, and audit-dashboard's
# `owl-audit-dashboard-<namespace>-monitoring-view`.
#
# This was `owl-sentinel`, flat, and it is the one object in this repository
# that would have made two OWL environments on one cluster destroy each
# other. `oc apply` matches on name: running this script for a second
# namespace did not create a second resource, it REWROTE the first one's
# namespaceSelector and spiffeIDTemplate to point at the newcomer. The older
# environment's SENTINEL then stops being issued an SVID, and because it
# authenticates to Keycloak by attested SVID with no static secret
# (docs/SPIFFE.md) there is nothing to fall back to -- it simply stops,
# while every pod stays Running.
CLUSTER_SPIFFEID_NAME="${OWL_CLUSTER_SPIFFEID_NAME:-owl-sentinel-${OPENSHELL_NAMESPACE}}"

# Our own label. Nothing else sets it, so it means exactly what we say.
OWL_LABEL_KEY="owl.esp/workload"
OWL_LABEL_VALUE="sentinel"

say "Finding ${AGENT_POD}'s supervisor"
PAIR="$(oc -n "${OPENSHELL_NAMESPACE}" get pod "${AGENT_POD}" \
  -o jsonpath='{.metadata.labels.openshell\.ai/boundary-pair}' 2>/dev/null || true)"
[[ -n "${PAIR}" ]] || die "no boundary-pair label on ${AGENT_POD}.
  Create the sandbox first:  SENTINEL_AUTH=spiffe scripts/08-provision-sentinel.sh
  Then re-run this script."

SUPERVISOR="$(oc -n "${OPENSHELL_NAMESPACE}" get pods \
  -l "openshell.ai/sandbox-id=${PAIR},openshell.ai/component=supervisor" \
  -o jsonpath='{.items[0].metadata.name}' 2>/dev/null || true)"
[[ -n "${SUPERVISOR}" ]] || die "no supervisor pod with sandbox-id ${PAIR}.
  Look at what is there:
    oc -n ${OPENSHELL_NAMESPACE} get pods -l openshell.ai/component=supervisor --show-labels"
printf '    agent:      %s\n' "${AGENT_POD}"
printf '    supervisor: %s\n' "${SUPERVISOR}"

# Refuse to label two of them. If a stale supervisor from a previous
# sandbox still carried the label, two workloads would answer to
# SENTINEL's SPIFFE ID and the newer one might not be the one that wins.
EXISTING="$(oc -n "${OPENSHELL_NAMESPACE}" get pods \
  -l "${OWL_LABEL_KEY}=${OWL_LABEL_VALUE}" -o name 2>/dev/null | wc -l | tr -d ' ')"
if [[ "${EXISTING}" != "0" ]]; then
  say "Clearing ${OWL_LABEL_KEY} from ${EXISTING} pod(s) that had it"
  oc -n "${OPENSHELL_NAMESPACE}" label pods \
    -l "${OWL_LABEL_KEY}=${OWL_LABEL_VALUE}" "${OWL_LABEL_KEY}-" >/dev/null
fi

say "Labelling ${SUPERVISOR}"
oc -n "${OPENSHELL_NAMESPACE}" label pod "${SUPERVISOR}" \
  "${OWL_LABEL_KEY}=${OWL_LABEL_VALUE}" --overwrite >/dev/null

say "Declaring ${SPIFFE_ID}"
# jwtTtl: the assertion is a bearer credential at Keycloak's token
# endpoint, and neither SPIFFE nor Kubernetes service accounts support
# replay protection there -- upstream's own guidance is a ten-minute
# ceiling. See docs/SPIFFE.md.
oc apply -f - <<YAML
apiVersion: spire.spiffe.io/v1alpha1
kind: ClusterSPIFFEID
metadata:
  name: ${CLUSTER_SPIFFEID_NAME}
spec:
  className: ${SPIRE_CLASS}
  spiffeIDTemplate: "${SPIFFE_ID}"
  jwtTtl: 10m
  podSelector:
    matchLabels:
      ${OWL_LABEL_KEY}: ${OWL_LABEL_VALUE}
  namespaceSelector:
    matchLabels:
      kubernetes.io/metadata.name: ${OPENSHELL_NAMESPACE}
YAML

# Retire the pre-namespacing object, but ONLY if it is this namespace's.
#
# Before the rename every environment used the flat name `owl-sentinel`.
# Leaving it behind would leave two ClusterSPIFFEIDs selecting the same pod
# with the same class, which is the duplicate-entry case the label-clearing
# above exists to avoid.
#
# The namespaceSelector test is what makes this safe to run beside another
# environment: a legacy object belonging to a DIFFERENT namespace is that
# environment's only registration, and deleting it would break its SENTINEL
# exactly the way the flat name used to.
LEGACY_NS="$(oc get clusterspiffeid owl-sentinel \
  -o jsonpath='{.spec.namespaceSelector.matchLabels.kubernetes\.io/metadata\.name}' \
  2>/dev/null || true)"
if [[ "${CLUSTER_SPIFFEID_NAME}" != "owl-sentinel" && "${LEGACY_NS}" == "${OPENSHELL_NAMESPACE}" ]]; then
  say "Removing the legacy flat-named owl-sentinel, now superseded by ${CLUSTER_SPIFFEID_NAME}"
  oc delete clusterspiffeid owl-sentinel --ignore-not-found >/dev/null
elif [[ -n "${LEGACY_NS}" && "${LEGACY_NS}" != "${OPENSHELL_NAMESPACE}" ]]; then
  say "Leaving the legacy owl-sentinel alone: it belongs to namespace ${LEGACY_NS}"
fi

say "Waiting for the controller manager to write the entry"
for _ in $(seq 1 30); do
  if oc -n "${SPIRE_NAMESPACE}" exec spire-server-0 -c spire-server -- \
       /opt/spire/bin/spire-server entry show -spiffeID "${SPIFFE_ID}" 2>/dev/null \
       | grep -q "${SPIFFE_ID}"; then
    say "Registered"
    oc -n "${SPIRE_NAMESPACE}" exec spire-server-0 -c spire-server -- \
      /opt/spire/bin/spire-server entry show -spiffeID "${SPIFFE_ID}" 2>/dev/null
    exit 0
  fi
  sleep 2
done

warn "No entry after 60s. The controller manager may not have matched the pod."
printf '  Check:  oc get clusterspiffeid owl-sentinel -o yaml\n'
printf '          oc -n %s logs sts/spire-server -c spire-controller-manager | tail\n' "${SPIRE_NAMESPACE}"
