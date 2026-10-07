# One Containerfile, nine images.
#
# Every binary in the workspace shares the same build, so they cannot drift
# apart in toolchain or base image:
#
#   podman build --build-arg BINARY=owl-mcp-fusion -t quay.io/.../owl-mcp-fusion:0.1.0 .
#
# scripts/build-images.sh builds all nine.

# ---------------------------------------------------------------- builder
FROM registry.access.redhat.com/ubi9/rust-toolset:latest AS builder

WORKDIR /build
USER 0

# Manifests first, then a throwaway build, so a change to a source file does
# not re-download and re-compile every dependency.
COPY Cargo.toml Cargo.lock ./
COPY crates/owl-core/Cargo.toml crates/owl-core/
COPY crates/owl-mcp-fusion/Cargo.toml crates/owl-mcp-fusion/
COPY crates/owl-mcp-j2-intel/Cargo.toml crates/owl-mcp-j2-intel/
COPY crates/owl-mcp-j3-ops/Cargo.toml crates/owl-mcp-j3-ops/
COPY crates/owl-mcp-j4-logistics/Cargo.toml crates/owl-mcp-j4-logistics/
COPY crates/owl-mcp-maneuver/Cargo.toml crates/owl-mcp-maneuver/
COPY crates/owl-mcp-fires/Cargo.toml crates/owl-mcp-fires/
COPY crates/owl-scenario-player/Cargo.toml crates/owl-scenario-player/
COPY crates/owl-sentinel-runner/Cargo.toml crates/owl-sentinel-runner/
COPY crates/owl-console/Cargo.toml crates/owl-console/
RUN set -eux; \
    for crate in crates/*/; do \
      mkdir -p "${crate}src"; \
      if grep -q '^\[lib\]' "${crate}Cargo.toml" 2>/dev/null || [ "${crate}" = "crates/owl-core/" ]; then \
        echo '' > "${crate}src/lib.rs"; \
      else \
        echo 'fn main() {}' > "${crate}src/main.rs"; \
      fi; \
    done; \
    # owl-core include_str!s the seed, so it must exist for this to compile.
    mkdir -p seed && echo '{}' > seed/scene1-seed.json; \
    cargo fetch --locked

# The real sources. The seed and the migrations are baked in: a server must
# not depend on a file being mounted, and the migrations ship with the
# binary that applies them.
COPY crates/ crates/
COPY seed/ seed/
COPY migrations/ migrations/
COPY keycloak/ keycloak/

ARG BINARY
RUN test -n "${BINARY}" || { echo "pass --build-arg BINARY=<crate>"; exit 1; }
# Touch so the dummy-source cache layer above is definitely invalidated.
RUN find crates -name '*.rs' -exec touch {} + \
 && cargo build --release --locked --bin "${BINARY}" \
 && cp "target/release/${BINARY}" /build/owl-binary

# ---------------------------------------------------------------- runtime
FROM registry.access.redhat.com/ubi9/ubi-minimal:latest

ARG BINARY
LABEL org.opencontainers.image.title="ABDS OWL ${BINARY}" \
      org.opencontainers.image.description="ABDS OWL scene 1. Fictional exercise data." \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/alpha-hack-program/abds-owl"

# ca-certificates for the Keycloak token endpoint; nothing else is needed.
RUN microdnf install -y ca-certificates \
 && microdnf clean all \
 && rm -rf /var/cache/yum

COPY --from=builder /build/owl-binary /usr/local/bin/owl-binary

# An arbitrary high UID, so the image runs unchanged under OpenShift's
# random-UID SCC.
USER 1001
WORKDIR /app

# Overridden by the Helm chart for the MCP servers, which bind loopback only
# so that the Envoy sidecar is the only way in.
ENV BIND_ADDRESS=0.0.0.0:8080 \
    RUST_LOG=info

ENTRYPOINT ["/usr/local/bin/owl-binary"]
