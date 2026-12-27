#!/usr/bin/env bash
# Raise an issue when the scheduled state drill did not pass for too long, or never ran (Story 16.18).
#
# Usage: scripts/ci/check-drill-age.sh <days>
# Reads the newest successful run of kafka-state-drill.yml on `main`, a run by hand included. Before the first one the
# age counts from the day on which the workflow came to GitHub. Above <days> it opens the issue "Kafka state drill:
# overdue", or comments on the open one. Only issues that github-actions opened count.
# Reads GH_TOKEN through `gh` and GITHUB_REPOSITORY; needs the rights `actions: read` and `issues: write`.
# Exit status: 0 the drill is recent enough; 1 it is overdue, or GitHub refused a call; 2 usage error.
set -euo pipefail

[ $# -eq 1 ] && [[ "$1" =~ ^[1-9][0-9]{0,3}$ && "${GITHUB_REPOSITORY:-}" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] ||
  { sed -n '4p' "$0" | sed 's/^# //' >&2; exit 2; }
limit="$1" title='Kafka state drill: overdue' issues="repos/${GITHUB_REPOSITORY}/issues"
workflow="repos/${GITHUB_REPOSITORY}/actions/workflows/kafka-state-drill.yml"

last="$(gh api --method GET "${workflow}/runs" --raw-field branch=main --raw-field status=success --raw-field per_page=1 |
  jq -r '.workflow_runs[0].created_at // empty')"
text="The last passed state drill was on ${last%%T*}"
if [ -z "$last" ]; then
  last="$(gh api --method GET "$workflow" | jq -r '.created_at // empty')"
  text="The state drill never passed. Its workflow is here since ${last%%T*}"
fi
[[ "$last" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T ]] || { echo 'check-drill-age.sh: GitHub named no date' >&2; exit 1; }
age=$((($(date -u +%s) - $(date -u -d "$last" +%s)) / 86400))
echo "check-drill-age.sh: ${text} (${age} days ago, limit ${limit})"
[ "$age" -gt "$limit" ] || exit 0

text="${text}, ${age} days ago; the limit is ${limit}. Look whether the schedule of kafka-state-drill.yml is off, and start it by hand: docs/operations.md, \"The state drill\"."
number="$(gh api --method GET "$issues" --raw-field creator='github-actions[bot]' --raw-field state=open --raw-field per_page=100 |
  jq -r --arg title "$title" '[.[] | select(.title == $title and (has("pull_request") | not)) | .number] | min // empty')"
if [ -n "$number" ]; then
  gh api --method POST "${issues}/${number}/comments" --raw-field body="$text" --silent
else
  gh api --method POST "$issues" --raw-field title="$title" --raw-field body="$text" --silent
fi
exit 1
