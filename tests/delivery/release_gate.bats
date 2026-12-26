#!/usr/bin/env bats
# scripts/ci/require-green-commit.sh with a stand-in for `gh` (Story 16.2).

load helper

COMMIT=0123456789012345678901234567890123456789

setup() {
  delivery_setup
  mkdir -p "$BATS_TEST_TMPDIR/bin" "$BATS_TEST_TMPDIR/runs"
  # Prints the file of the workflow; the second look at a workflow finds `<file>.later` when there is one.
  cat >"$BATS_TEST_TMPDIR/bin/gh" <<EOF
#!/usr/bin/env bash
workflow="\$(sed -n 's#.*/workflows/\([a-z.-]*\)/runs.*#\1#p' <<<"\$*")"
echo "\$*" >>"$BATS_TEST_TMPDIR/calls"
[ -e "$BATS_TEST_TMPDIR/runs/\$workflow" ] || exit 1
cat "$BATS_TEST_TMPDIR/runs/\$workflow"
[ ! -e "$BATS_TEST_TMPDIR/runs/\$workflow.later" ] || mv "$BATS_TEST_TMPDIR/runs/\$workflow.later" "$BATS_TEST_TMPDIR/runs/\$workflow"
EOF
  chmod +x "$BATS_TEST_TMPDIR/bin/gh"
  PATH="$BATS_TEST_TMPDIR/bin:$PATH"
  export REQUIRED_WORKFLOWS='tests.yml quality.yml' GATE_INTERVAL=0 GATE_TIMEOUT=0
  answer tests.yml completed success
  answer quality.yml completed success
}

answer() { printf '{"workflow_runs":[{"status":"%s","conclusion":"%s"}]}' "$2" "$3" >"$BATS_TEST_TMPDIR/runs/$1"; }
gate() { run scripts/ci/require-green-commit.sh acme/gateway "${1:-$COMMIT}"; }

@test "a commit whose checks are all green passes, and only the push of that commit to main counts" {
  gate
  assert_success
  run cat "$BATS_TEST_TMPDIR/calls"
  assert_line --partial "head_sha=${COMMIT}"
  assert_line --partial 'event=push'
  assert_line --partial 'branch=main'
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

@test "the default list names every workflow that tests a push to main" {
  local expected
  expected="$(python3 - <<'PY'
import pathlib
import yaml
for path in sorted(pathlib.Path(".github/workflows").glob("*.yml")):
    triggers = yaml.safe_load(path.read_text(encoding="utf-8"))[True]
    if "pull_request" in triggers and "main" in ((triggers.get("push") or {}).get("branches") or []):
        print(path.name, end=" ")
PY
)"
  run sed -n 's/.*REQUIRED_WORKFLOWS:-\([^}]*\)}.*/\1/p' scripts/ci/require-green-commit.sh
  assert_output "${expected% }"
}

@test "a push tests main only while publishing is switched on, and then every root job runs" {
  run python3 - scripts/ci/require-green-commit.sh <<'PY'
import pathlib
import re
import sys
import yaml
listed = re.search(r"REQUIRED_WORKFLOWS:-([^}]*)}", pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")).group(1).split()
assert listed
for name in listed:
    jobs = yaml.safe_load((pathlib.Path(".github/workflows") / name).read_text(encoding="utf-8"))["jobs"]
    roots = {job: body.get("if") for job, body in jobs.items() if "needs" not in body}
    assert roots
    assert set(roots.values()) == {"${{ github.event_name != 'push' || vars.API_GATEWAY_PUBLISH_ENABLED == 'true' }}"}, (name, roots)
PY
  assert_success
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
