# 0010. Workflow layout

Planning decisions: DD-08 (workflow layout), DD-13 (behaviour when secrets are absent).

## Context

Required status checks must stay meaningful for pull requests that change only documentation, and a repository that has not configured optional secrets must still be green. The PHP workflows grouped gates inconsistently and failed when the release secrets were missing.

## Decision

Eleven workflow files group gates by what they share: cache, services and trigger types. Every gate is its own job and therefore its own named status check. The one exception is the tests job, which runs the unit and integration suites once and reports three gates, naming the failing gate in its summary. Steps are written inline, with no composite action and no reusable workflow. Each pull-request workflow starts with a job that detects whether anything other than documentation changed; the other jobs, apart from a short list that must always run, are skipped for a documentation-only change. A skipped job counts as a passing check, where a path filter on the workflow would leave a required check pending. Jobs that depend on labels or on the title live in `change-control.yml`, the only workflow that also reacts to edited and labelled events.

No step reads a secret in a condition. The first step of a job that needs an optional secret maps it to a variable, writes a notice to the log and sets an output; later steps depend on that output. This covers the coverage token, the release App and the personal access token of the sync. Code-scanning uploads are skipped on forks and by default in private repositories, and a repository variable switches them.

## Changed on 2026-12-26

The organisation shares 20 parallel jobs, and one pull request used 94. The owner decided that the mutation and Bats suites run at night. Checks that take less than a minute or two and need the same tools now share a job, with one step for each gate, so the failing gate is still visible. A push to `main` no longer repeats the pull request; a nightly run on `main` does, and saves the caches. The exception is publishing: while `API_GATEWAY_PUBLISH_ENABLED` is `true`, a push runs the checks again, because an image is signed only when its exact commit on `main` is green. The checks of the pull request cannot stand in for that: they may have skipped the code jobs or run against another base. `load-tests.yml` is gone: its smoke run shares the image of `contracts.yml`, and the gateway smoke run is a job of `tests.yml`. The end-to-end, contract and load checks fail at once on a draft and run when it is ready for review; the security checks run on drafts too. The cost: a weak test or a broken script can reach `main` and is found the next morning.

## Consequences

A matrix job that is a gate has an aggregator job with a fixed name; on a pull request the aggregator is the required check. `docs/repository-settings.md` lists the required check names, and the invariants gate fails when a job name is missing from it. A job in which everything was skipped is green and says why.

Alternatives rejected: one workflow per gate, one job with many steps, a third-party path filter action, `continue-on-error` for optional steps, and path filters on the workflow itself.
