#!/usr/bin/env bash
# Remove everything this demo created. Leaves Keycloak and SPIRE alone.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm

warn "This deletes the OWL release, its sandboxes and namespace ${OWL_NAMESPACE}."
read -r -p "Type the namespace to confirm: " CONFIRM
[[ "${CONFIRM}" == "${OWL_NAMESPACE}" ]] || die "not confirmed; nothing was deleted"

for sandbox in sentinel-tf1 dana-tf1 bob-tf1; do
  osh sandbox delete "${sandbox}" 2>/dev/null || true
done
helm uninstall owl -n "${OWL_NAMESPACE}" 2>/dev/null || true
oc delete namespace "${OWL_NAMESPACE}" --wait=false 2>/dev/null || true

say "Gone. Keycloak's realm and SPIRE are untouched; remove them by hand if you want to."
