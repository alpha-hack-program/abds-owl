# One Containerfile, nine images.
#
# Every binary in the workspace shares the same build, so they cannot drift
# apart in toolchain or base image:
#
#   podman build --build-arg BINARY=owl-mcp-fusion -t quay.io/.../owl-mcp-fusion:0.1.0 .
#
# scripts/build-images.sh builds all nine.

# ---------------------------------------------------------------- builder
#
# Plain ubi9 plus rustup, NOT ubi9/rust-toolset: that image does not exist
# on registry.access.redhat.com and the pull fails with "Repo not found".
# This is upstream's pattern, verified live -- see
# openshell-demos util/audit-dashboard/Containerfile.
#
# gcc and make are for `ring`, which sqlx and reqwest pull in through
# tls-rustls-ring. Nothing here needs OpenSSL: every TLS dependency in the
# workspace is rustls.
FROM registry.access.redhat.com/ubi9/ubi:9.6 AS builder

RUN dnf install -y gcc gcc-c++ make pkg-config perl \
 && dnf clean all \
 && rm -rf /var/cache/dnf

ENV RUSTUP_HOME=/opt/rust \
    CARGO_HOME=/opt/rust \
    PATH=/opt/rust/bin:$PATH
# edition 2024 needs 1.85 or newer; stable is well past that.
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --default-toolchain stable --no-modify-path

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
COPY crates/owl-sensor-gen/Cargo.toml crates/owl-sensor-gen/
COPY crates/owl-sentinel-runner/Cargo.toml crates/owl-sentinel-runner/
COPY crates/owl-console/Cargo.toml crates/owl-console/
# Not built into any image, but both are workspace members, and cargo
# refuses to load a workspace whose members are missing -- so `cargo fetch
# --locked` below fails without them.
COPY crates/owl-session-auditor/Cargo.toml crates/owl-session-auditor/
COPY crates/owl-env/Cargo.toml crates/owl-env/
# The desktop app and its engine. They run on the operator's laptop and
# are never containerised -- but the lines above apply: a workspace
# member with no manifest here makes `cargo fetch --locked` fail, and the
# failure lands after the slow layer.
COPY crates/owl-app-core/Cargo.toml crates/owl-app-core/
COPY crates/owl-app-gpui/Cargo.toml crates/owl-app-gpui/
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
    cargo fetch --locked; \
    # Actually COMPILE the dependencies, do not merely download them. This
    # layer is shared by all nine images, so the whole external dependency
    # tree is built once rather than once per binary -- the difference
    # measured here was about twelve minutes an image against three.
    cargo build --release --locked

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
