#!/usr/bin/env bats
# The verification of a deployed release (Story 16.14) against the chart in a cluster: green on a good release, red on a
# route policy that was broken on purpose. It writes to the verify host only.

load helper

setup_file() {
  cluster_setup
  local listener
  mkdir -p "$BATS_FILE_TMPDIR/bin"
  ln -s "$REPO_ROOT/tests/k3d/container-tool.sh" "$BATS_FILE_TMPDIR/bin/k6"
  ln -s "$REPO_ROOT/tests/k3d/container-tool.sh" "$BATS_FILE_TMPDIR/bin/schemathesis"
  : >"$BATS_FILE_TMPDIR/forwards"
  for listener in 'iam-control 18083:8081' 'iam-gateway 18080:8080' 'iam-gateway-decision 19091:9091'; do
    # shellcheck disable=SC2086 # a name and a pair of ports
    kubectl --namespace "$NAMESPACE" port-forward service/${listener} >/dev/null 2>&1 3>&- 4>&- &
    echo $! >>"$BATS_FILE_TMPDIR/forwards"
  done
  eventually 20 curl --silent --output /dev/null http://localhost:18083/api/health
  eventually 20 curl --silent --output /dev/null http://localhost:18080/
  mend
}
teardown_file() {
  mend
  xargs kill <"$BATS_FILE_TMPDIR/forwards" 2>/dev/null || true
}

# Takes the broken policy of the second test back, also when an earlier run left it.
mend() {
  local id version
  while read -r id version; do
    k exec pod/probe -- python3 -c 'import sys, urllib.request
urllib.request.urlopen(urllib.request.Request(sys.argv[1], method="DELETE", headers=dict(h.split(": ", 1) for h in sys.argv[2:])))' \
      "http://iam-control:8081/api/user-roles/${id}" "Authorization: Bearer $(token "$ADMINISTRATOR")" "If-Match: \"${version}\"" </dev/null
  done < <(iam GET '/api/user-roles?subjectKind=service&subjectId=verify-stranger' | tail -n +2 | jq -r '.items[] | "\(.id) \(.version)"')
}

setup() {
  cluster_setup
  local subject
  for subject in "$ADMINISTRATOR" verify-reader verify-stranger; do
    (umask 077; token "$subject" 900 >"$BATS_TEST_TMPDIR/$subject")
  done
  export PATH="$BATS_FILE_TMPDIR/bin:$PATH" VERIFY_DOMAIN=localhost VERIFY_HOST="$VERIFY_NAME" VERIFY_STUB_NAMESPACE=stub-test \
    VERIFY_BASE_URL=http://localhost:18080 VERIFY_IAM_URL=http://localhost:18083 VERIFY_DECISION_URL=http://localhost:19091 \
    VERIFY_ADMIN_TOKEN_FILE="$BATS_TEST_TMPDIR/$ADMINISTRATOR" VERIFY_TOKEN_FILE="$BATS_TEST_TMPDIR/verify-reader" \
    VERIFY_STRANGER_TOKEN_FILE="$BATS_TEST_TMPDIR/verify-stranger" VERIFY_REPORT_DIR="$STATE/reports/${BATS_TEST_NUMBER}"
}

lanes() { jq -c --arg status "$1" '[.lanes[] | select(.status == $status) | .lane]' "$VERIFY_REPORT_DIR/summary.json"; }

@test "the verification of a good release is green" {
  run deploy/verify/run.sh verify
  # The log of a red lane, whose credentials run.sh blanked. Bats shows it when the test fails.
  jq -r '.lanes[] | select(.status != "passed") | .lane' "$VERIFY_REPORT_DIR/summary.json" | while read -r lane; do tail -n 60 "$VERIFY_REPORT_DIR/${lane}.log"; done
  assert_success
  assert_equal "$(lanes passed)" '["guard","seed","verify-smoke","event-stream","schemathesis","load-health"]'
}

@test "a route policy that lets everybody in makes the verification red" {
  local role
  run iam GET '/api/roles?limit=100'
  role="$(tail -n +2 <<<"$output" | jq -r '.items[] | select(.name == "verify-reader") | .id')"
  run iam POST /api/user-roles "{\"subject\":{\"kind\":\"service\",\"id\":\"verify-stranger\"},\"roleId\":\"${role}\",\"scope\":{\"kind\":\"global\"}}"
  assert_line --index 0 201
  run deploy/verify/run.sh verify
  assert_failure 1
  assert_equal "$(jq -r .status "$VERIFY_REPORT_DIR/summary.json")" failed
  run lanes failed
  assert_output --partial verify-smoke
}

@test "the read-only profile of prod is green and sends no credential" {
  export VERIFY_PROBES_FILE=deploy/verify/probes.json
  unset VERIFY_ADMIN_TOKEN_FILE VERIFY_TOKEN_FILE VERIFY_STRANGER_TOKEN_FILE
  run deploy/verify/run.sh smoke
  assert_success
  assert_equal "$(lanes passed)" '["probes"]'
}

@test "an idle stream stays open over two heartbeats of its upstream" {
  (umask 077; printf 'Authorization: Bearer %s\n' "$(token verify-reader)" >"$BATS_TEST_TMPDIR/authorization")
  run curl --silent --no-buffer --max-time 100 --header "@$BATS_TEST_TMPDIR/authorization" --header "Host: $VERIFY_NAME" \
    http://localhost:18080/stream/heartbeat
  assert_failure 28
  assert [ "$(grep -c '^: heartbeat' <<<"$output")" -ge 2 ]
}
