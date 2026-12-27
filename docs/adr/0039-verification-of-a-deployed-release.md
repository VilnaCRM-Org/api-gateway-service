# 0039. Verification of a deployed release

Status: proposed. Accepted when the shared verification workflow of the organisation exists and has run the suite once.

Planning decisions: Stories 16.14 and 16.18 of `specs/29-k8s-migration/epics.md` and decision ADR-37 of the organisation, which the text of Story 16.14 predates. The planning bundle calls this record 0037.

## Context

`make ci` proves an image on a disposable stack. It does not prove that the release works in a cluster, with its routes, policies, certificates and network rules. Story 16.14 describes a Job inside the cluster that runs every suite. The organisation has since decided that suites run on hosted runners in one shared workflow, started from the rollout, and that only a small read-only check stays in the cluster.

## Decision

- The suite does not know where it runs. `deploy/verify/run.sh <profile>` takes its targets from variables and writes one report, so the shared workflow and a Job can both start it.
- `verify` is for the test environment: guard, seed, functional smoke, event stream, contract test and the smoke load profile. `nightly` adds load and examples. `smoke` sends `GET` and `HEAD` only and is the one profile that prod may run.
- A lane that could not run is red. A report never says passed because something was missing.
- Writes are fenced twice. `scripts/verify/guard.sh` accepts the host `verify.` of the test domain and a management API in the test namespace, and it names the production domain nowhere. `scripts/verify/readonly.sh` refuses every other method and every path of the management API before it sends anything.
- The contract test of a deployed release covers the read operations. It runs the checks and phases of CI, but a generated write with the rights of an administrator is a real write: in a trial the run set a global token cut-off, which ends every session, and then passed because every later answer was a documented 401. A run without authentication is now a failure, and the writes stay in CI, on a stack that is thrown away.
- The digest of the release under test is compared by the shared workflow. The Job of the story would need a right on the cluster that the admission rules refuse.
- The state drill runs from the same image build, in a stage of its own that adds the Kafka tools. Once a quarter a workflow loses the topic for real, in a k3d cluster that is thrown away, and records the result in an issue. A CronJob in the test cluster would need a kind that the platform refuses to a service. The story asks for a drill every week and an alert after nine days without one. A second workflow looks every week and opens an issue when no drill passed for 100 days, or none ever ran. GitHub stops both schedules after 60 days without a commit, and nothing in this repository shows that.
- The smoke asks the limited route four times and wants a 429 at any of the four calls. The story asks for it at the second. When one call of the rate-limit store takes too long, a pod counts for itself ([ADR 0027](0027-rate-limiting-with-valkey-and-its-degradation.md)), so with two pods up to three calls may pass although the limit works.

## Consequences

- The cluster tests prove the suite: green for a healthy release, red for a broken route policy. Until the shared workflow is on `main` of bootstrap-infrastructure, a deployed release is checked by hand or not at all, and nothing blocks its promotion.
- The shared workflow starts the read-only lanes only, because its runners do not reach the management API. The full profile stays a step of an operator.
- The suite needs four things in the test environment: the stub upstream, tokens for three principals, a route host and network access to the management API. A runner outside the cluster does not reach that API; how it does is a decision of the platform.
- The contract test finds what CI hides. With a valid token, ten read operations refuse query values that the contract allows, so the lane is red until the contract describes those values.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Every suite in a Job of the cluster | rejected | the organisation decided for hosted runners, and load from inside skips the edge |
| The end-to-end suite against a deployed gateway | rejected | it writes to the database directly, so it needs its own stack |
| The contract test with every method | rejected | see the cut-off above |
| Skip a lane whose settings are missing | rejected | a check that silently does nothing is worse than none |
