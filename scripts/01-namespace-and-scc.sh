#!/usr/bin/env bash
# Create the namespace and grant the SCCs OpenShell and SPIRE need.
# Namespace naming follows upstream: one namespace, named for the demo.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc

say "Creating namespace ${OWL_NAMESPACE}"
oc get namespace "${OWL_NAMESPACE}" >/dev/null 2>&1 \
  || oc create namespace "${OWL_NAMESPACE}"

say "Granting SCCs"
# OpenShell sandboxes need anyuid; the SPIRE agent needs privileged for its
# hostPath mounts. Both are upstream's requirements, not OWL's.
oc adm policy add-scc-to-user anyuid \
  -z default -n "${OWL_NAMESPACE}"
oc adm policy add-scc-to-user privileged \
  -z spire-agent -n "${OWL_NAMESPACE}" 2>/dev/null \
  || warn "could not grant privileged to spire-agent; run 05-deploy-spire.sh first if you want SPIRE"

say "Done"
