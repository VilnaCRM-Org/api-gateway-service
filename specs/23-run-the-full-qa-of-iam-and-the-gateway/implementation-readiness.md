# Implementation readiness: issue #23

## Cross-check

- Every issue criterion maps to a requirement: criterion 1 to FR-1, 2 to FR-2, 3 to FR-3, 4 to FR-5–FR-9 and NFR-1, 5 to FR-10–FR-13 and NFR-2, 6 to FR-4.
- Every FR maps to a story: FR-5 to 1.1, FR-6 to 1.2, FR-7 to 1.3, FR-8 to 1.4, FR-9 to 1.5, FR-10 to 2.1, FR-12 to 2.2, FR-11 to 2.3 and 2.4, FR-13 to 3.1 and 3.2. FR-1–FR-4 are proven by the QA stage; each QA failure becomes a fix story through the QA loop-back.
- Dependencies point only to earlier stories; stories 1.1, 1.2, 2.1 and 2.2 are independent.
- The relay lease of story 1.2 crosses a correctness boundary; it gets an independent gate review before commit.
- Story 1.3 adds a migration; it round-trips and refreshes `.sqlx`.
- No story edits a protected file; story 2.2 drops the allocator if the licence policy refuses it.

## Findings

- Minor: thresholds measured on a shared machine vary between runs; story 3.1 takes the highest of five runs and story 3.2 adds headroom.
- Minor: the cause of the idle first-event delay is unproven; story 1.5 starts with a measurement.

Verdict: ready
