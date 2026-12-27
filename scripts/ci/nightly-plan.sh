#!/usr/bin/env bash
# Decide which suites a run of scheduled.yml has to run, and from which commit the mutation run judges the code.
#
# Usage: nightly-plan.sh >> "$GITHUB_OUTPUT"
# Reads RUN_KIND (nightly, weekly or manual), FULL_MUTATION (true for a manual run over the whole workspace),
# GITHUB_REPOSITORY and GITHUB_SHA, and calls `gh api` with GH_TOKEN. Prints three lines:
#   mutation=none|changed|all  `changed` judges the code changed since `base`, `all` the whole workspace
#   base=<sha>                 the commit of the last green mutation run on main; empty unless mutation=changed
#   bats=true|false            false when the Bats suite already passed on this commit, and in the weekly run
# No merged change is left out: a red or missing night keeps the base, so the next night judges its code too. When no
# green run since this script exists can be found, the base is the commit before the one that added this script: until then every pull request
# ran the mutation tests itself. A manual run always runs both suites.
# Run it in a full checkout. Exit status: 0; not 0 when no base can be found or RUN_KIND is unknown.
set -euo pipefail

case "${RUN_KIND:?}" in
  weekly)
    printf 'mutation=all\nbase=\nbats=false\n'
    exit 0
    ;;
  nightly | manual) ;;
  *)
    echo "nightly-plan.sh: unknown RUN_KIND ${RUN_KIND}" >&2
    exit 2
    ;;
esac

added=$(git log --first-parent --diff-merges=first-parent --diff-filter=A --no-patch --format=%H -- scripts/ci/nightly-plan.sh | tail -n 1)
: "${added:?no commit added this script}"
api="repos/${GITHUB_REPOSITORY:?}/actions"
base=''
bats=true
if runs=$(gh api "${api}/workflows/scheduled.yml/runs?branch=main&status=completed&per_page=50" \
  --jq '.workflow_runs[] | "\(.id) \(.head_sha)"'); then
  # Newest first. A run is red when any job is, and a skipped suite leaves it green, so the jobs decide.
  while read -r id sha; do
    [ -n "$id" ] || continue
    # The runs of this commit are all read: the two suites may have passed in different runs.
    if [ -n "$base" ] && [ "$sha" != "${GITHUB_SHA:?}" ]; then break; fi
    passed=$(gh api --paginate "${api}/runs/${id}/jobs?per_page=100" \
      --jq '.jobs[] | select(.conclusion == "success") | .name') || continue
    if [ "$sha" = "${GITHUB_SHA:?}" ] && grep -qxF 'Makefile tests (Bats)' <<<"$passed"; then
      bats=false
    fi
    # The base must be a commit of this branch that holds this script: a commit that is gone from the branch proves
    # nothing here, and an older weekly run lies before the change to pull requests without mutation tests.
    if [ -z "$base" ] && grep -qxF 'Mutation tests' <<<"$passed" &&
      git merge-base --is-ancestor "$added" "$sha" && git merge-base --is-ancestor "$sha" HEAD; then
      base=$sha
    fi
  done <<<"$runs"
else
  echo 'nightly-plan.sh: the earlier runs could not be read; running the suites' >&2
fi

mutation=changed
if [ "$base" = "${GITHUB_SHA:?}" ] && [ "$RUN_KIND" = nightly ]; then
  mutation=none
  base=''
elif [ -z "$base" ]; then
  base=$(git rev-parse --verify "${added}^1")
fi
if [ "$RUN_KIND" = manual ]; then
  bats=true
  if [ "${FULL_MUTATION-}" = true ]; then
    mutation=all
    base=''
  fi
fi

printf 'mutation=%s\nbase=%s\nbats=%s\n' "$mutation" "$base" "$bats"
