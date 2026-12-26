# Service release

How a commit on `main` reaches the clusters. This page covers the image and the chart. The version number, the changelog and the GitHub release belong to `.github/workflows/release.yml` and do not deploy anything.

## The path of a commit

1. `.github/workflows/publish.yml` calls the publish workflow of bootstrap-infrastructure. It builds the image for `linux/amd64` and `linux/arm64`, signs it, packages `deploy/chart` and signs that too. Nothing is pushed when one architecture fails.
2. The organisation's release workflow finds the published commit, checks its signatures and opens a pull request here that changes only the release record of the chart.
3. Merging that pull request deploys to test.
4. The organisation's promotion workflow moves the release to prod when its gates pass.

Steps 2 and 4 run in bootstrap-infrastructure. This repository has no workflow for them and holds no credential for them.

| Workflow here | Does |
| --- | --- |
| `.github/workflows/publish.yml` | Step 1, on a push to `main` |
| `.github/workflows/service-ci.yml` | Refuses a pull request that changes the release record and is not a genuine release |
| `.github/workflows/chart-testing.yml` | Tests the [chart](helm-chart.md) on every pull request |

The workflows of the organisation are called by a full commit SHA with the version in a comment. A branch or a tag could change under us.

## The publishing switch

Publishing is off until the repository variable `API_GATEWAY_PUBLISH_ENABLED` is `true`. Until then the job is skipped.

The job `checks` runs before the publish workflow. It waits until every workflow that tests the pushed commit has finished (`scripts/ci/require-green-commit.sh`), and nothing is built when one of them failed or did not finish in 43 minutes. Rerun `checks` when the runners were only slow. The gate looks at the commit on `main` and not at the pull request, so a merge that passes alone and fails together with another one is not published.

## What an owner must do first

1. Settle PC-6, PC-7 and PC-8 of the [protected-change requests](operations.md#protected-change-requests). Until then `repository.yml` and `security.yml` are red on `main`, and the gate rightly publishes nothing from a red commit.
2. Create the GitHub environment `publish`, which admits only `main`, with the secrets `COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD`. Never store them for the repository or the organisation.
3. Set `API_GATEWAY_PUBLISH_ENABLED` to `true`.
4. After the first publish, make the packages of the image and of the chart public. The clusters read them without a credential.
5. Require the checks `release / Release shape` and `Service chart` on `main`.

## After a release

`deploy/verify/deployed-verify.workflow.yml` is the caller of the shared verification workflow of the organisation. It is a template and not a workflow yet, because that workflow is not on `main` of bootstrap-infrastructure and a call needs a full commit. [Verify a deployed release](operations.md#verify-a-deployed-release) says how to turn it on and what an operator runs until then.

## Open requests

What bootstrap-infrastructure has to provide is one list: [What the platform has to provide](platform-requests.md).

To the maintainers of this repository:

- Two rules of `make validate-invariants` do not fit these workflows ([protected-change requests](operations.md#protected-change-requests), PC-6 and PC-7). Until they are changed, that check is red.
- The arm64 image is built under emulation with a limit of 60 minutes. That was never timed for this service. If it is too slow, the build needs a native arm64 runner.
- The chart targets should join `make ci`. That needs a change of protected files and pinned versions of Helm and helm-unittest (PC-2 and PC-4).
