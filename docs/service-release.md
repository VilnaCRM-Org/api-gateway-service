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

`main` is only as good as the checks that a pull request must pass, because the publish workflow does not run `make ci` again. That deviates from Story 16.2: the publish workflow of the organisation has no step for it, so those checks must be required on `main` before the switch goes on.

## What an owner must do first

1. Create the GitHub environment `publish`, which admits only `main`, with the secrets `COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD`. Never store them for the repository or the organisation.
2. Set `API_GATEWAY_PUBLISH_ENABLED` to `true`.
3. After the first publish, make the packages of the image and of the chart public. The clusters read them without a credential.
4. Require the checks `release / Release shape` and `Service chart` on `main`.

## Open requests

To bootstrap-infrastructure:

- **Name.** The release checks take the service from the repository, `api-gateway-service`. The tenancy and the Applications use the tenant name, `api-gateway`, for the repository, the chart and the image too. Until the platform tells the two apart, or the owner picks one name, nothing can be deployed.
- **Tenant.** The catalog has no entry for `api-gateway`. It needs the ports 8443, 8081 and 9092, egress to Kafka, Valkey, databases and observability, and the rights under [platform grants](helm-chart.md#platform-grants).
- **Release origin.** The list `BASELINES` of bootstrap-infrastructure holds only the website. Until it has an entry for `api-gateway-service`, no release pull request can open.
- **Build time.** The arm64 image is built under emulation with a limit of 60 minutes. That was never timed for this service. If it is too slow, the build needs a native arm64 runner.
- **Edge.** There is no listener for `api.vilnacrm.com` and `api.vilnacrmtest.com`, the edge may reach only port 8080, and the synthetic load admits only the website.
- **TLS to the pod.** The Service port is HTTPS, so the edge must be told which certificate to accept.
- **Recording rules.** The canary analysis reads them, and they exist only for listed services.
- **Version commit.** The release check accepts only a version commit that changes `CHANGELOG.md` and `package.json`. Ours changes the Cargo files, so every later release would be refused.
- **Promotion.** It asks a host for its commit at `/version.json`. This service has no such address.

To the maintainers of this repository:

- `make validate-invariants` wants a `timeout-minutes` in every job. GitHub refuses that key in a job that calls another workflow, so `publish.yml` and `service-ci.yml` are reported until the rule makes an exception for such jobs.
- The chart targets should join `make ci`. That needs a change of protected files and pinned versions of Helm and helm-unittest.
