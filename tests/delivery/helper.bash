# Shared setup of the delivery script tests. The scripts talk to local stubs only (tests/delivery/stub.py). Run them with
# `make test-delivery-scripts`, which names the pinned Bats libraries in BATS_LIB_PATH.

delivery_setup() {
  bats_load_library bats-support
  bats_load_library bats-assert
  REPO_ROOT="$(cd "${BATS_TEST_DIRNAME}/../.." && pwd)"
  cd "$REPO_ROOT" || return 1
  printf 'not-a-token\n' >"${BATS_TEST_TMPDIR}/token"
  export VERIFY_REPORT_DIR="${BATS_TEST_TMPDIR}/reports"
}

# target <URL>: the gateway that the verify scripts call.
target() { export VERIFY_BASE_URL="$1"; }

# keep_until_teardown <pid>: stop_stub ends this process.
keep_until_teardown() { stub_pid="$1"; }

# start_stub <answers as JSON>: serves the answers on a free loopback port ($stub_url) and logs every request, one
# `<method> <path>` line each, to $stub_log.
start_stub() {
  stub_log="${BATS_TEST_TMPDIR}/requests"
  : >"$stub_log"
  printf '%s' "$1" >"${BATS_TEST_TMPDIR}/answers.json"
  python3 "${BATS_TEST_DIRNAME}/stub.py" "${BATS_TEST_TMPDIR}" 3>&- &
  stub_pid=$!
  local attempt
  for attempt in $(seq 1 100); do
    [ ! -s "${BATS_TEST_TMPDIR}/port" ] || break
    sleep 0.05
  done
  [ -s "${BATS_TEST_TMPDIR}/port" ] || { echo "the stub did not start after ${attempt} attempts"; return 1; }
  export stub_url
  stub_url="http://127.0.0.1:$(cat "${BATS_TEST_TMPDIR}/port")"
}

stop_stub() {
  [ -z "${stub_pid:-}" ] || kill "$stub_pid" 2>/dev/null || true
}
