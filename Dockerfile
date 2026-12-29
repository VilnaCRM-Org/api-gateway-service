# syntax=docker/dockerfile:1.27@sha256:4edf897a3ffa55b89f906fc8cc78afdb3f1834cc9c7083565e611a8a7d5fe99e
# Stages: base -> chef -> planner -> builder -> prod   (production image)
#         base -> dev                                  (development image)
# The tag of this image is the toolchain version: it equals rust-toolchain.toml and rust-version (G31 rule (c)).
# The compiler always runs on the platform of the builder, also for an image of another platform (stage builder):
# emulated, the arm64 build does not end within the 60 minutes of the publish workflow (docs/service-release.md).
FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS base
WORKDIR /app
ENV CARGO_TERM_COLOR=always \
    CARGO_NET_RETRY=10 \
    CARGO_INCREMENTAL=0 \
    SQLX_OFFLINE=true

FROM base AS chef
ARG CARGO_CHEF_VERSION=0.1.78
RUN cargo install cargo-chef --locked --version "${CARGO_CHEF_VERSION}" \
 && rm -rf "${CARGO_HOME}/registry"

# The recipe holds manifests and the lock file only: it changes only when dependencies change.
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
# The Rust target of the image. For another platform than that of the builder it also installs the C cross compiler.
# `build.target` in the configuration of cargo holds for `cargo build` below, so it writes to target/<triple>/.
ARG BUILDARCH
ARG TARGETARCH
# hadolint ignore=DL3008 # build stage only: the cross compiler follows the Debian suite of the base image, and an exact version would break the build when the mirror drops it
RUN case "${TARGETARCH}" in amd64) arch=x86_64 ;; arm64) arch=aarch64 ;; *) echo "unsupported platform: ${TARGETARCH}" >&2; exit 1 ;; esac \
 && target="${arch}-unknown-linux-gnu" \
 && echo "${target}" > /rust-target \
 && echo "${arch}-linux-gnu-gcc" > /c-compiler \
 && printf '[build]\ntarget = "%s"\n' "${target}" > "${CARGO_HOME}/config.toml" \
 && if [ "${TARGETARCH}" != "${BUILDARCH}" ]; then \
      apt-get update \
      && apt-get install -y --no-install-recommends "crossbuild-essential-${TARGETARCH}" \
      && rm -rf /var/lib/apt/lists/* \
      && rustup target add "${target}" \
      && printf '[target.%s]\nlinker = "%s-linux-gnu-gcc"\n' "${target}" "${arch}" >> "${CARGO_HOME}/config.toml"; \
    fi
COPY --from=planner /app/recipe.json recipe.json
# Dependency layer: rebuilt only when a manifest or Cargo.lock changes. cargo-chef does not read
# `build.target`: without the option it leaves its dummy libraries in target/<triple>/.
RUN cargo chef cook --release --locked --package service --recipe-path recipe.json --target "$(cat /rust-target)"
# Application layer. `.sqlx/` and `migrations/` arrive with this COPY.
COPY . .
RUN cargo build --release --locked --package service --bin service \
 && install -D target/*/release/service /out/service \
 && install -D "$("$(cat /c-compiler)" -print-file-name=libgcc_s.so.1)" /out/lib/libgcc_s.so.1

FROM base AS dev
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl git jq make xz-utils \
 && rm -rf /var/lib/apt/lists/*
RUN rustup component add clippy rustfmt llvm-tools-preview
COPY make/tool-versions.mk /tmp/tooling/make/tool-versions.mk
COPY scripts/install-tools.sh scripts/install-bats.sh /tmp/tooling/scripts/
RUN --mount=type=secret,id=github_token,env=GITHUB_TOKEN \
    /tmp/tooling/scripts/install-tools.sh --with-watchexec \
 && /tmp/tooling/scripts/install-bats.sh --prefix /opt/bats \
 && rm -rf /tmp/tooling "${CARGO_HOME}/registry"
# Any uid may use the image: cargo state, the home directory and the build directory are world-writable
# mount points outside /app, so nothing is created in a bind-mounted checkout. The home directory has no sticky
# bit: the common-utils feature of .devcontainer/ appends as root to the .bashrc it gave the user there, which
# fs.protected_regular (set on hosted runners) refuses in a sticky world-writable directory owned by root.
RUN mkdir -p /cargo /home/dev /cargo-target \
 && chmod 1777 /cargo /cargo-target \
 && chmod 0777 /home/dev
ENV CARGO_INCREMENTAL=1 \
    CARGO_HOME=/cargo \
    CARGO_TARGET_DIR=/cargo-target \
    HOME=/home/dev \
    BATS_LIB_PATH=/opt/bats/lib \
    PATH=/opt/bats/core/bin:/usr/local/cargo/bin:${PATH}
EXPOSE 8081
CMD ["watchexec", "--restart", "--stop-signal", "SIGTERM", "--watch", "crates", "--watch", "migrations", "--watch", "Cargo.toml", "--watch", "Cargo.lock", "--", "cargo", "run", "--locked", "-p", "service", "--", "serve"]

# The binary links only glibc and libgcc_s (TLS is rustls), so the image carries no OpenSSL: base-nossl plus the
# builder's libgcc_s, which is all that `cc` adds that the binary uses.
FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:a6d287ece9070d33e24682f426e24c95f3ee30ca5a5ffc0826d6be87aba0441b AS prod
LABEL org.opencontainers.image.licenses="CC0-1.0"
COPY --from=builder /out/service /app/service
COPY --from=builder /out/lib/libgcc_s.so.1 /usr/lib/libgcc_s.so.1
# mimalloc, the global allocator of crates/service/src/main.rs, reads its options from the environment when the
# process starts. Its defaults commit the arenas up front and keep freed pages for 10 ms before they go back to the
# kernel, which cost the gateway and iam-control about twice the resident memory of the system allocator (measured in
# Story 2.2 of #23, docs/operations.md). Committing on first touch and giving freed pages back at once removes that,
# and keeps the CPU gain of the allocator. The pair is asserted by crates/service/src/main/tests.rs.
# SERVICE_REVISION is the field `release` of every log line; the publish workflow passes the commit.
ARG SERVICE_REVISION=unknown
ENV APP_ENV=prod \
    APP_HOST=0.0.0.0 \
    APP_PORT=8081 \
    MIMALLOC_ARENA_EAGER_COMMIT=0 \
    MIMALLOC_PURGE_DELAY=0 \
    SERVICE_REVISION="${SERVICE_REVISION}"
USER 65532:65532
# 8081: `service serve` (iam-control); 8443 (8080 for plain HTTP behind the platform edge), 9090 and 9092: the
# public, internal and probe listeners of `service gateway`.
EXPOSE 8080 8081 8443 9090 9092
STOPSIGNAL SIGTERM
# distroless has no shell, curl or wget: the binary probes itself (exec form is mandatory). This is the check of the
# default mode; a container that runs `service gateway` replaces it with `["/app/service", "healthcheck", "--mode",
# "gateway"]`, which probes `/ping` on the probe listener (the compose service `iam-gateway` does).
HEALTHCHECK --interval=10s --timeout=3s --start-period=10s --retries=3 CMD ["/app/service", "healthcheck"]
ENTRYPOINT ["/app/service"]
CMD ["serve"]
