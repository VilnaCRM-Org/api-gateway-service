# Implementation Readiness: issue #27

Stage label: `implementation-readiness`. Cross-check of `product-brief.md`, `prd.md`, `architecture.md` and `epics.md`, plan iteration 1/5.

## Issue criteria to requirements

| Issue criterion | Requirement | Proving stories |
| --- | --- | --- |
| 1. merged document with both services' paths and tags | FR-1 (with FR-3, FR-4, FR-5, FR-6) | 2.4, 2.5, 2.7 |
| 2. retired service's paths gone | FR-2 | 2.1, 2.5, 2.7 |
| 3. one query across two subgraphs, entity reference, 200 without errors | FR-11 (with FR-7, FR-10, FR-17, FR-18) | 5.5, 6.1 |
| 4. no `Authorization` → 401 problem, no subgraph called | FR-12 | 5.4, 6.1 |
| 5. revoked session → 401 problem | FR-13 | 5.4, 6.1 |
| 6. missing permission for one field → denial | FR-14 (whole-request 403) | 5.3, 5.4, 6.1 |
| 7. non-composing SDL → 422 at activation, supergraph unchanged | FR-8 (with FR-9) | 3.2, 3.3, 3.6, 6.1 |
| 8. `GET /ping` 200 | FR-21 | 2.7, 6.1, 6.5 |

## Requirements to stories

| Requirement | Stories |
| --- | --- |
| FR-1 | 2.4, 2.5, 2.7 |
| FR-2 | 2.5, 2.7 |
| FR-3 | 2.2, 2.3, 2.4 |
| FR-4 | 2.5 |
| FR-5 | 2.6, 2.7 |
| FR-6 | 2.1 |
| FR-7 | 3.5, 3.7 |
| FR-8 | 3.2, 3.3, 3.6, 3.7, 6.1 |
| FR-9 | 1.1, 3.1, 3.2, 3.3, 3.4 |
| FR-10 | 3.8, 3.9 |
| FR-11 | 5.5, 6.1 |
| FR-12 | 5.4, 6.1 |
| FR-13 | 5.4, 6.1 |
| FR-14 | 5.2, 5.3, 5.4, 6.1 |
| FR-15 | 2.5, 5.4, 6.1 |
| FR-16 | 5.1 |
| FR-17 | 4.1 |
| FR-18 | 1.1, 4.2, 5.5 |
| FR-19 | 1.2, 1.3 |
| FR-20 | 6.3, 6.4 |
| FR-21 | 2.7, 6.1, 6.5 |
| NFR-1 to NFR-5 | every story (repository bars), 6.5 |
| NFR-6 | 2.1, 2.5, 3.8, 5.4 |
| NFR-7 | 5.4, 5.5 |
| NFR-8 | 1.1, 5.5, 5.6 |
| NFR-9 | 3.7, 4.1, 5.1 |
| NFR-10 | 6.2 |
| NFR-11 | 2.1, 2.5, 3.4, 3.8 |
| NFR-12 | 1.1, 1.2 |
| NFR-13 | 2.5, 5.5, 6.3 |
| NFR-14 | 5.6 |

Every story names at least one requirement in its `Covers:` line, and every requirement has at least one story.

## Structural checks

- `epics.md`: 32 stories in six epics; ids ascend in file order; each story has one `**Acceptance Criteria:**` block with Given, When and Then lines and exactly one `**Depends on:**` line; every dependency names an earlier story.
- `architecture.md`: `## Tech Stack` names the Rust toolchain and crates only; `## Constraints` holds part (a) with the literal `(#27)` and the `story N.M` subject form first, then part (b) with the ten dispatch keys and their resolved targets, then one-line constraints, within 4,500 characters and without a fenced block.
- Story-1 rule: every needed context (`authorization/iam`) is present in the live `[workspace].members`; the plan adds no context and no crate, so no scaffold story is required.
- `prd.md`: the four required level-2 headings appear in order.

## Findings

| Id | Artifact | Finding | Status |
| --- | --- | --- | --- |
| R-1 | `architecture.md`, Story 5.6 | A protected-file change is conditional: if the pinned router image carries a HIGH or CRITICAL finding without a fixed version, a `.trivyignore` entry needs a maintainer approval with the `approved-config-change` label. The story first tries a newer digest and otherwise stops and escalates; no story edits a protected file. | resolved by plan (escalation path recorded) |
| R-2 | `research.md` | Third-party facts about the router, its licence, its polling and header propagation, and the async-graphql federation export are UNVERIFIED in this session. Story 1.1 verifies them, and every story that relies on them depends on it directly or through 1.2. | resolved by plan |
| R-3 | `research.md`, `architecture.md` | Composition in Rust covers a strict Federation v2 subset; divergence from the reference composition is mitigated by golden fixtures (3.4) and the real router in the end-to-end proof (6.1). | accepted risk, recorded in ADR 0034 |
| R-4 | `epics.md` | Mutation budget: composition is split into parser (3.1), two rule stories (3.2, 3.3) and printer (3.4); the merged document into prefixer (2.2), normaliser (2.3) and assembler (2.4), so each story stays near 20 new mutants. | resolved by plan |
| R-5 | `run-summary.md` | The profile's `architecture.bounded_contexts` omits `authorization/iam`, which is a live workspace member; the live members were used. | informational |
| R-6 | `epics.md`, Story 6.1 | The `@federation` scenarios need containers and run in their own CI job; the default in-process suite excludes them, so the end-to-end gate keeps its current runtime. | resolved by plan |
| R-7 | `prd.md` | Issue criterion 6 allows a field-level error or a whole-request 403; the plan takes the whole-request 403 and ADR 0034 records it. | resolved by decision |

No finding is open.

Verdict: ready
