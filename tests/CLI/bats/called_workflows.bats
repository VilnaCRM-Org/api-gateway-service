#!/usr/bin/env bats
# The one exception of `make validate-invariants` to rule (a), timeout-minutes: a job that calls a listed workflow of
# bootstrap-infrastructure at a full commit SHA. Every other job is still refused. The script is called directly, because Make reports every failed recipe with status 2.

bats_require_minimum_version 1.8.0
load test_helper

# bats file_tags=repository

org='VilnaCRM-Org/bootstrap-infrastructure/.github/workflows'
sha='39155cc08fe2907624a978597ceff3ed65ebf4a8'

setup() {
  _common_setup
  tree="${BATS_TEST_TMPDIR}/tree"
  mkdir -p "${tree}/.github/workflows"
}

# Writes a workflow with one job: <uses> and further lines of the job.
caller() {
  local uses=$1
  shift
  {
    printf '%s\n' 'name: caller' 'on:' '  push:' '    branches: [main]' 'permissions: { }' 'concurrency:' '  group: caller' \
      'jobs:' '  release:' "    if: github.ref == 'refs/heads/main'"
    [ -z "${uses}" ] || printf '    uses: %s\n' "${uses}"
    printf '%s\n' "$@"
  } > "${tree}/.github/workflows/caller.yml"
}

invariants() {
  run "${REPO_ROOT}/scripts/check-invariants.sh" --root "${tree}"
}

timeout_refused() {
  invariants
  [ "${status}" -eq 1 ]
  [[ "${output}" == *'job release has no timeout-minutes'* ]]
}

@test "called workflows: the listed, pinned call needs no timeout" {
  caller "${org}/service-publish.yml@${sha}"
  invariants
  [[ "${output}" != *'timeout-minutes'* ]]
  [[ "${output}" != *'steps or runs-on'* ]]
}

@test "called workflows: service-ci.yml needs no timeout" {
  caller "${org}/service-ci.yml@${sha}"
  invariants
  [[ "${output}" != *'timeout-minutes'* ]]
}

@test "called workflows: a workflow of another repository is refused" {
  for other in "someone/bootstrap-infrastructure" "VilnaCRM-Org/website" "VilnaCRM-Org/bootstrap-infrastructure-fork"; do
    caller "${other}/.github/workflows/service-publish.yml@${sha}"
    timeout_refused
  done
}

@test "called workflows: a workflow that is not on the list is refused" {
  for file in promote.yml my-service-publish.yml service-publish.yaml sub/service-publish.yml; do
    caller "${org}/${file}@${sha}"
    timeout_refused
  done
}

@test "called workflows: a workflow of this repository is refused" {
  caller './.github/workflows/service-publish.yml'
  timeout_refused
}

@test "called workflows: a branch, a tag and a short SHA are refused" {
  for ref in main v0.53.0 "${sha:0:12}" "${sha}0" "${sha^^}"; do
    caller "${org}/service-publish.yml@${ref}"
    timeout_refused
  done
  caller "${org}/service-publish.yml"
  timeout_refused
}

@test "called workflows: a job with steps is refused" {
  caller "${org}/service-publish.yml@${sha}" '    steps:' '      - run: echo more'
  invariants
  [ "${status}" -eq 1 ]
  [[ "${output}" == *'job release calls a workflow and has steps or runs-on'* ]]
  caller '' '    runs-on: ubuntu-24.04' '    steps:' "      - uses: ${org}/service-publish.yml@${sha}"
  timeout_refused
}

@test "called workflows: a second uses: line is refused, whatever holds it" {
  local listed="${org}/service-publish.yml@${sha}" other="someone/other/.github/workflows/x.yml@${sha}"
  caller "${other}" '    with: {' "    uses: ${listed}" '    }'
  timeout_refused
  caller "${other}" '    name: "x' "    uses: ${listed}\""
  timeout_refused
  caller "${other}" "    uses: ${listed}"
  timeout_refused
  caller "${listed}" "    uses: ${other}"
  timeout_refused
  caller "${listed}" "    \"uses\": ${other}"
  timeout_refused
}
