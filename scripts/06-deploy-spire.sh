#!/usr/bin/env bash
# Deploy SPIRE for the esp.owl trust domain.
#
# PREVIEW, and optional. Skip it entirely when running
# SENTINEL_AUTH=client-secret. On OpenShift this is Red Hat's Zero Trust
# Workload Identity Manager; the values here are the SPIRE Helm chart's,
# which that operator manages. Nothing in this script has run against a
# cluster -- read spire/README.md, docs/SPIFFE.md and UNVERIFIED.md first.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm

# owl-spire, not `spire`: the keycloak-oidc demo deploys its own SPIRE with
# trust domain openshell.demo, and `helm upgrade --install spire-server` in a
# shared namespace would silently replace it.
SPIRE_NAMESPACE="${SPIRE_NAMESPACE:-owl-spire}"
TRUST_DOMAIN="${SPIRE_TRUST_DOMAIN:-esp.owl}"
CLUSTER_NAME="${SPIRE_CLUSTER_NAME:-owl-cluster}"
# The agent's own identity, for NODE attestation. Nothing to do with
# SENTINEL: this is which agents may join the trust domain at all.
AGENT_SA="${SPIRE_AGENT_SERVICE_ACCOUNT:-spire-agent}"
# Pinned: the chart's value keys move between minor versions, and
# spire/values-spire.yaml is written against this one.
SPIRE_CHART_VERSION="${SPIRE_CHART_VERSION:-0.30.3}"
SPIRE_CRDS_VERSION="${SPIRE_CRDS_VERSION:-0.6.1}"

# A SPIRE agent is a DaemonSet and the Workload API socket is a hostPath, so
# two SPIRE installs on one cluster contend for the same node-level
# resources. Refuse rather than find out during a demo.
for other in $(oc get ns -o name 2>/dev/null | sed 's|namespace/||'); do
  [[ "${other}" == "${SPIRE_NAMESPACE}" ]] && continue
  if oc -n "${other}" get daemonset spire-agent >/dev/null 2>&1; then
    die "a SPIRE agent is already running in namespace ${other}.
  Two SPIRE installs contend for the same node-level Workload API socket.
  Either reuse that one (SPIRE_NAMESPACE=${other}, and register OWL's entry
  in its trust domain), or remove it first. SENTINEL_AUTH=client-secret
  skips SPIRE entirely and is the recommended first run."
  fi
done

say "Adding the SPIFFE Helm repository"
helm repo add spiffe https://spiffe.github.io/helm-charts-hardened/ 2>/dev/null || true
helm repo update spiffe

oc get ns "${SPIRE_NAMESPACE}" >/dev/null 2>&1 || oc create ns "${SPIRE_NAMESPACE}"
# EVERY service account in the namespace, granted BEFORE the install.
#
# The chart is written for upstream Kubernetes and pins runAsUser 1000 (and
# 0 for an init container). OpenShift's restricted-v2 rejects both -- it
# requires a uid inside the namespace's allocated range -- so the server,
# the CSI driver and the OIDC discovery provider are refused by every SCC
# and never schedule, while the agents sit in Init waiting for a
# `spire-bundle` ConfigMap that only the server creates. The error names
# every SCC on the cluster and not the cause.
#
# Granted to the GROUP rather than to each account: the accounts do not
# exist until the chart creates them, so granting by name needs the install
# to have already half-run.
oc adm policy add-scc-to-group privileged \
  "system:serviceaccounts:${SPIRE_NAMESPACE}" >/dev/null 2>&1 || true

# Pod Security Standards, as well as the SCC. Both are needed and they are
# different mechanisms: the SCC above is OpenShift's, this is upstream
# Kubernetes'. The SPIFFE CSI driver mounts the Workload API socket as an
# inline CSI volume, which PSS permits only at `privileged` -- without
# these labels the install fails on the OIDC discovery provider Deployment
# with "uses an inline volume provided by CSIDriver csi.spiffe.io and
# namespace ... has a pod security enforce level that is lower than
# privileged", by which point the agents are already half up.
for level in enforce audit warn; do
  oc label ns "${SPIRE_NAMESPACE}" "pod-security.kubernetes.io/${level}=privileged" --overwrite >/dev/null
done

# ONE chart, not two. helm-charts-hardened publishes an umbrella `spire`
# chart plus a separate `spire-crds`; there is no `spire-server` or
# `spire-agent` to install alone. This script asked for those until
# 2026-10-11 and died on "no chart name found" -- after creating the
# namespace, so a re-run looks like it is resuming when it is starting over.
say "SPIRE CRDs"
helm upgrade --install spire-crds spiffe/spire-crds \
  --namespace "${SPIRE_NAMESPACE}" --version "${SPIRE_CRDS_VERSION}" --wait --timeout 3m

say "SPIRE ${SPIRE_CHART_VERSION} (trust domain ${TRUST_DOMAIN})"
helm upgrade --install spire spiffe/spire \
  --namespace "${SPIRE_NAMESPACE}" --version "${SPIRE_CHART_VERSION}" \
  -f "${OWL_ROOT}/spire/values-spire.yaml" \
  --set "global.spire.trustDomain=${TRUST_DOMAIN}" \
  --set "global.spire.clusterName=${CLUSTER_NAME}" \
  --set "spire-server.nodeAttestor.k8sPSAT.serviceAccountAllowList[0]=${SPIRE_NAMESPACE}:${AGENT_SA}" \
  --wait --timeout 10m

# ------------------------------------------------------------- selinux
#
# RELABEL THE WORKLOAD API SOCKET, or nothing can use it.
#
# SPIRE's agent creates the socket srwxrwxrwx but labelled
# `container_var_run_t`. An ordinary container runs as `container_t`,
# which the base policy does not allow to write a `container_var_run_t`
# sock_file, so every consumer is refused:
#
#   avc: denied { write } for comm="tokio-rt-worker" name="spire-agent.sock"
#     scontext=system_u:system_r:container_t:s0:c20,c30
#     tcontext=system_u:object_r:container_var_run_t:s0 tclass=sock_file
#
# Mode 0777 makes it look like it should work, and it is not a mode
# problem. What OpenShell reports is "failed to connect to SPIFFE Workload
# API endpoint", and what the sandbox sees is a 502 from its own egress
# proxy -- neither of which points at SELinux. The chart's own OIDC
# discovery provider fails the same way, which is a useful second opinion
# that this is environmental rather than something OWL has misconfigured.
#
# OpenShell 0.1.2 exposes no securityContext for supervisor pods, so the
# usual fix -- seLinuxOptions on the consumer -- is not available here.
# The socket is relabelled to the type containers are allowed to write.
#
# NOT DURABLE. The label is lost whenever the agent recreates the socket,
# i.e. on any agent restart or node reboot; re-run this script then. A
# MachineConfig carrying a permanent file-context rule would survive, at
# the cost of rebooting every node, and is the right answer for anything
# longer-lived than a demo.
say "Relabelling the Workload API socket on every node"
SOCKET_DIR="${SPIRE_AGENT_SOCKET_DIR:-/run/spire/agent-sockets}"
RELABELLED=0
for node in $(oc get nodes -o name 2>/dev/null | sed 's|node/||'); do
  if oc debug "node/${node}" -- chroot /host \
       chcon -t container_file_t "${SOCKET_DIR}/spire-agent.sock" >/dev/null 2>&1; then
    RELABELLED=$((RELABELLED + 1))
  else
    warn "could not relabel the socket on ${node} (no agent running there yet?)"
  fi
done
say "Relabelled on ${RELABELLED} node(s)"
[[ "${RELABELLED}" -gt 0 ]] || warn "No node was relabelled. Every token grant will fail with
  'failed to connect to SPIFFE Workload API endpoint', and the sandbox
  will see a 502 from its own egress proxy. Check the agents are Running."

# ---------------------------------------------------------------- bundle CA
#
# Keycloak fetches the SPIFFE trust bundle from the federation endpoint
# over TLS and will not start without a truststore to validate it with --
# the CR mounts `spire-bundle-ca`, and a missing secret leaves keycloak-0
# in ContainerCreating with only a FailedMount event to say why.
#
# What goes in it is the cert-manager CA from
# spire/bundle-endpoint-tls.yaml, NOT SPIRE's own CA. Two reasons: SPIRE's
# CA signs SVIDs whose SAN is a URI rather than a DNS name, which Keycloak
# rejects on hostname verification; and SPIRE rotates that CA every 24
# hours, while this is a static Secret.
KEYCLOAK_NS="${KEYCLOAK_NAMESPACE:-keycloak}"

say "Issuing the bundle endpoint certificate"
oc apply -f "${OWL_ROOT}/spire/bundle-endpoint-tls.yaml"
oc -n "${SPIRE_NAMESPACE}" wait --for=condition=Ready \
  certificate/spire-bundle-endpoint --timeout=120s \
  || die "cert-manager did not issue the bundle endpoint certificate.
  Is the cert-manager operator installed?  oc get clusterissuer"

say "Publishing the CA to ${KEYCLOAK_NS}/spire-bundle-ca"
CERT="$(owl_tmpfile pem spire-bundle)"
oc -n "${SPIRE_NAMESPACE}" get secret spire-bundle-ca \
  -o jsonpath='{.data.ca\.crt}' | base64 -d > "${CERT}"
if [[ -s "${CERT}" ]]; then
  oc -n "${KEYCLOAK_NS}" delete secret spire-bundle-ca --ignore-not-found >/dev/null
  oc -n "${KEYCLOAK_NS}" create secret generic spire-bundle-ca \
    --from-file=spire-bundle-ca.pem="${CERT}"
  say "spire-bundle-ca published"
  warn "Keycloak must restart to pick up a changed truststore:
  oc -n ${KEYCLOAK_NS} rollout restart statefulset/keycloak
  (Safe now that Keycloak has a database -- see keycloak/keycloak-postgres.yaml.)"
else
  die "the spire-bundle-ca secret in ${SPIRE_NAMESPACE} has no ca.crt"
fi
rm -f "${CERT}"

say "Next: SENTINEL_AUTH=spiffe scripts/08-provision-sentinel.sh, then scripts/07"
