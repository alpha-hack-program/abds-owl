#!/usr/bin/env bash
# Register SENTINEL's SPIFFE ID.
#
# PREVIEW, never run against a cluster. Confirm the sandbox pod's ACTUAL
# namespace, service account and labels before trusting the selectors:
#
#   oc -n "${OPENSHELL_NAMESPACE}" get pods --show-labels
#
# A selector that does not match produces no SVID and no useful error.
# Upstream's own script carries the same warning, for the same reason.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc

SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-owl-spire}"
TRUST_DOMAIN="${SPIRE_TRUST_DOMAIN:-esp.owl}"
SPIFFE_ID="spiffe://${TRUST_DOMAIN}/ns/${OPENSHELL_NAMESPACE}/sandbox/sentinel-tf1"
SANDBOX_SA="${OWL_SENTINEL_SERVICE_ACCOUNT:-openshell-sandbox}"
CLUSTER_NAME="${SPIRE_CLUSTER_NAME:-owl-cluster}"

# THE SVID GOES TO THE SUPERVISOR, NOT TO THE SANDBOX.
#
# Verified against a running cluster and against OpenShell's own
# examples/spiffe-token-grant-demo, which says it plainly: "the sandbox
# supervisor fetches a JWT-SVID from the SPIFFE Workload API, exchanges it
# ... and injects the returned access token into the outbound HTTP request."
#
# Every sandbox is TWO pods:
#
#   sentinel--sentinel-tf1                    the agent   (owl-sentinel-sandbox)
#   os-supervisor-<sandbox-id>                the holder  (openshell/supervisor)
#
# Registering the agent pod would issue an SVID to the one process that must
# never have it. The supervisor is the workload to attest.
#
# The supervisor carries no sandbox NAME -- only
# `openshell.ai/sandbox-id=<uuid>`, generated per sandbox and different
# after every recreate. The agent pod carries the same uuid as
# `openshell.ai/boundary-pair`, which is how this finds it.
#
# Consequence worth stating: THIS SCRIPT MUST RUN AFTER THE SANDBOX EXISTS,
# AND AGAIN AFTER EVERY RECREATE. There is no durable selector to register
# ahead of time.
AGENT_POD="${OWL_SENTINEL_AGENT_POD:-sentinel--sentinel-tf1}"
if [[ -z "${OWL_SENTINEL_POD_SELECTOR:-}" ]]; then
  PAIR="$(oc -n "${OPENSHELL_NAMESPACE}" get pod "${AGENT_POD}" \
    -o jsonpath='{.metadata.labels.openshell\.ai/boundary-pair}' 2>/dev/null || true)"
  if [[ -n "${PAIR}" ]]; then
    export OWL_SENTINEL_POD_SELECTOR="k8s:pod-label:openshell.ai/sandbox-id:${PAIR}"
    say "Found ${AGENT_POD}'s supervisor: sandbox-id ${PAIR}"
  else
    warn "Could not read ${AGENT_POD}'s boundary-pair label.
  Create the sandbox first (scripts/08), or set OWL_SENTINEL_POD_SELECTOR
  by hand after finding the supervisor:
    oc -n ${OPENSHELL_NAMESPACE} get pods -l openshell.ai/component=supervisor --show-labels"
  fi
fi

# A THIRD selector is mandatory, and this is not pedantry.
#
# CONFIRMED on sandbox341, 2026-10-11: every supervisor and every agent pod
# in this namespace runs as serviceaccount `openshell-sandbox`. So
# `k8s:ns` + `k8s:sa` identify "some OWL sandbox" and nothing more --
# Amaya's supervisor matches them exactly as well as SENTINEL's, and would
# receive SENTINEL's SVID. That is the confused-deputy this design claims
# to prevent, and it would be invisible: everything would work and the
# attestation argument would be false.
POD_SELECTOR="${OWL_SENTINEL_POD_SELECTOR:-}"
if [[ -z "${POD_SELECTOR}" ]]; then
  die "OWL_SENTINEL_POD_SELECTOR is unset.

  Refusing to register on namespace and service account alone: every
  sandbox in ${OPENSHELL_NAMESPACE} shares the service account
  ${SANDBOX_SA}, so that entry would give Amaya's and Bruno's sandboxes
  SENTINEL's identity. Nothing would appear to be wrong.

  Find the real label:
    oc -n ${OPENSHELL_NAMESPACE} get pods --show-labels | grep sentinel
  then re-run with, for example:
    OWL_SENTINEL_POD_SELECTOR=k8s:pod-name:<the-pod> scripts/07-register-spire-entries.sh"
fi

say "Registering ${SPIFFE_ID}"
warn "Assumes namespace=${OPENSHELL_NAMESPACE}, serviceaccount=${SANDBOX_SA}. Verify first."
printf '    pod selector: %s\n' "${POD_SELECTOR}"

oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry create \
    -parentID "spiffe://${TRUST_DOMAIN}/spire/agent/k8s_psat/${CLUSTER_NAME}/spire-agent" \
    -spiffeID "${SPIFFE_ID}" \
    -selector "k8s:ns:${OPENSHELL_NAMESPACE}" \
    -selector "k8s:sa:${SANDBOX_SA}" \
    -selector "${POD_SELECTOR}"

say "Entries now registered:"
oc -n "${SPIRE_NAMESPACE}" exec -i deployment/spire-server -c spire-server -- \
  spire-server entry show
