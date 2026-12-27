#!/usr/bin/env bats
# scripts/verify/archive-find.sh (Story 16.15), against a small archive with the directories and the lines that the
# collector of the platform writes (docs/edge-and-logs.md of bootstrap-infrastructure).

bats_require_minimum_version 1.8.0
load helper

USER_ID=0198b2a0-0000-4000-8000-000000000001
TRACE=0190f2a87b3c4d4e8f101234567890ab

setup() {
  delivery_setup
  export ARCHIVE_SOURCE="${BATS_TEST_TMPDIR}/archive" TMPDIR="${BATS_TEST_TMPDIR}/tmp"
  mkdir "$TMPDIR"
  object 2026/12/31 a \
    "{\"kind\":\"gateway\",\"event\":\"audit.decision\",\"outcome\":\"deny\",\"user_id\":\"${USER_ID}\",\"trace_id\":\"${TRACE}\"}" \
    "{\"kind\":\"gateway\",\"event\":\"access.decision\",\"outcome\":\"allow\",\"user_id\":\"${USER_ID}\"}"
  object 2026/12/31 b '{"kind":"gateway","event":"access.aggregate","outcome":"deny"}'
  object 2027/01/01 a "{\"kind\":\"gateway\",\"event\":\"audit.decision\",\"outcome\":\"deny\",\"user_id\":\"${USER_ID}\",\"late\":true}"
}

# object <day directory> <name> <line>...
object() {
  mkdir -p "${ARCHIVE_SOURCE}/$1"
  printf '%s\n' "${@:3}" | gzip >"${ARCHIVE_SOURCE}/$1/$2.ndjson.gz"
}
find_in() { run --separate-stderr scripts/verify/archive-find.sh "$@"; }

@test "a decision is found by its request id, as the answer shows it" {
  find_in --day 2026-12-31 --trace-id 0190F2A8-7b3c-4d4e-8f10-1234567890ab
  assert_success
  assert_equal "$(jq -r '"\(.event) \(.trace_id)"' <<<"$output")" "audit.decision ${TRACE}"
}

@test "filters are joined, and the first hours after the day belong to it" {
  find_in --day 2026-12-31 --user-id "$USER_ID" --outcome deny
  assert_success
  assert_equal "$(jq --slurp --compact-output 'map(.late // false)' <<<"$output")" '[false,true]'
  find_in --day 2026-12-31 --user-id "$USER_ID" --lane access
  assert_equal "$(jq -r .event <<<"$output")" access.decision
}

@test "the count holds every line of the one day" {
  find_in --day 2026-12-31 --count
  assert_success
  assert_output 3
}

@test "no match differs from a day that is not there and from a damaged object" {
  find_in --day 2026-12-31 --decision-id "$USER_ID"
  assert_failure 1
  refute_output
  find_in --day 2026-12-30 --user-id "$USER_ID"
  assert_failure 2
  head -c 40 "${ARCHIVE_SOURCE}/2026/12/31/a.ndjson.gz" >"${ARCHIVE_SOURCE}/2027/01/01/b.ndjson.gz"
  find_in --day 2026-12-31 --user-id "$USER_ID"
  assert_failure 2
  refute_output
  find_in --day 2027-01-01 --count
  assert_failure 2
}

@test "a remote is read with rclone, and no copy stays behind" {
  mkdir "${BATS_TEST_TMPDIR}/bin"
  cat >"${BATS_TEST_TMPDIR}/bin/rclone" <<STUB
#!/bin/sh
echo "\$*" >>"${BATS_TEST_TMPDIR}/calls"
[ "\$1" = copy ] || exit 1
cp -R "${ARCHIVE_SOURCE}/\${2#archive:log-archive/logs/gateway/}/." "\$3"
STUB
  chmod +x "${BATS_TEST_TMPDIR}/bin/rclone"
  export PATH="${BATS_TEST_TMPDIR}/bin:$PATH"
  unset ARCHIVE_SOURCE
  find_in --day 2026-12-31 --trace-id "$TRACE"
  assert_success
  assert_equal "$(cut -d ' ' -f 1,2 "${BATS_TEST_TMPDIR}/calls")" \
    "$(printf 'copy archive:log-archive/logs/gateway/%s\n' 2026/12/31 2027/01/01)"
  assert_equal "$(ls "$TMPDIR")" ''
  printf '#!/bin/sh\nexit 1\n' >"${BATS_TEST_TMPDIR}/bin/rclone"
  find_in --day 2026-12-31 --trace-id "$TRACE"
  assert_failure 2
}

@test "a value that no line can hold is an error, and so are a missing filter and a wrong day" {
  local arguments
  for arguments in '' '--day 2026-12-31' '--day 2026-12-31 --trace-id 12' '--day 2026-12-31 --user-id me@example.com' \
    '--day 2026-12-31 --lane other' '--day 2026-12-31 --outcome denied' '--day 2026-02-30 --lane audit' '--day today --lane audit' \
    '--lane audit' '--day 2026-12-31 --count --lane audit' '--day 2026-12-31 --lane'; do
    # shellcheck disable=SC2086 # a list of arguments
    find_in $arguments
    assert_failure 2
  done
}
