# syntax=docker/dockerfile:1
# The suites that run against a deployed gateway (Stories 16.14 and 16.18, ADR 0039). Build from the repository root:
# make verify-image. Every base is an image that this repository pins already (make/tool-versions.mk and
# docker-compose.yml).
#   verify  k6, Schemathesis and the verify scripts; deploy/verify/run.sh is the entry point
#   drill   verify, the Kafka command-line tools and scripts/drill/: the weekly state check
FROM grafana/k6:2.3.0@sha256:2dd4756ec6e14e62778916e1eb850108e4b499304c02df56760fa0bdb0fba0b8 AS k6

FROM apache/kafka:4.3.2@sha256:852a0d49fc4e656b022e7f23785411802c9a088c78a7c5e39f33969de9c227a7 AS kafka

FROM schemathesis/schemathesis:4.33.1@sha256:ddf8b3c9e0b3ee7edfa65dad4d0c0e05c53fb5d92f99db379d40da01883474c7 AS verify
USER 0
RUN apk add --no-cache bash~=5 curl~=8 jq~=1 openssl~=3
COPY --from=k6 /usr/bin/k6 /usr/local/bin/k6
COPY deploy/verify/run.sh /verify/deploy/verify/
COPY scripts/verify/ /verify/scripts/verify/
# The stub upstream of the seeded routes: a Deployment may run it from this image with python3.
COPY scripts/ci/gateway-load-stub.py /verify/scripts/ci/
COPY tests/Load/ /verify/tests/Load/
COPY .github/openapi-spec/spec.yaml /verify/.github/openapi-spec/spec.yaml
WORKDIR /verify
# The user below cannot write to /verify.
ENV VERIFY_REPORT_DIR=/tmp/reports
# A numeric user, so that runAsNonRoot can be checked by the kubelet.
USER 1000:1000
ENTRYPOINT ["/verify/deploy/verify/run.sh"]

FROM verify AS drill
COPY --from=kafka /opt/java/openjdk /opt/java/openjdk
COPY --from=kafka /opt/kafka /opt/kafka
COPY scripts/drill/ /verify/scripts/drill/
ENV JAVA_HOME=/opt/java/openjdk PATH="/opt/java/openjdk/bin:${PATH}" LOG_DIR=/tmp/kafka-logs
ENTRYPOINT ["/verify/scripts/drill/kafka-restore-check.sh"]
