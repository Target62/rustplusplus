# syntax=docker/dockerfile:1.7
#
# csl-api backend image. Build from the REPOSITORY ROOT (the workspace is the build context):
#
#   docker build -f services/api/Dockerfile -t csl-api:dev .
#
# Stages: chef (toolchain + cargo-chef) -> planner (dependency recipe) -> builder (cached
# dependency layer, then the binary) -> admin (optional apps/admin/dist) -> runtime.
# BuildKit is required (cache mounts, glob COPY idiom). See infra/deploy/README.md.

ARG RUST_VERSION=1.97
ARG DEBIAN_RELEASE=bookworm

# ---------------------------------------------------------------------------- chef
FROM rust:${RUST_VERSION}-slim-${DEBIAN_RELEASE} AS chef
# aws-lc-sys (rustls) needs a C toolchain and cmake.
# hadolint ignore=DL3008
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential cmake pkg-config ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN cargo install cargo-chef --locked --version 0.1.71
WORKDIR /src

# ---------------------------------------------------------------------------- planner
FROM chef AS planner
COPY . .
# rust-toolchain.toml pins rustup targets (windows) that the container does not need.
RUN rm -f rust-toolchain.toml \
    && cargo chef prepare --recipe-path recipe.json

# ---------------------------------------------------------------------------- builder
FROM chef AS builder
COPY --from=planner /src/recipe.json recipe.json
# Dependency layer: only invalidated when a Cargo.toml / Cargo.lock changes.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    cargo chef cook --release --locked --recipe-path recipe.json -p csl-api
COPY . .
RUN rm -f rust-toolchain.toml
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    cargo build --release --locked -p csl-api --bin csl-api \
    && cp target/release/csl-api /csl-api \
    && (strip /csl-api || true)

# ---------------------------------------------------------------------------- admin
# Optional: the built admin SPA. `apps/admin/dis[t]` matches nothing when the SPA has not been
# built (then only the Dockerfile itself is copied, and removed again), so the image builds
# with or without it. CI builds `apps/admin` first and passes the dist folder in the context.
FROM scratch AS admin-src
COPY services/api/Dockerfile apps/admin/dis[t] /admin/

FROM debian:${DEBIAN_RELEASE}-slim AS admin
COPY --from=admin-src /admin /srv/admin
RUN rm -f /srv/admin/Dockerfile \
    && if [ -z "$(ls -A /srv/admin 2>/dev/null)" ]; then echo "no admin SPA embedded" >&2; fi

# ---------------------------------------------------------------------------- runtime
FROM debian:${DEBIAN_RELEASE}-slim AS runtime
# curl is only for the container HEALTHCHECK.
# hadolint ignore=DL3008
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl tini \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 csl \
    && useradd --system --uid 10001 --gid csl --no-create-home --shell /usr/sbin/nologin csl

COPY --from=builder /csl-api /usr/local/bin/csl-api
COPY --from=admin --chown=root:root /srv/admin /srv/admin

ENV CSL_BIND_ADDR=0.0.0.0:8080 \
    CSL_ADMIN_DIR=/srv/admin \
    RUST_LOG=info,sqlx=warn

USER 10001:10001
EXPOSE 8080

# /health is liveness; /health/ready also checks the database (see services/api/README.md).
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["curl", "--fail", "--silent", "--show-error", "http://127.0.0.1:8080/health"]

# tini reaps zombies and forwards SIGTERM so the graceful shutdown in main.rs runs.
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/csl-api"]

LABEL org.opencontainers.image.title="csl-api" \
      org.opencontainers.image.description="CSL Capture backend API" \
      org.opencontainers.image.source="https://github.com/Target62/rustplusplus"
