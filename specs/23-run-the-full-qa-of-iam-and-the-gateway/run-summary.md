# Run summary: issue #23 planning bundle

- Bundle: `specs/23-run-the-full-qa-of-iam-and-the-gateway/`
- Issue: https://github.com/VilnaCRM-Org/api-gateway-service/issues/23
- Artifacts: `research.md`, `product-brief.md`, `prd.md`, `architecture.md`, `epics.md`, `implementation-readiness.md`, `run-summary.md`.
- Self-check rounds used: 1.

## Assumptions

- The full QA findings of `main` reach the plan through the QA loop-back: each failure becomes a fix story with a regression test.
- The EKS-only measurements stay in #20 and the mutation gate stays in #19.
- NFR-19's 1 s target is a requirement; its test budget may be tightened, never loosened.
- The research and planning stages ran in the main session from a read-only performance study instead of one subagent per BMAD stage, because the study already covered the analyst scope.
- Protected thresholds (the health budgets of `tests/Load/config.json.dist` and `tests/Load/utils/thresholdsBuilder.js`) stay unchanged; a tighter value there needs a maintainer.

## Deferrals approved by the issue owner

- 2026-12-01: the shipped `gateway-proxy` `average`, `stress` and `spike` k6 profiles are deferred to the multi-generator benchmark of Story 16.7. From one load generator against one gateway they cannot pass: the gateway admits 64 connections per client address and 32 per subject (`EdgeLimits`), and `make average-load-tests` starts no gateway. NFR-2 (zero 5xx) was verified on the QA stack with the shipped `average` profile (132,003 requests at 1,100 rps, no 5xx), and the 50 ms `kind:budgeted` p(99) budgets come from a run with the same offered rates and capped virtual users (`docs/operations.md`, "Performance baselines (issue #23)"). The CI smoke job keeps asserting the `gateway-proxy` smoke budget.
- NFR-33's 1 ms target applies to a release build on a pod and is measured by Story 16.7; this branch asserts it against a 3 ms rig budget in the integration suite.
- 2026-12-02: FR-2 is amended to the `204` with no body of the OpenAPI contract for `GET /api/health`; the issue's `200` with a dependency body would be a breaking contract change and is not wanted.
- 2026-12-03: the owner approved the protected change that resizes the mutation matrix to shards of 30 mutants, up to 20 shards (`scripts/ci/mutation-plan.sh` and the assertions of the protected `tests/CLI/bats/ci_scripts.bats`), and the label `approved-config-change` on pull request 25. With 4 shards of 122 mutants every shard of this pull request ran into the 45-minute timeout; with 17 shards of about 30 mutants all pass with no surviving mutant. No timeout was raised and no mutant or test was excluded. The owner also approved the breaking API changes of story 4.1 (`approved-breaking-change`, API version 2.0.0).
- 2026-12-03: the owner accepted the last FR/NFR gate run (iteration 6, commit `921bd8e`) without a re-run. Its one real finding, the unrecorded approval above, is fixed; its other 147 findings only name changed files the gate reviewer did not inspect in its pass (about 170 files changed), not defects. Every changed file is covered by the review lenses, the 100 % coverage gate, the mutation run on the whole diff and the black-box QA.
- 2026-12-03: the owner approved two changes for the FR-9 idle test, which missed its 100 ms budget by a few milliseconds on loaded CI runners: the test takes the median of three idle trials (the budget is unchanged), and the protected `.config/nextest.toml` runs the revocation latency tests with no other test beside them. The owner also accepts that a latency test can still fail now and then on a shared runner.

## Next step

`/rs-sdlc-implement` with `SPECS_DIR=specs/23-run-the-full-qa-of-iam-and-the-gateway`.
