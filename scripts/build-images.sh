#!/usr/bin/env bash
# Build and push all nine images from the one Containerfile.
#
#   scripts/build-images.sh            build only
#   scripts/build-images.sh --push     build and push
#
# Needs podman or docker. Neither was available where this was written, so
# the build is unverified -- see UNVERIFIED.md.
source "$(dirname "${BASH_SOURCE[0]}")/lib-owl.sh"

REGISTRY="${OWL_IMAGE_REGISTRY:-quay.io}"
REPOSITORY="${OWL_IMAGE_REPOSITORY:-alpha-hack-program/abds-owl}"
# Default must track helm/owl/values.yaml's image.tag. They drifted once
# -- this said 0.1.0 while the chart deployed 0.1.2 -- and the only
# reason it did not bite is that .env sets OWL_IMAGE_TAG explicitly.
# Anyone building without .env would have pushed to the wrong tag.
TAG="${OWL_IMAGE_TAG:-0.1.4}"

if command -v podman >/dev/null 2>&1; then ENGINE=podman
elif command -v docker >/dev/null 2>&1; then ENGINE=docker
else die "neither podman nor docker is on PATH"
fi

BINARIES=(
  owl-mcp-fusion owl-mcp-j2-intel owl-mcp-j3-ops
  owl-mcp-j4-logistics owl-mcp-maneuver owl-mcp-fires
  owl-scenario-player owl-sentinel-runner owl-console
  owl-sensor-gen owl-sighting-console
)

# owl-session-auditor is deliberately absent: it is not a service. It is
# baked into a SANDBOX image, because /usr/local/bin is read-only inside a
# running sandbox and build time is the only chance to put it somewhere
# tamper-resistant. See images/staff-audit/Containerfile.

for binary in "${BINARIES[@]}"; do
  image="${REGISTRY}/${REPOSITORY}/${binary}:${TAG}"
  say "Building ${image}"
  "${ENGINE}" build --build-arg "BINARY=${binary}" -t "${image}" -f Containerfile "${OWL_ROOT}"
  if [[ "${1:-}" == "--push" ]]; then
    say "Pushing ${image}"
    "${ENGINE}" push "${image}"
  fi
done

say "Done. ${#BINARIES[@]} images at ${REGISTRY}/${REPOSITORY}/*:${TAG}"
say "The sandbox images are separate -- see images/*/Containerfile and docs/RUN-THE-DEMO.md step 4."
[[ "${1:-}" == "--push" ]] || warn "Not pushed. Re-run with --push when you are ready."
