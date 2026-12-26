#!/usr/bin/env bash
# Record the result of the scheduled state drill in GitHub issues (Story 16.18).
#
# Usage: scripts/ci/report-drill.sh <drill.json, or a missing file> <URL of the run> <result of the drill job>
# Every run adds a comment to the one open issue "Kafka state drill: record", which it opens when there is none. A drill
# that did not pass, or whose job failed after the report (a revoked token that came back), opens the issue "Nightly failed: Kafka state drill" too, or comments on the open one. Only issues
# that github-actions opened count, so nobody else can redirect the record.
# Reads GH_TOKEN through `gh` and GITHUB_REPOSITORY; needs the right `issues: write`.
# Exit status: 0 the result is recorded, whatever it is; 1 GitHub refused a call; 2 usage error.
set -euo pipefail

[ $# -eq 3 ] && [[ "$3" =~ ^(success|failure|cancelled|skipped)$ && "$2" =~ ^https://[A-Za-z0-9./_-]+$ && "${GITHUB_REPOSITORY:-}" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] ||
  { sed -n '4p' "$0" | sed 's/^# //' >&2; exit 2; }
report="$1" run="$2" job="$3" issues="repos/${GITHUB_REPOSITORY}/issues"
fields='"\(.result), window \(.windowSeconds) s, committed version \(.committedVersion), version in Kafka \(.headVersion), \(.pods | length) gateway pods, audit anchor \(.anchor.freshness)"'
result=missing line='no result: the drill did not finish'
if [ -s "$report" ] && jq -e '.drill == "kafka-state-check" and (.result | type == "string")' "$report" >/dev/null 2>&1; then
  result="$(jq -r .result "$report")"
  line="$(jq -r "$fields" "$report")"
fi
if [ "$result" = passed ] && [ "$job" != success ]; then
  result="job_${job}"
  line="the state came back, but a later check did not pass (${line})"
fi

# note <title> <text>: comments on the open issue of that title, or opens it.
note() {
  local number
  number="$(gh api --method GET "$issues" --raw-field creator='github-actions[bot]' --raw-field state=open --raw-field per_page=100 |
    jq -r --arg title "$1" '[.[] | select(.title == $title and (has("pull_request") | not)) | .number] | min // empty')"
  if [ -n "$number" ]; then
    gh api --method POST "${issues}/${number}/comments" --raw-field body="$2" --silent
  else
    gh api --method POST "$issues" --raw-field title="$1" --raw-field body="$2" --silent
  fi
}

text="$(date -u +%Y-%m-%d): ${line}. Run: ${run}"
note 'Kafka state drill: record' "$text"
[ "$result" = passed ] || note 'Nightly failed: Kafka state drill' "${text}. What each result means: docs/operations.md, \"The state drill\"."
echo "report-drill.sh: recorded '${result}'"
