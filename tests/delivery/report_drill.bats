#!/usr/bin/env bats
# scripts/ci/report-drill.sh with a stand-in for `gh` (Story 16.18).

load helper

RUN=https://github.com/acme/gateway/actions/runs/1

setup() {
  delivery_setup
  mkdir -p "$BATS_TEST_TMPDIR/bin"
  # A list answers with `issues.json`; every write is recorded as one line.
  cat >"$BATS_TEST_TMPDIR/bin/gh" <<EOF
#!/usr/bin/env bash
case "\$*" in
  *'--method GET'*) cat "$BATS_TEST_TMPDIR/issues.json" ;;
  *) printf '%s\n' "\$*" | tr '\n' ' ' >>"$BATS_TEST_TMPDIR/writes"; echo >>"$BATS_TEST_TMPDIR/writes" ;;
esac
EOF
  chmod +x "$BATS_TEST_TMPDIR/bin/gh"
  PATH="$BATS_TEST_TMPDIR/bin:$PATH"
  export GITHUB_REPOSITORY=acme/gateway
  echo '[]' >"$BATS_TEST_TMPDIR/issues.json"
}

drill() {
  printf '{"drill":"kafka-state-check","result":"%s","windowSeconds":61,"committedVersion":9,"headVersion":9,"pods":[{}],"anchor":{"freshness":"fresh"}}' "$1" \
    >"$BATS_TEST_TMPDIR/drill.json"
  run scripts/ci/report-drill.sh "$BATS_TEST_TMPDIR/drill.json" "$RUN" "${2:-success}"
}

@test "a passed drill opens the record once and then comments on it" {
  drill passed
  assert_success
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_output --partial 'repos/acme/gateway/issues --raw-field title=Kafka state drill: record'
  assert_output --partial 'passed, window 61 s, committed version 9, version in Kafka 9'
  assert_equal "${#lines[@]}" 1
  rm "$BATS_TEST_TMPDIR/writes"
  echo '[{"number":7,"title":"Kafka state drill: record"},{"number":3,"title":"Kafka state drill: record","pull_request":{}}]' >"$BATS_TEST_TMPDIR/issues.json"
  drill passed
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_output --partial 'repos/acme/gateway/issues/7/comments'
  refute_output --partial 'title='
}

@test "a failed drill is recorded and opens an issue" {
  drill version_gap
  assert_success
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_equal "${#lines[@]}" 2
  assert_line --index 0 --partial 'version_gap'
  assert_line --index 1 --partial 'title=Nightly failed: Kafka state drill'
}

@test "a report that says passed does not hide a job that failed afterwards" {
  drill passed failure
  assert_success
  assert_output --partial "recorded 'job_failure'"
  run cat "$BATS_TEST_TMPDIR/writes"
  assert_equal "${#lines[@]}" 2
  assert_line --index 1 --partial 'title=Nightly failed: Kafka state drill'
}

@test "a drill without a report, or with an unreadable one, counts as failed" {
  run scripts/ci/report-drill.sh "$BATS_TEST_TMPDIR/absent" "$RUN" failure
  assert_success
  assert_output --partial "recorded 'missing'"
  echo 'no json' >"$BATS_TEST_TMPDIR/drill.json"
  run scripts/ci/report-drill.sh "$BATS_TEST_TMPDIR/drill.json" "$RUN" success
  assert_output --partial "recorded 'missing'"
  run grep -c 'title=Nightly failed' "$BATS_TEST_TMPDIR/writes"
  assert_output 2
}

@test "a refused call and a bad argument are errors" {
  printf '#!/bin/sh\nexit 1\n' >"$BATS_TEST_TMPDIR/bin/gh"
  drill passed
  assert_failure
  # shellcheck disable=SC2016 # the text itself is the bad argument
  run scripts/ci/report-drill.sh "$BATS_TEST_TMPDIR/drill.json" 'https://x/$(id)'
  assert_failure 2
}
