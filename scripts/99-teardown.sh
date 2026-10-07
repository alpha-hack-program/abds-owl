#!/usr/bin/env bash
# Remove everything this demo created. Leaves Keycloak and SPIRE alone.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm openshell

warn "This deletes the OWL release, its sandboxes and namespace ${OPENSHELL_NAMESPACE}."
read -r -p "Type the namespace to confirm: " CONFIRM
[[ "${CONFIRM}" == "${OPENSHELL_NAMESPACE}" ]] || die "not confirmed; nothing was deleted"

# Each identity has its own workspace, so each delete names one.
openshell sandbox delete sentinel-tf1 --workspace "${OWL_SENTINEL_WORKSPACE:-sentinel}" 2>/dev/null || true
for user in amaya bruno; do
  openshell sandbox delete "${user}-tf1" --workspace "${user}" 2>/dev/null || true
  openshell workspace delete --name "${user}" 2>/dev/null || true
done
openshell workspace delete --name "${OWL_SENTINEL_WORKSPACE:-sentinel}" 2>/dev/null || true
helm uninstall owl -n "${OPENSHELL_NAMESPACE}" 2>/dev/null || true
oc delete namespace "${OPENSHELL_NAMESPACE}" --wait=false 2>/dev/null || true

warn "OpenShell itself, Keycloak and SPIRE are untouched."
say "To remove OpenShell too:  helm uninstall openshell -n ${OPENSHELL_NAMESPACE}"
