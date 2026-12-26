#!/usr/bin/env bash
# Run the lanes of one profile against a deployed gateway (Story 16.14, ADR 0039).
#
# Usage: deploy/verify/run.sh <verify|smoke|nightly>
#   verify   the test environment: guard, seed, functional smoke, event stream, Schemathesis against iam-control, and
#            the smoke profile of the k6 scenario health with the budgets of the repository. The scenario
#            iam-management stays out: it creates roles and never deletes them
#   nightly  the lanes of verify with more Schemathesis examples, then the average profile of health, and an event stream
#            that must stay open over two heartbeats of the upstream (100 seconds, VERIFY_HEARTBEAT_WINDOW)
#   smoke    production too: read-only requests (scripts/verify/readonly.sh), no credential, no write
# A lane that lacks a setting or a tool is `not_run`, and that is red like a failure: a run without data never passes.
# In verify and nightly nothing else starts when the guard or the seed is red. Otherwise every lane runs, even after
# a red one. The report is VERIFY_REPORT_DIR/summary.json (default reports), with the output of each lane beside it.
#
# Reads the variables of guard.sh and seed.sh, and
#   verify, nightly: VERIFY_BASE_URL, VERIFY_TOKEN_FILE and VERIFY_STRANGER_TOKEN_FILE (tokens of the principals
#     verify-reader and verify-stranger), VERIFY_ADMIN_TOKEN_FILE; optional VERIFY_DECISION_URL
#   smoke: VERIFY_BASE_URL, VERIFY_PROBES_FILE; optional VERIFY_TLS_ADDRESS, VERIFY_TLS_NAME and VERIFY_TLS_CERT_FILE
#     (together: the certificate check of the origin listener)
# Exit status: 0 every lane passed; 1 a lane is red; 2 usage error, or the guard refused.
set -euo pipefail

profile="${1:-}"
case "$#:$profile" in
  1:verify | 1:smoke | 1:nightly) ;;
  *) echo "usage: deploy/verify/run.sh <verify|smoke|nightly>" >&2; exit 2 ;;
esac
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
command -v jq >/dev/null || { echo "run.sh: jq is required" >&2; exit 2; }
reports="${VERIFY_REPORT_DIR:-reports}"
mkdir -p "$reports"
reports="$(cd "$reports" && pwd)"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
: >"$workdir/lanes"
red=0

record() {
  jq -nc --arg lane "$1" --arg status "$2" --arg detail "$3" '{lane: $lane, status: $status, detail: $detail}' >>"$workdir/lanes"
  echo "run.sh: $1: $2${3:+ ($3)}"
  [ "$2" = passed ] || red=1
}

report() {
  jq -s --arg profile "$profile" --arg finishedAt "$(date -u +%Y-%m-%dT%H:%M:%SZ)" '{profile: $profile,
    finishedAt: $finishedAt, status: (if length > 0 and all(.[]; .status == "passed") then "passed" else "failed" end),
    lanes: .}' "$workdir/lanes" >"$reports/summary.json"
}

# lane <name> <required variables and commands, separated by spaces>: runs `execute <name>`. The output goes to a file,
# because a tool may print a header that it sent; credentials in it are blanked.
lane() {
  local name="$1" need status=0
  for need in $2; do
    if [[ "$need" == *[A-Z]* ]]; then
      [ -n "${!need:-}" ] || { record "$name" not_run "${need} is not set"; return 0; }
      [[ "$need" != *_FILE || ( -f "${!need}" && -r "${!need}" ) ]] || { record "$name" not_run "${need} names no readable file"; return 0; }
    else
      command -v "$need" >/dev/null || { record "$name" not_run "${need} is not installed"; return 0; }
    fi
  done
  { execute "$name" 2>&1 | sed -E 's/(Bearer|Basic) +[A-Za-z0-9._~+\/=-]+/\1 [redacted]/gI; s/eyJ[A-Za-z0-9._-]+/[redacted]/g' >"$reports/${name}.log"; } || status=$?
  if [ "$status" -eq 0 ]; then record "$name" passed ""; else record "$name" failed "exit status ${status}, see ${name}.log"; fi
}

# The event stream of the stub sends one event and stays open, so curl ends it after a few seconds (its status 28); a
# gateway that ends an idle stream first gives 0. Either way the head and the event must have arrived.
stream() {
  local path="$1" window="$2" heartbeats="$3" status=0
  (umask 077; printf 'Authorization: Bearer %s\n' "$VERIFY_TOKEN" >"$workdir/authorization")
  curl --silent --show-error --no-buffer --max-time "$window" --header "@${workdir}/authorization" --header "Host: ${VERIFY_HOST}" \
    --header 'Accept: text/event-stream' --dump-header "$workdir/stream-head" --output "$workdir/stream" \
    "${VERIFY_BASE_URL}${path}" || status=$?
  [ "$status" -eq 0 ] || [ "$status" -eq 28 ] || return 1
  grep -Eq '^HTTP/[0-9.]+ 200' "$workdir/stream-head" || { echo "the stream did not open"; return 1; }
  grep -q '^data:' "$workdir/stream" || { echo "the stream sent no event"; return 1; }
  [ "$(grep -c '^: heartbeat' "$workdir/stream")" -ge "$heartbeats" ] ||
    { echo "fewer than ${heartbeats} heartbeats arrived in ${window} seconds"; return 1; }
}

# The checks and phases of the contract gate in CI, for the read operations only. The generated writes of an
# administrator are real: one of them is a global token cutoff, which would end every session of the shared test
# environment (and answer 401 to the rest of the run). `make ci` runs them against its own disposable stack.
schemathesis_lane() {
  local examples="$1" phases=examples,coverage
  [ -z "$examples" ] || phases="${phases},fuzzing" # only this phase counts the examples
  # 422 is the documented answer to a value that the schema cannot exclude (a cursor of another list, a version that is
  # not published yet), so it is no rejected valid request. Its body is still checked against the document.
  (umask 077; jq -nr --rawfile token "$VERIFY_ADMIN_TOKEN_FILE" '"[warnings]\nfail-on = [\"missing_auth\"]\n
[checks]\npositive_data_acceptance.expected-statuses = [\"2xx\", \"3xx\", 401, 403, 404, 409, 422, 429, \"5xx\"]\n\n[headers]\nAuthorization = "
    + ("Bearer " + ($token | rtrimstr("\n")) | tojson)' >"$workdir/schemathesis.toml")
  # It leaves a cache and a report in the directory it runs in.
  (cd "$workdir" && schemathesis --config-file "$workdir/schemathesis.toml" run "$root/.github/openapi-spec/spec.yaml" \
    --url "$VERIFY_IAM_URL" --include-method GET --checks all --phases="$phases" ${examples:+--max-examples "$examples"})
}

# load <scenario> <profile>: the scenario with the arguments of tests/Load/execute-load-test.sh, which starts a
# container of its own and can therefore not run inside one.
load() {
  local scenario="$1" only="$2" flags=() candidate address
  for candidate in smoke average stress spike; do
    if [ "$candidate" = "$only" ]; then flags+=(-e "run_${candidate}=true"); else flags+=(-e "run_${candidate}=false"); fi
  done
  address="${VERIFY_IAM_URL#http://}"
  [ "$address" != "$VERIFY_IAM_URL" ] || { echo "the scenarios speak plain HTTP to iam-control"; return 2; }
  [[ "$address" == *:* ]] || address="${address}:80"
  API_HOST="${address%%:*}" API_PORT="${address##*:}" GATEWAY_URL="$VERIFY_BASE_URL" GATEWAY_ACCESS_TOKEN="$VERIFY_TOKEN" \
    IAM_ADMIN_TOKEN="$VERIFY_DECISION_TOKEN" IAM_NO_RIGHTS_TOKEN="$VERIFY_STRANGER_TOKEN" \
    k6 run --no-usage-report --quiet --summary-trend-stats='avg,min,med,max,p(95),p(99)' \
    --summary-export="${reports}/${scenario}-${only}.json" "${flags[@]}" "$root/tests/Load/scripts/${scenario}.js"
}

# execute <lane>: the command of a lane.
execute() {
  local examples=""
  [ "$profile" != nightly ] || examples=200
  case "$1" in
    probes) "$root/scripts/verify/readonly.sh" probes "$VERIFY_PROBES_FILE" ;;
    certificate) "$root/scripts/verify/readonly.sh" chain "$VERIFY_TLS_ADDRESS" "$VERIFY_TLS_NAME" "$VERIFY_TLS_CERT_FILE" ;;
    guard) "$root/scripts/verify/guard.sh" ;;
    seed) "$root/scripts/verify/seed.sh" ;;
    verify-smoke) k6 run --no-usage-report --quiet "$root/tests/Load/verify/smoke.js" ;;
    event-stream) stream /stream/sse 5 0 ;;
    event-stream-heartbeat) stream /stream/heartbeat "${VERIFY_HEARTBEAT_WINDOW:-100}" 2 ;;
    schemathesis) schemathesis_lane "$examples" ;;
    load-health) load health smoke ;;
    load-health-average) load health average ;;
    *) echo "no lane $1"; return 2 ;;
  esac
}

if [ "$profile" = smoke ]; then
  lane probes "curl VERIFY_BASE_URL VERIFY_PROBES_FILE"
  if [ -n "${VERIFY_TLS_ADDRESS:-}${VERIFY_TLS_NAME:-}${VERIFY_TLS_CERT_FILE:-}" ]; then
    lane certificate "openssl VERIFY_TLS_ADDRESS VERIFY_TLS_NAME VERIFY_TLS_CERT_FILE"
  fi
  report
  exit "$red"
fi

lane guard "VERIFY_HOST VERIFY_BASE_URL"
if [ "$red" -ne 0 ]; then report; exit 2; fi
lane seed "curl VERIFY_ADMIN_TOKEN_FILE"
if [ "$red" -ne 0 ]; then report; exit 1; fi

# The tools read the tokens from the environment or a configuration file, never from an argument that `ps` shows.
# A file that is missing leaves the variable empty: the lanes that need it are then not run, and the report says so.
token() { [[ ! -f "$1" || ! -r "$1" ]] || cat "$1"; }
VERIFY_TOKEN="$(token "${VERIFY_TOKEN_FILE:-}")"
VERIFY_STRANGER_TOKEN="$(token "${VERIFY_STRANGER_TOKEN_FILE:-}")"
VERIFY_DECISION_TOKEN="$(token "$VERIFY_ADMIN_TOKEN_FILE")"
export VERIFY_TOKEN VERIFY_STRANGER_TOKEN VERIFY_DECISION_TOKEN

tokens="k6 VERIFY_TOKEN_FILE VERIFY_STRANGER_TOKEN_FILE"
lane verify-smoke "$tokens"
lane event-stream "curl VERIFY_TOKEN_FILE"
lane schemathesis "schemathesis"
lane load-health "$tokens"
if [ "$profile" = nightly ]; then
  lane load-health-average "$tokens"
  lane event-stream-heartbeat "curl VERIFY_TOKEN_FILE"
fi
report
exit "$red"
