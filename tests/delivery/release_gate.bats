#!/usr/bin/env bats
# scripts/ci/require-green-commit.sh with a stand-in for `gh` (Story 16.2).

load helper

COMMIT=0123456789012345678901234567890123456789
HEAD=abcdefabcdefabcdefabcdefabcdefabcdefabcd

setup() {
  delivery_setup
  mkdir -p "$BATS_TEST_TMPDIR/bin" "$BATS_TEST_TMPDIR/runs"
  # Answers for the pull request and the two trees come from the files pulls, tree-<commit>. For a run it prints the
  # file of the workflow; the second look at a workflow finds `<file>.later` when there is one.
  cat >"$BATS_TEST_TMPDIR/bin/gh" <<EOF
#!/usr/bin/env bash
workflow="\$(sed -n 's#.*/workflows/\([a-z.-]*\)/runs.*#\1#p' <<<"\$*")"
echo "\$*" >>"$BATS_TEST_TMPDIR/calls"
case "\$*" in
  */pulls) exec cat "$BATS_TEST_TMPDIR/pulls" ;;
  */git/commits/*) exec cat "$BATS_TEST_TMPDIR/tree-\${2##*/}" ;;
esac
[ -e "$BATS_TEST_TMPDIR/runs/\$workflow" ] || exit 1
cat "$BATS_TEST_TMPDIR/runs/\$workflow"
[ ! -e "$BATS_TEST_TMPDIR/runs/\$workflow.later" ] || mv "$BATS_TEST_TMPDIR/runs/\$workflow.later" "$BATS_TEST_TMPDIR/runs/\$workflow"
EOF
  chmod +x "$BATS_TEST_TMPDIR/bin/gh"
  PATH="$BATS_TEST_TMPDIR/bin:$PATH"
  export REQUIRED_WORKFLOWS='tests.yml quality.yml' GATE_INTERVAL=0 GATE_TIMEOUT=0
  answer tests.yml completed success
  answer quality.yml completed success
  pull "$COMMIT" '"2026-12-26T00:00:00Z"' main
  files "$COMMIT" same
  files "$HEAD" same
}

# pull <merge commit> <merged_at> <base>: the answer for the pull requests of the commit.
pull() {
  printf '[{"merge_commit_sha":"%s","merged_at":%s,"base":{"ref":"%s"},"head":{"sha":"%s"}}]' "$1" "$2" "$3" "$HEAD" >"$BATS_TEST_TMPDIR/pulls"
}
files() { printf '{"tree":{"sha":"%s"}}' "$2" >"$BATS_TEST_TMPDIR/tree-$1"; }

answer() { printf '{"workflow_runs":[{"status":"%s","conclusion":"%s"}]}' "$2" "$3" >"$BATS_TEST_TMPDIR/runs/$1"; }
gate() { run scripts/ci/require-green-commit.sh acme/gateway "${1:-$COMMIT}"; }

@test "a commit passes when its pull request tested the same files and is green" {
  gate
  assert_success
  run cat "$BATS_TEST_TMPDIR/calls"
  assert_line --partial "head_sha=${HEAD}"
  assert_line --partial 'event=pull_request'
  refute_line --partial "head_sha=${COMMIT}"
}

@test "a commit with other files than the tested head is refused" {
  files "$COMMIT" other
  gate
  assert_failure 1
  assert_output --partial 'the pull request was behind main'
}

@test "a direct push, an open pull request, another merge commit and another base are refused" {
  printf '[]' >"$BATS_TEST_TMPDIR/pulls"
  gate
  assert_failure 1
  assert_output --partial 'is not the merge of a pull request'
  pull "$COMMIT" null main
  gate
  assert_failure 1
  pull "$HEAD" '"2026-12-26T00:00:00Z"' main
  gate
  assert_failure 1
  pull "$COMMIT" '"2026-12-26T00:00:00Z"' other
  gate
  assert_failure 1
}

@test "an unreadable pull request or tree refuses the commit" {
  rm "$BATS_TEST_TMPDIR/tree-$HEAD"
  gate
  assert_failure 1
  assert_output --partial 'cannot be compared'
  rm "$BATS_TEST_TMPDIR/pulls"
  gate
  assert_failure 1
  assert_output --partial 'cannot be read'
}

@test "a red, a cancelled and a skipped run each refuse the commit" {
  local conclusion
  for conclusion in failure cancelled skipped timed_out; do
    answer quality.yml completed "$conclusion"
    gate
    assert_failure 1
    assert_output --partial "quality.yml ended with '${conclusion}'"
  done
}

@test "a missing run and an endless run are too late, not a pass" {
  printf '{"workflow_runs":[]}' >"$BATS_TEST_TMPDIR/runs/tests.yml"
  answer quality.yml in_progress null
  gate
  assert_failure 1
  assert_output --partial 'too late: tests.yml (missing) quality.yml (waiting)'
}

@test "a run that still works is waited for" {
  answer tests.yml completed success
  mv "$BATS_TEST_TMPDIR/runs/tests.yml" "$BATS_TEST_TMPDIR/runs/tests.yml.later"
  answer tests.yml queued null
  GATE_TIMEOUT=20 gate
  assert_success
}

@test "an unreadable answer and a short commit are errors" {
  rm "$BATS_TEST_TMPDIR/runs/tests.yml"
  GATE_TIMEOUT=20 gate
  assert_failure 1
  assert_output --partial 'the runs cannot be read: tests.yml (unread)'
  # Three looks at the workflow that cannot be read, one at the green one.
  assert_equal "$(grep -c 'tests.yml' "$BATS_TEST_TMPDIR/calls")" 3
  assert_equal "$(grep -c 'quality.yml' "$BATS_TEST_TMPDIR/calls")" 1
  gate 0123abc
  assert_failure 2
}

@test "the default list names every workflow that tests each pull request" {
  local expected
  expected="$(python3 - <<'PY'
import pathlib
import yaml
for path in sorted(pathlib.Path(".github/workflows").glob("*.yml")):
    triggers = yaml.safe_load(path.read_text(encoding="utf-8"))[True]
    # A paths filter leaves some pull requests without a run.
    if "pull_request" in triggers and "paths" not in triggers["pull_request"]:
        print(path.name, end=" ")
PY
)"
  run sed -n 's/.*REQUIRED_WORKFLOWS:-\([^}]*\)}.*/\1/p' scripts/ci/require-green-commit.sh
  assert_output "${expected% }"
}

@test "nothing is published before the gate, and the called workflow gets exactly the two named secrets" {
  run python3 - .github/workflows/publish.yml <<'PY'
import sys
import yaml
with open(sys.argv[1], encoding="utf-8") as workflow:
    jobs = yaml.safe_load(workflow)["jobs"]
assert any("require-green-commit.sh" in step.get("run", "") for step in jobs["checks"]["steps"])
callers = {name: job for name, job in jobs.items() if "service-publish.yml@" in job.get("uses", "")}
assert list(callers) == ["release"]
assert callers["release"]["needs"] == "checks"
assert callers["release"]["if"] == "${{ vars.API_GATEWAY_PUBLISH_ENABLED == 'true' }}"
assert [name for name, job in jobs.items() if job.get("permissions", {}).get("packages") == "write"] == ["release"]
assert set(callers["release"]["secrets"]) == {"COSIGN_PRIVATE_KEY", "COSIGN_PASSWORD"}
PY
  assert_success
}
