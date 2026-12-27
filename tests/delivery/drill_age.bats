#!/usr/bin/env bats
# scripts/ci/check-drill-age.sh with a stand-in for `gh` (Story 16.18).

load helper

setup() {
  delivery_setup
  mkdir -p "$BATS_TEST_TMPDIR/bin"
  # Every read answers with a file; every write is recorded as one line.
  cat >"$BATS_TEST_TMPDIR/bin/gh" <<EOF
#!/usr/bin/env bash
case "\$*" in
  *'--method GET'*'/runs '*'branch=main'*'status=success'*) cat "$BATS_TEST_TMPDIR/runs.json" ;;
  *'--method GET'*'/kafka-state-drill.yml') cat "$BATS_TEST_TMPDIR/workflow.json" ;;
  *'--method GET'*'/issues '*) cat "$BATS_TEST_TMPDIR/issues.json" ;;
  *'--method POST'*) printf '%s\n' "\$*" >>"$BATS_TEST_TMPDIR/writes" ;;
  *) exit 1 ;;
esac
EOF
  chmod +x "$BATS_TEST_TMPDIR/bin/gh"
  PATH="$BATS_TEST_TMPDIR/bin:$PATH"
  export GITHUB_REPOSITORY=acme/gateway
  echo '[]' >"$BATS_TEST_TMPDIR/issues.json"
  echo '{"workflow_runs":[]}' >"$BATS_TEST_TMPDIR/runs.json"
}

ago() { date -u -d "$1 days ago" +%Y-%m-%dT%H:%M:%SZ; }
passed() { printf '{"workflow_runs":[{"created_at":"%s"}]}' "$(ago "$1")" >"$BATS_TEST_TMPDIR/runs.json"; }
since() { printf '{"created_at":"%s"}' "$(ago "$1")" >"$BATS_TEST_TMPDIR/workflow.json"; }

@test "a drill within the limit raises nothing" {
  passed 100
  run scripts/ci/check-drill-age.sh 100
  assert_success
  assert_output --partial '100 days ago, limit 100'
  assert [ ! -e "$BATS_TEST_TMPDIR/writes" ]
}

@test "an old drill opens one issue and then comments on it" {
  passed 101
  run scripts/ci/check-drill-age.sh 100
  assert_failure 1
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_equal "${#lines[@]}" 1
  assert_output --partial 'repos/acme/gateway/issues --raw-field title=Kafka state drill: overdue'
  assert_output --partial '101 days ago; the limit is 100'
  rm "$BATS_TEST_TMPDIR/writes"
  echo '[{"number":7,"title":"Kafka state drill: overdue"},{"number":3,"title":"Kafka state drill: overdue","pull_request":{}}]' >"$BATS_TEST_TMPDIR/issues.json"
  run scripts/ci/check-drill-age.sh 100
  assert_failure 1
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_output --partial 'repos/acme/gateway/issues/7/comments'
  refute_output --partial 'title='
}

@test "a drill that never ran is overdue once its workflow is old enough" {
  since 5
  run scripts/ci/check-drill-age.sh 100
  assert_success
  assert_output --partial 'never passed'
  since 101
  run scripts/ci/check-drill-age.sh 100
  assert_failure 1
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_output --partial 'The state drill never passed.'
}

@test "a refused call, an answer without a date and a bad argument are errors" {
  echo '{}' >"$BATS_TEST_TMPDIR/workflow.json"
  run scripts/ci/check-drill-age.sh 100
  assert_failure 1
  assert_output --partial 'named no date'
  rm "$BATS_TEST_TMPDIR/runs.json"
  run scripts/ci/check-drill-age.sh 100
  assert_failure
  run scripts/ci/check-drill-age.sh 0
  assert_failure 2
  assert [ ! -e "$BATS_TEST_TMPDIR/writes" ]
}
