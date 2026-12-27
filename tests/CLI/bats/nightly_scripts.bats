#!/usr/bin/env bats
# Tests of the two scripts of the nightly run: nightly-plan.sh (which suites run and from which commit the mutation run
# judges the code) and nightly-alert.sh (one open issue for each failing scheduled run). A stand-in for gh answers
# from files and records its calls; nothing reads the network.

bats_require_minimum_version 1.8.0
load test_helper

# bats file_tags=repository

setup() {
  _common_setup
  require_command jq
  bin="${BATS_TEST_TMPDIR}/bin"
  calls="${BATS_TEST_TMPDIR}/calls"
  answers="${BATS_TEST_TMPDIR}/answers"
  repo="${BATS_TEST_TMPDIR}/repo"
  mkdir -p "${bin}" "${answers}"
  : >"${calls}"
  # The answers are the files runs, jobs-<run id> and issues; without the file the call fails.
  cat >"${bin}/gh" <<'EOF'
#!/usr/bin/env bash
all="$*"
printf '%s\n' "${all}" >>"${CALLS}"
case "${all}" in
  *'/jobs?'*) id=${all##*/runs/}; answer="${ANSWERS}/jobs-${id%%/*}" ;;
  *'/runs?'*) answer="${ANSWERS}/runs" ;;
  'issue list'*) answer="${ANSWERS}/issues" ;;
  *) exit 0 ;;
esac
[ -f "${answer}" ] || exit 1
# The filter of the script runs for real.
while [ "$1" != --jq ]; do shift; done
jq -r "$2" "${answer}"
EOF
  chmod +x "${bin}/gh"
  export CALLS="${calls}" ANSWERS="${answers}" PATH="${bin}:${PATH}" GITHUB_REPOSITORY=o/r
  export RUN_NAME='Nightly verification' RUN_CONCLUSION=failure RUN_URL=https://example.org/run/1
}

teardown() {
  restore_planted
}

# A repository with five commits: old, start, the commit that adds nightly-plan.sh, and two later ones.
make_repo() {
  git init -q -b main "${repo}"
  git -C "${repo}" config user.name t
  git -C "${repo}" config user.email t@example.org
  git -C "${repo}" config commit.gpgsign false
  git -C "${repo}" commit -q --allow-empty -m old
  old=$(git -C "${repo}" rev-parse HEAD)
  git -C "${repo}" commit -q --allow-empty -m start
  start=$(git -C "${repo}" rev-parse HEAD)
  mkdir -p "${repo}/scripts/ci"
  cp "${REPO_ROOT}/scripts/ci/nightly-plan.sh" "${repo}/scripts/ci/"
  git -C "${repo}" add scripts
  git -C "${repo}" commit -q -m add
  git -C "${repo}" commit -q --allow-empty -m middle
  middle=$(git -C "${repo}" rev-parse HEAD)
  git -C "${repo}" commit -q --allow-empty -m head
  head=$(git -C "${repo}" rev-parse HEAD)
}

# Records the earlier runs, newest first, as <id>:<sha>.
runs() {
  require_command jq
  printf '%s\n' "$@" | jq -Rn '{workflow_runs: [inputs | split(":") | {id: (.[0] | tonumber), head_sha: .[1]}]}' >"${answers}/runs"
}

# Records the jobs of a run: the conclusions of the mutation and the Bats job, under the names of scheduled.yml.
run_jobs() {
  require_command jq
  sed -nE '/^  (mutation-tests|bats):$/,/^    name: /s/^    name: (.*)$/\1/p' "${REPO_ROOT}/.github/workflows/scheduled.yml" |
    jq -Rn --arg mutation "$2" --arg bats "$3" '[inputs] | {jobs: [{name: .[0], conclusion: $mutation}, {name: .[1], conclusion: $bats}]}' >"${answers}/jobs-$1"
}

plan() {
  run --separate-stderr env -C "${repo}" GITHUB_SHA="${head}" "$@" scripts/ci/nightly-plan.sh
}

# Expects the three lines of the plan.
assert_plan() {
  assert_success
  assert_output "mutation=$1"$'\n'"base=$2"$'\n'"bats=$3"
}

alert() {
  run env "$@" "${REPO_ROOT}/scripts/ci/nightly-alert.sh"
}

@test "nightly-plan: a commit whose suites passed is not tested again" {
  make_repo
  runs "7:${head}"
  run_jobs 7 success success
  plan RUN_KIND=nightly
  assert_plan none '' false
}

@test "nightly-plan: the base is the last green mutation run, whatever failed or was skipped since" {
  make_repo
  runs "9:${head}" "8:${head}" "7:${middle}"
  run_jobs 9 failure success
  run_jobs 8 skipped skipped
  run_jobs 7 success failure
  plan RUN_KIND=nightly
  assert_plan changed "${middle}" false
}

@test "nightly-plan: without a green run on this branch the base is the commit before the script was added" {
  make_repo
  plan RUN_KIND=nightly
  assert_plan changed "${start}" true
  runs "7:$(printf '0%.0s' {1..40})"
  run_jobs 7 success success
  plan RUN_KIND=nightly
  assert_plan changed "${start}" true
}

@test "nightly-plan: a green run from before the script was added is no base" {
  make_repo
  runs "7:${old}"
  run_jobs 7 success success
  plan RUN_KIND=nightly
  assert_plan changed "${start}" true
}

@test "nightly-plan: the two suites may pass in different runs of one commit" {
  make_repo
  runs "9:${head}" "8:${head}" "7:${middle}"
  run_jobs 9 success skipped
  run_jobs 8 failure success
  run_jobs 7 success success
  plan RUN_KIND=nightly
  assert_plan none '' false
}

@test "nightly-plan: a manual run repeats the suites, over the whole workspace on request" {
  make_repo
  runs "8:${head}" "7:${middle}"
  run_jobs 8 failure success
  run_jobs 7 success success
  plan RUN_KIND=manual FULL_MUTATION=false
  assert_plan changed "${middle}" true
  plan RUN_KIND=manual FULL_MUTATION=true
  assert_plan all '' true
}

@test "nightly-plan: the weekly run mutates the whole workspace and an unknown kind fails" {
  make_repo
  plan RUN_KIND=weekly
  assert_plan all '' false
  plan RUN_KIND=hourly
  assert_failure 2
}

@test "mutation-plan: BASE_SHA sizes the matrix from the code changed since that commit" {
  mkdir -p "${repo}/scripts/ci"
  cp "${REPO_ROOT}/scripts/ci/mutation-plan.sh" "${repo}/scripts/ci/"
  printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$*" >>"%s"\necho 16\n' "${calls}" >"${repo}/scripts/mutation-diff.sh"
  chmod +x "${repo}/scripts/mutation-diff.sh"
  run env EVENT_NAME=schedule BASE_SHA=abc "${repo}/scripts/ci/mutation-plan.sh"
  assert_success
  assert_output 'count=16
shards=[{"index":1,"shard":"0/2"},{"index":2,"shard":"1/2"}]'
  run cat "${calls}"
  assert_output 'abc --list -- cargo mutants --workspace'
}

@test "mutation-plan: more mutants than one night can judge print a warning, 1800 do not" {
  mkdir -p "${repo}/scripts/ci"
  cp "${REPO_ROOT}/scripts/ci/mutation-plan.sh" "${repo}/scripts/ci/"
  for count in 1800 1801; do
    printf '#!/usr/bin/env bash\necho %s\n' "${count}" >"${repo}/scripts/mutation-diff.sh"
    chmod +x "${repo}/scripts/mutation-diff.sh"
    run --separate-stderr env EVENT_NAME=schedule BASE_SHA=abc "${repo}/scripts/ci/mutation-plan.sh"
    assert_success
    assert_line "count=${count}"
    if [ "${count}" -gt 1800 ]; then
      [[ "${stderr}" == *'::warning::1801 mutants'* ]]
    else
      [ -z "${stderr}" ]
    fi
  done
}

@test "nightly-alert: a failure opens an issue, and the next one comments on it" {
  echo '[]' >"${answers}/issues"
  alert
  assert_success
  run cat "${calls}"
  assert_output --partial 'issue create --title Scheduled run failed: Nightly verification'
  : >"${calls}"
  echo '[{"number":3,"title":"Scheduled run failed: Weekly verification"},{"number":12,"title":"Scheduled run failed: Nightly verification"}]' >"${answers}/issues"
  alert RUN_CONCLUSION=cancelled
  assert_success
  run cat "${calls}"
  assert_output --partial 'issue comment 12 --body The run ended as cancelled'
  refute_output --partial 'issue create'
}

@test "nightly-alert: a success closes the open issue and does nothing without one" {
  echo '[{"number":12,"title":"Scheduled run failed: Nightly verification"}]' >"${answers}/issues"
  alert RUN_CONCLUSION=success
  assert_success
  run cat "${calls}"
  assert_output --partial 'issue close 12'
  : >"${calls}"
  echo '[]' >"${answers}/issues"
  alert RUN_CONCLUSION=success
  assert_success
  run cat "${calls}"
  refute_output --regexp 'issue (create|close|comment)'
}

@test "nightly-alert: a missing variable or an unreadable issue list fails" {
  alert -u RUN_NAME
  assert_failure
  alert
  assert_failure
}
