#!/usr/bin/env bats
# scripts/verify/ and deploy/verify/run.sh (Story 16.14, ADR 0039), against an HTTP stub.

bats_require_minimum_version 1.8.0
load helper

setup() {
  delivery_setup
  stub_log="${BATS_TEST_TMPDIR}/requests"
  stub_url=''
  export VERIFY_DOMAIN=localhost VERIFY_HOST=verify.localhost VERIFY_IAM_URL=http://127.0.0.1:1
  unset VERIFY_BASE_URL VERIFY_DECISION_URL
}

teardown() { stop_stub; }

guard_refuses() {
  run env "$@" scripts/verify/guard.sh
  assert_failure 2
  assert_output --partial refused
}

@test "the guard accepts the test environment and a local cluster" {
  run scripts/verify/guard.sh
  assert_success
  run env VERIFY_DOMAIN=vilnacrmtest.com VERIFY_HOST=verify.vilnacrmtest.com VERIFY_BASE_URL=https://verify.vilnacrmtest.com \
    VERIFY_IAM_URL=http://iam-control.api-gateway-test.svc.cluster.local:8081 scripts/verify/guard.sh
  assert_success
}

@test "the guard refuses production, look-alike hosts and unset values" {
  local test=(VERIFY_DOMAIN=vilnacrmtest.com VERIFY_HOST=verify.vilnacrmtest.com)
  guard_refuses VERIFY_DOMAIN=vilnacrm.com VERIFY_HOST=verify.vilnacrm.com
  guard_refuses VERIFY_DOMAIN=
  guard_refuses VERIFY_HOST=api.localhost
  guard_refuses VERIFY_HOST=
  guard_refuses VERIFY_IAM_URL=
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://iam-control.api-gateway.svc.cluster.local:8081
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://iam-control.api-gateway-test.svc.example.com
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://user@iam-control.api-gateway-test.svc
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://127.0.0.1:8081
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://iam-control.api-gateway-test.svc VERIFY_BASE_URL=https://api.vilnacrm.com
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://iam-control.api-gateway-test.svc VERIFY_BASE_URL=http://verify.vilnacrmtest.com
  guard_refuses "${test[@]}" VERIFY_IAM_URL=http://iam-control.api-gateway-test.svc VERIFY_DECISION_URL=http://iam-gateway.api-gateway.svc
}

@test "the guard refuses a route set of another host and an empty one" {
  local file="${BATS_TEST_TMPDIR}/routes.json"
  echo '{"host":"verify.localhost","routes":[{"pathPattern":"/v1"}]}' >"$file"
  run scripts/verify/guard.sh "$file"
  assert_success
  local text
  for text in '{"host":"api.localhost","routes":[{}]}' '{"host":"verify.localhost","routes":[{"host":"api.localhost"}]}' \
    '{"host":"verify.localhost","routes":[]}' 'not json'; do
    echo "$text" >"$file"
    run scripts/verify/guard.sh "$file"
    assert_failure 2
  done
}

@test "the seed stops at the guard before any request" {
  start_stub '{}'
  VERIFY_DOMAIN=vilnacrm.com VERIFY_HOST=verify.vilnacrm.com VERIFY_IAM_URL="$stub_url" \
    VERIFY_ADMIN_TOKEN_FILE="${BATS_TEST_TMPDIR}/token" run scripts/verify/seed.sh
  assert_failure 2
  [ ! -s "$stub_log" ]
}

@test "the seed ends with the answer of a refused call and never prints the token" {
  start_stub '{"POST /api/rate-policies":[{"status":403,"body":{"title":"Forbidden"}}]}'
  VERIFY_IAM_URL="$stub_url" VERIFY_ADMIN_TOKEN_FILE="${BATS_TEST_TMPDIR}/token" run scripts/verify/seed.sh
  assert_failure 1
  assert_output --partial 'answered 403'
  refute_output --partial 'not-a-token'
}

@test "read-only requests compare the status and the marker" {
  start_stub '{"GET /ping":[{"status":200,"headers":{"Server-Timing":"gw"},"body":"pong"}],"HEAD /ping":[{"status":200}],
    "GET /moved":[{"status":302,"headers":{"Location":"/ping"}}]}'
  target "$stub_url"
  run scripts/verify/readonly.sh request GET /ping 200 body:pong
  assert_success
  run scripts/verify/readonly.sh request HEAD /ping 200 header:date
  assert_success
  run scripts/verify/readonly.sh request GET /ping 200 body:other
  assert_failure 1
  run scripts/verify/readonly.sh request GET /ping 200 header:x-absent
  assert_failure 1
  run scripts/verify/readonly.sh request GET /ping 404
  assert_failure 1
  run scripts/verify/readonly.sh request GET /moved 200
  assert_failure 1
}

@test "writes, the management API and unusual spellings are refused before a request" {
  start_stub '{}'
  target "$stub_url"
  local method path
  for method in POST PUT PATCH DELETE OPTIONS get; do
    run scripts/verify/readonly.sh request "$method" /ping 200
    assert_failure 2
  done
  for path in /api/roles /API/Roles /api/health /api/users/1/token-cutoff //api/roles /x/../api/roles /api/%72oles \
    '/ping?x=1' '/ping#a' ping /./ping; do
    run scripts/verify/readonly.sh request GET "$path" 200
    assert_failure 2
  done
  VERIFY_BASE_URL=http://iam-control.api-gateway.svc run scripts/verify/readonly.sh request GET /ping 200
  assert_failure 2
  VERIFY_BASE_URL=http://gateway.svc:8081 run scripts/verify/readonly.sh request GET /ping 200
  assert_failure 2
  [ ! -s "$stub_log" ]
}

@test "the refused management paths are those of the OpenAPI contract" {
  local contract refused
  contract="$(sed -n -E 's#^  /api/([^/:]+).*#\1#p' .github/openapi-spec/spec.yaml | sort -u)"
  refused="$(sed -n '/^MANAGEMENT="/,/"$/p' scripts/verify/readonly.sh | tr -d '"' | sed 's/^MANAGEMENT=//' | xargs -n1 | sort -u)"
  assert_equal "$refused" "$contract"
}

@test "probes are all checked first, and an empty or forbidden list sends nothing" {
  start_stub '{"GET /ping":[{"status":200}]}'
  target "$stub_url"
  local file="${BATS_TEST_TMPDIR}/probes.json"
  echo '[{"path":"/ping","status":200},{"method":"DELETE","path":"/v1/items","status":204}]' >"$file"
  run scripts/verify/readonly.sh probes "$file"
  assert_failure 2
  echo '[]' >"$file"
  run scripts/verify/readonly.sh probes "$file"
  assert_failure 2
  [ ! -s "$stub_log" ]
  echo '[{"path":"/absent","status":200},{"path":"/ping","status":200}]' >"$file"
  run scripts/verify/readonly.sh probes "$file"
  assert_failure 1
  [ "$(wc -l <"$stub_log")" -eq 2 ]
}

@test "the certificate check tells one certificate from another" {
  local name port=$((20000 + RANDOM % 20000)) attempts=50
  for name in served other; do
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 -subj "/CN=${name}" \
      -keyout "${BATS_TEST_TMPDIR}/${name}.key" -out "${BATS_TEST_TMPDIR}/${name}.crt" 2>/dev/null
  done
  openssl s_server -accept "$port" -cert "${BATS_TEST_TMPDIR}/served.crt" -key "${BATS_TEST_TMPDIR}/served.key" -quiet \
    3>&- >/dev/null 2>&1 &
  keep_until_teardown $!
  while [ "$attempts" -gt 0 ]; do
    attempts=$((attempts - 1))
    run scripts/verify/readonly.sh chain "127.0.0.1:${port}" localhost "${BATS_TEST_TMPDIR}/served.crt"
    [ "$status" -ne 0 ] || break
    sleep 0.1
  done
  assert_success
  run scripts/verify/readonly.sh chain "127.0.0.1:${port}" localhost "${BATS_TEST_TMPDIR}/other.crt"
  assert_failure 1
}

@test "the smoke profile sends only reads and reports each lane" {
  start_stub '{"GET /ping":[{"status":200}]}'
  target "$stub_url"
  export VERIFY_PROBES_FILE="${BATS_TEST_TMPDIR}/probes.json"
  echo '[{"path":"/ping","status":200}]' >"$VERIFY_PROBES_FILE"
  run deploy/verify/run.sh smoke
  assert_success
  assert_equal "$(jq -c '[.status, .lanes[].status]' "${VERIFY_REPORT_DIR}/summary.json")" '["passed","passed"]'
  assert_equal "$(cat "$stub_log")" 'GET /ping'
}

@test "a lane without its settings is not run and makes the profile red" {
  target http://127.0.0.1:1
  unset VERIFY_PROBES_FILE
  VERIFY_TLS_NAME=localhost run deploy/verify/run.sh smoke
  assert_failure 1
  assert_equal "$(jq -c '[.status, .lanes[].status]' "${VERIFY_REPORT_DIR}/summary.json")" '["failed","not_run","not_run"]'
}

@test "the verify profile runs no lane after the guard refused" {
  VERIFY_BASE_URL=https://verify.vilnacrm.com VERIFY_DOMAIN=vilnacrm.com VERIFY_HOST=verify.vilnacrm.com \
    run deploy/verify/run.sh verify
  assert_failure 2
  assert_equal "$(jq -c '[.lanes[] | [.lane, .status]]' "${VERIFY_REPORT_DIR}/summary.json")" '[["guard","failed"]]'
}

# fake_tools <tool that fails>: k6, schemathesis, the seed and the stream as stand-ins that record their arguments.
fake_tools() {
  local tree="${BATS_TEST_TMPDIR}/tree" tool
  rm -rf "$tree"
  mkdir -p "$tree/deploy/verify" "$tree/scripts/verify" "$tree/bin"
  cp deploy/verify/run.sh "$tree/deploy/verify/"
  cp scripts/verify/guard.sh "$tree/scripts/verify/"
  printf '#!/bin/sh\nexit 0\n' >"$tree/scripts/verify/seed.sh"
  for tool in k6 schemathesis; do
    # shellcheck disable=SC2016 # the stand-in expands its own arguments
    printf '#!/bin/sh\necho "%s $*" >>"%s/calls"\n[ "%s" != "%s" ]\n' "$tool" "$tree" "$tool" "$1" >"$tree/bin/$tool"
  done
  cat >"$tree/bin/curl" <<'EOF'
#!/bin/sh
while [ $# -gt 0 ]; do
  case "$1" in
    --dump-header) printf 'HTTP/1.1 200 OK\r\n' >"$2" ;;
    --output) printf 'data: one\n: heartbeat\n: heartbeat\n' >"$2" ;;
  esac
  shift
done
exit 28
EOF
  chmod +x "$tree/bin/"* "$tree/scripts/verify/seed.sh"
  target http://127.0.0.1:1
  export PATH="$tree/bin:$PATH" VERIFY_ADMIN_TOKEN_FILE="${BATS_TEST_TMPDIR}/token" VERIFY_TOKEN_FILE="${BATS_TEST_TMPDIR}/token" \
    VERIFY_STRANGER_TOKEN_FILE="${BATS_TEST_TMPDIR}/token"
  profile_script="$tree/deploy/verify/run.sh"
  calls="$tree/calls"
}

@test "each red tool makes the verify profile red on its own and the other lanes still run" {
  local tool
  fake_tools none
  run "$profile_script" verify
  assert_success
  for tool in k6 schemathesis; do
    fake_tools "$tool"
    run "$profile_script" verify
    assert_failure 1
    assert_equal "$(jq '.lanes | length' "${VERIFY_REPORT_DIR}/summary.json")" 6
    run jq -e --arg tool "$tool" '[.lanes[] | select(.status == "failed") | .lane]
      | . == (if $tool == "k6" then ["verify-smoke", "load-health"] else ["schemathesis"] end)' \
      "${VERIFY_REPORT_DIR}/summary.json"
    assert_success
  done
}

@test "a token file that cannot be read leaves its lanes out and the report is still written" {
  fake_tools none
  local file
  for file in "${BATS_TEST_TMPDIR}/absent" "$BATS_TEST_TMPDIR"; do
    rm -rf "$VERIFY_REPORT_DIR"
    VERIFY_STRANGER_TOKEN_FILE="$file" run "$profile_script" verify
    assert_failure 1
    assert_equal "$(jq -c '[.lanes[] | select(.status == "not_run") | .lane]' "${VERIFY_REPORT_DIR}/summary.json")" \
      '["verify-smoke","load-health"]'
  done
}

@test "Schemathesis runs the checks of CI on reads only and no tool gets a token as an argument" {
  fake_tools none
  run "$profile_script" nightly
  assert_success
  run cat "$calls"
  assert_output --partial '--include-method GET --checks all --phases=examples,coverage,fuzzing --max-examples 200'
  assert_output --partial 'run_average=true'
  refute_output --partial 'not-a-token'
}

@test "the nightly profile is red when an idle stream lost a heartbeat, and the verify profile does not wait for one" {
  fake_tools none
  sed -i '/--output/s/: heartbeat//' "${BATS_TEST_TMPDIR}/tree/bin/curl"
  run "$profile_script" verify
  assert_success
  run "$profile_script" nightly
  assert_failure 1
  assert_equal "$(jq -c '[.lanes[] | select(.status == "failed") | .lane]' "${VERIFY_REPORT_DIR}/summary.json")" \
    '["event-stream-heartbeat"]'
}

@test "the caller of the shared verification names suites that exist, also for prod, and is no workflow before it has a commit" {
  local caller=deploy/verify/deployed-verify.workflow.yml suite
  for suite in $(sed -n "s/^ *suites: '\(.*\)'$/\1/p" "$caller" | jq -r '.[] | ., . + "-prod-safe"'); do
    run make --dry-run "$suite" SITE_URL=https://api.vilnacrmtest.com/
    assert_success
    assert_output --partial 'VERIFY_BASE_URL="https://api.vilnacrmtest.com"'
    assert_output --partial 'deploy/verify/run.sh smoke'
  done
  assert_equal "$(grep -c '^    uses: .*@<COMMIT>$' "$caller")" 2
  run grep -rl 'uses: .*@<' .github/workflows
  assert_failure
}
