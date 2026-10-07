#!/usr/bin/env bash
# Create the SENTINEL sandbox and start the pre-filter loop in it.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"
need oc helm

# The policy is set at creation. A sandbox that exists for even a moment
# with the default policy has had unrestricted egress; upstream's lesson.
POLICY="$(mktemp)"; MCP_CONFIG="$(mktemp)"
trap 'rm -f "${POLICY}" "${MCP_CONFIG}"' EXIT

helm template sentinel "${OWL_ROOT}/policies" \
  --set "openshellNamespace=${OWL_NAMESPACE}" \
  --set recipe=sentinel \
  --set "llmHost=${OWL_LLM_HOST:-api.anthropic.com}" > "${POLICY}"

say "Sandbox policy: five MCP servers, no mcp-fires, no internet, /run/spiffe denied"
grep -E '^  allow_|^    - /run/' "${POLICY}" | sed 's/^/    /'

say "Creating the sandbox"
osh sandbox create sentinel-tf1 \
  --recipe claude-code \
  --provider owl-sentinel \
  --policy "${POLICY}" \
  --wait

sed "s|<namespace>|${OWL_NAMESPACE}|g" \
  "${OWL_ROOT}/agents/sentinel/mcp.json" > "${MCP_CONFIG}"

say "Installing the prompt and the MCP config"
osh sandbox exec sentinel-tf1 -- mkdir -p /app/agents/sentinel
osh sandbox cp "${OWL_ROOT}/agents/sentinel/PROMPT.md" sentinel-tf1:/app/agents/sentinel/PROMPT.md
osh sandbox cp "${MCP_CONFIG}" sentinel-tf1:/app/agents/sentinel/mcp.json

say "Starting the pre-filter loop"
warn "Set OWL_SENTINEL_DRY_RUN=1 to watch the loop match CCIRs without spending tokens."
osh sandbox exec sentinel-tf1 --detach -- \
  env OWL_FUSION_URL="http://mcp-fusion.${OWL_NAMESPACE}.svc.cluster.local:8000/mcp" \
      OWL_SENTINEL_UNIT=TF-1 \
      SENTINEL_AUTH="${SENTINEL_AUTH:-spiffe}" \
      ${OWL_SENTINEL_DRY_RUN:+OWL_SENTINEL_DRY_RUN="${OWL_SENTINEL_DRY_RUN}"} \
      RUST_LOG=info \
      /usr/local/bin/owl-sentinel-runner

say "Follow it with: openshell sandbox logs sentinel-tf1 --workspace ${OWL_WORKSPACE} -f"
