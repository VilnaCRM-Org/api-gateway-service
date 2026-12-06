# The Hive Router sidecar of a gateway (ADR 0034, Story 5.6 of issue #27): the router binary of the pinned upstream
# release on the distroless base of the service's own production image (Dockerfile, stage `prod`).
#
# Why a rebuild: the upstream image is distroless cc-debian12 and ships libssl3, which carried a HIGH finding
# (CVE-2026-84782) with a fixed Debian version that no published router image included. The binary links only
# glibc (libc, libm, libpthread, libdl: no libssl or libcrypto), so it never loads OpenSSL: base-nossl drops the
# package instead of waiting for an upstream rebuild. Bump `ROUTER_IMAGE` with each router release (and read its NEEDED libraries again:
# a binary that starts linking OpenSSL or libgcc_s needs a matching base), and bump the base together with the one of
# the service's production image. The compose service `federation-router` builds this file and the `image-scan` job
# of .github/workflows/security.yml builds and scans it.
ARG ROUTER_IMAGE=ghcr.io/graphql-hive/router:0.3.25@sha256:47fdbbf138595958e7a785c94e15356bd95b8082f16d3d95c5a764afd5639014
FROM ${ROUTER_IMAGE} AS upstream

FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:4006ac92504be607b70de01d1f64f38288c69fcd8faa820f6d3aed266ea32ac5
LABEL org.opencontainers.image.title="federation-router" \
      org.opencontainers.image.description="Hive Router 0.3.25 (MIT, https://github.com/graphql-hive/router) on distroless base-nossl-debian13" \
      org.opencontainers.image.version="0.3.25"
WORKDIR /app
COPY --from=upstream --chmod=755 /app/hive_router /app/hive_router
USER 65532:65532
EXPOSE 4000
STOPSIGNAL SIGTERM
# The upstream entrypoint, relative to the working directory, where the router also reads router.config.yaml.
ENTRYPOINT ["./hive_router"]
