#!/usr/bin/env bash
# Wait until every check of the exact content of a commit of `main` is green (Story 16.2): publish.yml signs nothing before that.
#
# Usage: scripts/ci/require-green-commit.sh <owner/repository> <commit>
# A push to `main` repeats no check, so the checks are those of the merged pull request. They count only when the commit
# has exactly the files (the same git tree) as the head of that pull request: then the tested content is the published
# one. A commit without a merged pull request, or one whose pull request was behind `main`, is refused.
# Read are the newest runs of the pull request for the workflows in REQUIRED_WORKFLOWS (file names below
# .github/workflows, separated by spaces; the default is every one that tests each pull request). A run that is missing,
# cancelled, skipped or red refuses the commit; a run that still works is waited for, GATE_TIMEOUT seconds at most
# (default 5400), with GATE_INTERVAL seconds (default 30) between two looks.
# An answer that cannot be read is asked for again, three looks in a row at most.
# Reads GH_TOKEN through `gh`; it needs `actions: read`, `contents: read` and `pull-requests: read`.
# Exit status: 0; 1 the content was not tested, or a run is missing, red or late; 2 usage or tool error.
set -euo pipefail

[ $# -eq 2 ] && [[ "$1" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ && "$2" =~ ^[0-9a-f]{40}$ ]] ||
  { echo "usage: scripts/ci/require-green-commit.sh <owner/repository> <commit>" >&2; exit 2; }
for tool in gh jq; do command -v "$tool" >/dev/null || { echo "require-green-commit.sh: $tool is required" >&2; exit 2; }; done
read -r -a required <<<"${REQUIRED_WORKFLOWS:-change-control.yml chart-testing.yml contracts.yml quality.yml repository.yml security.yml tests.yml}"
timeout="${GATE_TIMEOUT:-5400}" interval="${GATE_INTERVAL:-30}"
[[ "${#required[@]}" -gt 0 && "$timeout" =~ ^[0-9]+$ && "$interval" =~ ^[0-9]+$ ]] || { echo "require-green-commit.sh: a bad setting" >&2; exit 2; }

# state <workflow>: `success`, `missing`, `waiting` or the red conclusion of the newest run of the pull request. `gh api` picks
# the newest first; a re-run keeps its run and its place.
state() {
  gh api --method GET "repos/${repository}/actions/workflows/$1/runs" --raw-field head_sha="$head" --raw-field event=pull_request \
    --raw-field per_page=1 |
    jq -er '.workflow_runs[0] // {status: "missing"} | if .status == "completed" then .conclusion elif .status == "missing" then "missing" else "waiting" end'
}

# tree <commit>: the git tree of the commit.
tree() { gh api "repos/${repository}/git/commits/$1" | jq -er '.tree.sha'; }

repository="$1" commit="$2"
head="$(gh api "repos/${repository}/commits/${commit}/pulls" |
  jq -r --arg commit "$commit" '[.[] | select(.merged_at != null and .merge_commit_sha == $commit and .base.ref == "main") | .head.sha] | first // empty')" ||
  { echo "require-green-commit.sh: the pull request of ${commit} cannot be read" >&2; exit 1; }
[ -n "$head" ] || { echo "require-green-commit.sh: ${commit} is not the merge of a pull request, so nothing tested it" >&2; exit 1; }
if ! merged="$(tree "$commit")" || ! tested="$(tree "$head")"; then
  echo "require-green-commit.sh: the files of ${commit} cannot be compared" >&2
  exit 1
fi
[ "$merged" = "$tested" ] ||
  { echo "require-green-commit.sh: ${commit} differs from the tested head ${head}: the pull request was behind main" >&2; exit 1; }
deadline=$((SECONDS + timeout)) unread=0
while true; do
  # A green workflow is not asked again, so a long wait stays far below the request limit.
  open=() pending=() failed=no
  for workflow in "${required[@]}"; do
    result="$(state "$workflow")" || { result=unread failed=yes; }
    case "$result" in
      success) continue ;;
      # GitHub starts the runs of one event one after the other, so a missing run is waited for too.
      waiting | missing | unread) open+=("${workflow} (${result})") pending+=("$workflow") ;;
      *) echo "require-green-commit.sh: ${workflow} ended with '${result}' on ${commit}" >&2; exit 1 ;;
    esac
  done
  if [ "$failed" = yes ]; then unread=$((unread + 1)); else unread=0; fi
  [ "$unread" -lt 3 ] || { echo "require-green-commit.sh: the runs cannot be read: ${open[*]}" >&2; exit 1; }
  [ "${#open[@]}" -gt 0 ] || { echo "require-green-commit.sh: every check of ${commit} is green"; exit 0; }
  [ "$SECONDS" -lt "$deadline" ] || { echo "require-green-commit.sh: too late: ${open[*]}" >&2; exit 1; }
  required=("${pending[@]}")
  sleep "$interval"
done
