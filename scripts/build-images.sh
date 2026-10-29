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

# A hand-picked tag is the one thing `imagePullPolicy: IfNotPresent` cannot
# recover from: a node that already has <tag> cached from some earlier,
# unrelated build never notices the registry moved it, and keeps serving
# the old content forever. That happened -- twice -- with 0.1.5 and 0.1.6,
# both of which had already been used for something else weeks earlier on
# this same cluster. So the tag is DERIVED, not chosen, unless the caller
# sets OWL_IMAGE_TAG explicitly (e.g. to redeploy a known build without
# rebuilding it). A git commit makes it self-describing too -- `git show
# <tag>` always says what shipped.
if [[ -n "${OWL_IMAGE_TAG:-}" ]]; then
  TAG="${OWL_IMAGE_TAG}"
  say "OWL_IMAGE_TAG=${TAG} set explicitly; using it as-is."
else
  need git
  GIT_SHA="$(git -C "${OWL_ROOT}" rev-parse --short=12 HEAD)"
  if [[ -n "$(git -C "${OWL_ROOT}" status --porcelain --untracked-files=no)" ]]; then
    # Still unique across repeated dirty builds of the same uncommitted
    # diff -- two builds five minutes apart must not collide either.
    TAG="${GIT_SHA}-dirty-$(date +%s)"
    warn "Working tree has uncommitted changes; tagging ${TAG}. Commit first for a reproducible build."
  else
    TAG="${GIT_SHA}"
  fi
  say "Derived OWL_IMAGE_TAG=${TAG} from the git commit."
  owl_env_set OWL_IMAGE_TAG "${TAG}"
  say "Wrote it to ${OWL_ENV_FILE} so scripts/04-deploy-owl.sh deploys exactly this build."
fi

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
