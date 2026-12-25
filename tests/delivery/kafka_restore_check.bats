#!/usr/bin/env bats
# scripts/drill/kafka-restore-check.sh and kafka-cli-reader.sh (Story 16.18), against an HTTP stub and a stub reader.

bats_require_minimum_version 1.8.0
load helper

ID=0198b2a0-0000-7000-8000-000000000001

setup() {
  delivery_setup
  stub_log="${BATS_TEST_TMPDIR}/requests"
  stub_url=''
  export DRILL_TOKEN_FILE="${BATS_TEST_TMPDIR}/token" DRILL_ENVIRONMENT=local DRILL_POLL_INTERVAL=1 \
    DRILL_OPERATION_TIMEOUT=2 DRILL_HEAD_TIMEOUT=2 DRILL_PODS_TIMEOUT=2 DRILL_ANCHOR_TIMEOUT=2 \
    DRILL_KAFKA_READER="${BATS_TEST_TMPDIR}/reader"
  reader 7 '41 1798000000000'
}

teardown() { stop_stub; }

# reader <head version> <anchor line>
reader() {
  cat >"${BATS_TEST_TMPDIR}/reader" <<EOF
#!/bin/sh
case "\$1" in
  end-offsets) echo 'iam.events.v1:0:40' ;;
  head-version) echo '$1' ;;
  anchor-since) echo '$2' ;;
esac
EOF
  chmod +x "${BATS_TEST_TMPDIR}/reader"
}

# status_answer <published> <pods>
status_answer() { printf '{"status":200,"body":{"committedVersion":7,"publishedVersion":%s,"pods":%s}}' "$1" "$2"; }
POD='[{"name":"gw-0","appliedVersion":7,"proofAgeMs":300}]'

# serve <status answer> <bulk operation status>
serve() {
  start_stub "$(printf '{"GET /api/policy-status":[%s],"POST /api/policy-resyncs":[{"status":202,"headers":{"Location":"/api/bulk-operations/%s"}}],"GET /api/bulk-operations/%s":[{"status":200,"body":{"status":"running"}},{"status":200,"body":{"status":"%s"}}]}' "$1" "$ID" "$ID" "$2")"
  export DRILL_IAM_URL="$stub_url"
}

drill() { run --separate-stderr scripts/drill/kafka-restore-check.sh "$@"; }
field() { jq -r "$1" <<<"$output"; }

@test "the default mode only reads and passes on equal versions" {
  serve "$(status_answer 7 "$POD")" completed
  drill
  assert_success
  [ "$(field .result)" = passed ]
  [ "$(field .versionGap)" = 0 ]
  run grep -v '^GET ' "$stub_log"
  assert_failure
}

@test "a version gap, a pod behind, a stale proof and an empty fleet each fail" {
  local case_name answer
  for case_name in version_gap pods_behind pods_behind no_pods; do
    case "${case_name}${seen:-}" in
      version_gap*) answer="$(status_answer 6 "$POD")" ;;
      pods_behind) answer="$(status_answer 7 '[{"name":"gw-0","appliedVersion":6,"proofAgeMs":1}]')" seen=1 ;;
      pods_behind1) answer="$(status_answer 7 '[{"name":"gw-0","appliedVersion":7,"proofAgeMs":15001}]')" ;;
      no_pods*) answer="$(status_answer 7 '[]')" ;;
    esac
    rm -f "${BATS_TEST_TMPDIR}/port"
    serve "$answer" completed
    drill
    stop_stub
    assert_failure 1
    [ "$(field .result)" = "$case_name" ]
  done
}

@test "the scheduled drill starts exactly one resync, reads Kafka and reports a fresh anchor" {
  serve "$(status_answer 7 "$POD")" completed
  drill --scheduled
  assert_success
  [ "$(field .headVersion)" = 7 ]
  [ "$(field .bulkOperationId)" = "$ID" ]
  [ "$(field .anchor.freshness)" = fresh ]
  [ "$(grep -c '^POST ' "$stub_log")" -eq 1 ]
  refute_output --partial 'verified'
  refute [ "$(grep -c 'not-a-token' <<<"$output$stderr")" -gt 0 ]
}

@test "a failed or a hanging resync ends the drill before a version is read" {
  serve "$(status_answer 7 "$POD")" failed
  drill --scheduled
  assert_failure 1
  [ "$(field .result)" = resync_failed ]
  [ "$(field .headVersion)" = null ]
  run grep policy-status "$stub_log"
  assert_failure
  stop_stub
  rm -f "${BATS_TEST_TMPDIR}/port"
  serve "$(status_answer 7 "$POD")" running
  drill --scheduled
  assert_failure 1
  [ "$(field .result)" = resync_not_completed ]
}

@test "a head version behind the committed one and an old anchor each fail" {
  serve "$(status_answer 7 "$POD")" completed
  reader 5 '41 1798000000000'
  drill --scheduled
  assert_failure 1
  [ "$(field .result)" = version_gap ]
  [ "$(field .versionGap)" = 2 ]
  reader 7 ''
  drill --scheduled
  assert_failure 1
  [ "$(field .result)" = anchor_stale ]
}

@test "the scheduled drill refuses production and a host outside the environment without a request" {
  serve "$(status_answer 7 "$POD")" completed
  DRILL_ENVIRONMENT=prod drill --scheduled
  assert_failure 2
  DRILL_ENVIRONMENT='' drill --scheduled
  assert_failure 2
  DRILL_ENVIRONMENT='test' drill --scheduled
  assert_failure 2
  DRILL_ENVIRONMENT='test' DRILL_IAM_URL=http://iam-control.api-gateway.svc drill --scheduled
  assert_failure 2
  DRILL_IAM_URL=http://iam-control.api-gateway-test.svc drill --scheduled
  assert_failure 2
  [ ! -s "$stub_log" ]
}

@test "a missing token file, an unreadable topic and an unknown option are errors" {
  serve "$(status_answer 7 "$POD")" completed
  DRILL_TOKEN_FILE=/nonexistent drill
  assert_failure 2
  printf '#!/bin/sh\nexit 1\n' >"${BATS_TEST_TMPDIR}/reader"
  drill --scheduled
  assert_failure 2
  run grep '^POST ' "$stub_log"
  assert_failure
  drill --write
  assert_failure 2
}

@test "the Kafka reader takes the newest head and the type member of the event value" {
  mkdir "${BATS_TEST_TMPDIR}/bin"
  cat >"${BATS_TEST_TMPDIR}/bin/kafka-console-consumer.sh" <<'EOF'
#!/bin/sh
case "$*" in
  *iam.policy.state.v1*)
    printf 'CreateTime:1\tOffset:1\tiam-version:6,iam-op:upsert\t__head\nCreateTime:2\tOffset:2\tiam-version:7,iam-op:upsert\t__head\nCreateTime:3\tOffset:3\tiam-version:9\trole/x\n' ;;
  *)
    printf 'CreateTime:4\tOffset:40\th:1\ta\t{"type":"iam.role.updated","data":"iam.security_audit.anchored"}\nCreateTime:5\tOffset:41\th:1\ta\t{"type":"iam.security_audit.anchored"}\n' ;;
esac
echo 'org.apache.kafka.common.errors.TimeoutException' >&2
exit 1
EOF
  chmod +x "${BATS_TEST_TMPDIR}/bin/kafka-console-consumer.sh"
  export KAFKA_BIN="${BATS_TEST_TMPDIR}/bin" KAFKA_BOOTSTRAP_SERVERS=localhost:9092
  run scripts/drill/kafka-cli-reader.sh head-version iam.policy.state.v1
  assert_success
  assert_output 7
  echo 'iam.events.v1:0:40' >"${BATS_TEST_TMPDIR}/offsets"
  run scripts/drill/kafka-cli-reader.sh anchor-since iam.events.v1 "${BATS_TEST_TMPDIR}/offsets"
  assert_success
  assert_output '41 5'
}
