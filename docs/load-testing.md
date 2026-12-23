# Load testing

The load-test kit is in `tests/Load`. It runs [K6](https://k6.io) from the pinned image `grafana/k6` (nothing is built) against the production image of the service. This document describes the profiles, the budgets and the rule that derives them, how to add a scenario, the isolated environment the runs use, and the runner for a temporary AWS instance.

## Profiles

Each scenario runs up to four profiles. The settings of every profile are declared per endpoint in `tests/Load/config.json.dist`.

| Profile | Shape | Requests per second | Virtual users | Duration | Where it runs |
| --- | --- | --- | --- | --- | --- |
| `smoke` | constant arrival rate | 10 | 5 | 10 seconds | every pull request and every push to `main` (`make smoke-load-tests`) |
| `average` | ramp up, plateau, ramp down | peak 25 | 25 | 3 seconds rise, 10 seconds plateau, 3 seconds fall | on demand (`make average-load-tests`) |
| `stress` | ramp up, plateau, ramp down | peak 150 | 150 | 3 seconds rise, 10 seconds plateau, 3 seconds fall | on demand (`make stress-load-tests`) |
| `spike` | ramp up, ramp down | peak 200 | 200 | 5 seconds rise, 5 seconds fall | on demand (`make spike-load-tests`) |

`make load-tests` runs all four profiles one after the other, with the pause `delayBetweenScenarios` (60 seconds) between them. Only the smoke profile runs in a pipeline. The smoke profile of the one shipped scenario takes about 15 seconds once the environment is up.

A run fails when the p99 of the request duration of a profile exceeds its budget, or when the success rate of its checks is not above 99%. The runners fail with `Error: No load test scenarios found.` when `tests/Load/scripts` holds no scenario.

## Budgets

`threshold` in `tests/Load/config.json.dist` is the p99 budget in milliseconds. It must be a positive number; any other value is rejected with `Invalid threshold value` before the run starts. A local `tests/Load/config.json` (git-ignored) overrides the file, and the variables `API_HOST` and `API_PORT` override the target.

The budgets of the `health` scenario (`GET /api/health`, checked for status 204):

| Profile | Budget (p99, milliseconds) | Ceiling (milliseconds) | Where the budget comes from |
| --- | --- | --- | --- |
| `smoke` | 50 | 500 | the budget rule applied to the p99 measured on a 4-vCPU GitHub-hosted runner (7.25 ms on 2026-11-11) |
| `average` | 200 | 200 | the ceiling: no hosted-runner measurement |
| `stress` | 1000 | 1000 | the ceiling: no hosted-runner measurement |
| `spike` | 5000 | 5000 | the ceiling: no hosted-runner measurement |

Each health request runs one `SELECT 1`, one cache round trip, and the probes of Kafka and of the access log store. When the budget below was measured it also made one `ListQueues` call to LocalStack, which issue #44 removed; the budget was not changed for that. The smoke profile ran on a 4-vCPU GitHub-hosted runner in the job `Smoke load tests` of commit `db7fe08` (2026-11-11): p99 7.25 ms, 101 of 101 checks passed. The rule gives 3 x 7.25 = 21.75 ms, rounded up to 30 ms, raised to the floor of 50 ms, so the smoke budget is 50 ms. A second hosted run, job `Smoke load tests` of commit `14d0d18` on the same day, measured a p99 of 6.45 ms with 101 of 101 checks: the rule gives 3 x 6.45 = 19.35 ms, rounded up to 20 ms, raised to the floor of 50 ms, so the budget stays 50 ms. CI runs the smoke profile only. The average, stress and spike profiles run in no pipeline (each of them, and `make load-tests`, was run locally on 2026-11-11; see the table below), so they have no hosted-runner measurement and stay at their ceilings; their local measurements are in the table below and are not hosted-runner values. On that machine, while other work shared it, a second stress run measured 1.48 s and failed the 1000 ms budget (load average 9.3), and one smoke run during a concurrent container compile measured 66.41 ms and failed the 50 ms budget (load average 11); every other local run stayed within its budget. The budgets and ceilings were not changed: the rule uses the hosted-runner value, and a busy developer machine can fail `make smoke-load-tests`.

The four budget values are protected configuration: changing one needs the label `approved-config-change` on the pull request. The rest of the file changes freely. The success-rate threshold of the checks (above 99%) lives in `tests/Load/utils/thresholdsBuilder.js`, which is a protected file in its entirety.

### The budget rule

Each budget is three times the p99 measured on a 4-vCPU GitHub-hosted runner, rounded up to a multiple of 10 milliseconds, and it is not below 50 milliseconds (so that runner noise does not fail the gate) and not above its ceiling:

```text
budget = min(ceiling, max(50, 3 x measured p99 rounded up to 10))
```

Ceilings: smoke 500 ms, average 200 ms, stress 1000 ms, spike 5000 ms (the PHP template used 9000 ms for smoke).

Procedure:

1. After the first run of the smoke profile on a hosted runner, read the p99 of the `smoke` profile from the job log or from the `load-test-results` artifact.
2. Compute the budget with the rule and record the measurement, its date and the budget in the table below.
3. Change `threshold` of the smoke profile in `tests/Load/config.json.dist` in a pull request with the label `approved-config-change`.
4. The average, stress and spike profiles run in no pipeline. They stay at their ceilings until a maintainer measures them on comparable hardware (the default AWS instance has 4 vCPU) and applies the same rule.

## Measured values

One row per measurement. Add a row for every new measurement; do not overwrite old rows. Only a hosted-runner row derives a budget; a local row records what the profile measured on that machine. An empty cell means that nothing has been measured yet.

| Scenario | Profile | Environment | Date | Measured p99 (ms) | Budget derived (ms) | Budget in `config.json.dist` (ms) |
| --- | --- | --- | --- | --- | --- | --- |
| `health` | `smoke` | local, 4 vCPU virtual machine, inside `make ci` after a clean clone, production image, `BUILD_IMAGE=0` (details in `docs/operations.md`) | 2026-11-11 | 14.79 | not derived; the rule uses the hosted-runner value | 500 |
| `health` | `smoke` | GitHub-hosted runner, 4 vCPU, `ubuntu-24.04`, job `Smoke load tests` of commit `db7fe08`, production image | 2026-11-11 | 7.25 | 50 (3 x 7.25 = 21.75, rounded up to 30, floor 50) | 50 |
| `health` | `smoke` | GitHub-hosted runner `ubuntu-24.04`, job `Smoke load tests` (job id 130769689140, run 43091554513) of commit `14d0d18`, production image built in the job; that commit still held the budget of 500 ms (101 of 101 checks) | 2026-11-11 | 6.45 | 50 (3 x 6.45 = 19.35, rounded up to 20, floor 50) | 50 |
| `health` | `average` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make average-load-tests` (324 requests, checks 100%) | 2026-11-11 | 14.34 | not derived; the rule uses the hosted-runner value | 200 |
| `health` | `stress` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make stress-load-tests` (1949 requests, checks 100%) | 2026-11-11 | 16.71 | not derived; the rule uses the hosted-runner value | 1000 |
| `health` | `spike` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make spike-load-tests` (999 requests, checks 100%) | 2026-11-11 | 219.98 | not derived; the rule uses the hosted-runner value | 5000 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make load-tests` (all four profiles in one run, 3374 checks, 100%) | 2026-11-11 | 25.37 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `average` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make load-tests` | 2026-11-11 | 19.13 | not derived; the rule uses the hosted-runner value | 200 |
| `health` | `stress` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make load-tests` | 2026-11-11 | 57.23 | not derived; the rule uses the hosted-runner value | 1000 |
| `health` | `spike` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make load-tests` | 2026-11-11 | 91.77 | not derived; the rule uses the hosted-runner value | 5000 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make smoke-load-tests`, three runs on an idle machine (101 checks each, 100%) | 2026-11-11 | 25.88, 23.51, 35.22 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine, production image, `BUILD_IMAGE=0`, `make smoke-load-tests`, three runs with all four cores busy (load average 9 to 12; 101 checks each, 100%) | 2026-11-11 | 24.51, 23.71, 30.43 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make smoke-load-tests`, three runs as the machine was (100 checks each, 100%) | 2026-11-11 | 18.9, 22.55, 16.66 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make smoke-load-tests`, three runs with four busy loops (100 checks each, 100%) | 2026-11-11 | 33.63, 20.03, 17.66 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make smoke-load-tests` during a concurrent container compile (load average 11; 100 of 100 checks); **crossed the budget, exit 2** | 2026-11-11 | 66.41 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `average` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make average-load-tests` (325 of 325 checks) | 2026-11-11 | 32.04 | not derived; the rule uses the hosted-runner value | 200 |
| `health` | `stress` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make stress-load-tests` (load average 9.3; 1873 of 1873 checks, 76 dropped iterations); **crossed the budget, exit 2** | 2026-11-11 | 1480 | not derived; the rule uses the hosted-runner value | 1000 |
| `health` | `spike` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make spike-load-tests` (999 of 999 checks) | 2026-11-11 | 144.85 | not derived; the rule uses the hosted-runner value | 5000 |
| `health` | `smoke` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make load-tests` (all four profiles in one run, 3374 of 3374 checks) | 2026-11-11 | 38.86 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `average` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make load-tests` | 2026-11-11 | 35.63 | not derived; the rule uses the hosted-runner value | 200 |
| `health` | `stress` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make load-tests` | 2026-11-11 | 399.22 | not derived; the rule uses the hosted-runner value | 1000 |
| `health` | `spike` | local, 4 vCPU and 15 GB Linux virtual machine shared with other work, production image, `BUILD_IMAGE=0`, `make load-tests` | 2026-11-11 | 394.73 | not derived; the rule uses the hosted-runner value | 5000 |
| `health` | `smoke` | local, 4-core compose host, production image built from commit `baa0ac7` (fat LTO), `BUILD_IMAGE=0`, `make smoke-load-tests` (story 3.1 of #23; 101 of 101 checks) | 2026-12-01 | 9.81 | not derived; the rule uses the hosted-runner value | 50 |
| `health` | `average` | local, 4-core compose host, production image built from commit `baa0ac7` (fat LTO), `BUILD_IMAGE=0`, `make average-load-tests` (story 3.1 of #23; 324 of 324 checks) | 2026-12-01 | 8.5 | not derived; the rule uses the hosted-runner value | 200 |
| `health` | `stress` | local, 4-core compose host, production image built from commit `baa0ac7` (fat LTO), `BUILD_IMAGE=0`, `make stress-load-tests` (story 3.1 of #23; 1949 of 1949 checks) | 2026-12-01 | 349.39 | not derived; the rule uses the hosted-runner value | 1000 |
| `health` | `spike` | local, 4-core compose host, production image built from commit `baa0ac7` (fat LTO), `BUILD_IMAGE=0`, `make spike-load-tests` (story 3.1 of #23; 999 of 999 checks) | 2026-12-01 | 232.79 | not derived; the rule uses the hosted-runner value | 5000 |

## Running the tests

| Target | What it does |
| --- | --- |
| `make smoke-load-tests` | every scenario, smoke profile |
| `make average-load-tests` | every scenario, average profile |
| `make stress-load-tests` | every scenario, stress profile |
| `make spike-load-tests` | every scenario, spike profile |
| `make load-tests` | every scenario, all four profiles |
| `make execute-load-tests-script scenario=health runAverage=false runStress=false runSpike=false` | one scenario; every profile runs unless its switch (`runSmoke`, `runAverage`, `runStress`, `runSpike`) is set to `false`, so this example runs the smoke profile only; the selected profiles run one after the other with the pause `delayBetweenScenarios` between them, also when a profile in the middle is switched off |
| `make lint-load-tests` | ESLint and Prettier on the load-test JavaScript |

Every run writes one self-contained HTML dashboard to `tests/Load/results/<prefix><scenario>.html` and prints K6's end-of-run summary with the statistics `avg,min,med,max,p(95),p(99)`. The prefixes are `smoke-`, `average-`, `stress-`, `spike-` and `all-`; a run of `make execute-load-tests-script` has none. The directory is git-ignored apart from its `.gitignore`. CI uploads it as the artifact `load-test-results` (14 days).

The scenario script `execute-load-test.sh` in `tests/Load` is the single entry point of every runner. It exits with status 2 and prints its usage when the scenario is empty or unknown.

## Adding a scenario

A scenario is one script and one configuration entry; no runner needs an edit.

1. Create `tests/Load/scripts/<scenario>.js`. Copy `tests/Load/scripts/health.js` and change the request and the checks. The script builds its options from the configuration through the helpers in `tests/Load/utils`.
2. Add `endpoints.<scenario>` to `tests/Load/config.json.dist` with the four profiles (`smoke`, `average`, `stress`, `spike`), each with `threshold`, `rps`, `vus` and `duration`, in the shapes of the table above.
3. Start with ceilings you can defend, then derive the budgets with the budget rule once a measurement exists.
4. Run `make execute-load-tests-script scenario=<scenario> runAverage=false runStress=false runSpike=false` (the smoke profile only), then `make smoke-load-tests`, which now includes the scenario.
5. Run `make lint-load-tests`. The JavaScript runs in K6, not in Node: only the K6 globals (`__ENV`, `__VU`, `__ITER`, `open`) exist, and `console` is forbidden.
6. Add the measurement to the table above.

Only the four budget values of the shipped configuration are protected in `config.json.dist`, and `utils/thresholdsBuilder.js` is protected as a file: run `make validate-configuration` when you change either.

The assistant skill `load-testing` shows the same steps with the example resource as its illustration.

## The gateway scenarios

Three scenarios load the data plane, the federated endpoint with the merged document, and the management API of IAM (Story 16.6, and Story 6.2 of issue #27 for `gateway-federation`). All are open models: every profile is a `constant-arrival-rate` executor, and a run fails when `dropped_iterations` is above 0, besides the check rate above 99%. They build their options with `tests/Load/utils/gatewayLoad.js` and do not use the protected `thresholdsBuilder.js`. Every latency threshold below is a **target**, not a capacity gate: the smoke profiles check correctness, and latency and capacity are gated by the benchmark runs of Story 16.7.

| Scenario | Plane | Workload | Checks |
| --- | --- | --- | --- |
| `gateway-proxy` | data plane (`service gateway`) | 90% proxied requests: REST, GraphQL documents that hit the document cache (one fixed text) and that miss it (a text unique to the iteration), an anonymous route, a rate-limited route (200, or 429 with `Retry-After`), a revocation probe (401 with `WWW-Authenticate` for a revoked token); 10% streams: a WebSocket and an SSE stream per iteration | status of every route; the streams close with 1001 and the iteration reconnects (101 for the WebSocket, 200 for SSE) when `GATEWAY_EXPECT_1001` is `true` |
| `gateway-federation` | data plane (`service gateway`), federated route and docs host | 90% federated GraphQL `POST` to the host `federation.load.test` (`GATEWAY_FEDERATION_HOST`) with the token of `load-reader`, in four variants tagged `variant` (Story 9.4 of issue #27): `router` (3 of every 9) `projects { id name ownerRole { name } }`, which both subgraphs answer through the router sidecar; `stub-bypass` (2 of 9) `projects { id name }`, which the stub subgraph answers alone through the router bypass; `stub-router` (2 of 9) the same query sent to the second gateway without the bypass (`GATEWAY_NOBYPASS_URL`; left out when it is unset); `trusted-document` (2 of 9) only the persisted-query hash of the trusted document `tests/Load/fixtures/gateway-federation-trusted-document.graphql` (both subgraphs, through the router); 10% `GET /api/docs/openapi.json` of the docs host (`localhost`, `GATEWAY_DOCS_HOST`) with `Accept-Encoding: gzip` | the federated answer carries the projects (and the owner role name for the variants over both subgraphs) and no `errors`; the merged document answers 200 with an OpenAPI 3.1 document; before the profiles, `setup` sends every variant 10 times (warm-up, not measured) and stops the run when one does not answer |
| `iam-management` | control plane (`service serve`) | 40% administrative writes (create a role, then replace its permissions with `Prefer: wait=published` and with `Prefer: wait=propagated`, then read it), 60% a flood of the same write by a caller without rights | writes acknowledged; every flood request answered 403 |

The management API commits a write only while the stored state that its guard verdict read still holds: the administrator's own assignments, the grants of its roles, the catalogue epoch and, for a change of an assignment, the assigned role (`DecisionBasis`, compared under the lock of the policy epoch). Writes of other roles in between do not conflict, so the writers of this scenario side by side commit without 409; a 409 means that the administrator's own rights changed meanwhile, and the scenario repeats such a write (up to 8 times, with the same `If-Match`, which stays valid because the version of the role is unchanged). A permission write whose `wait=published` write was not acknowledged does not send the `wait=propagated` write, which could only fail its precondition. The write latency of `iam-management` is a threshold on `http_req_duration{op:write}` (target: p(99) below 1890 ms, three times the highest measured write p(99) of story 3.1 of #23) while the flood runs beside it. The p(99) budget of each profile of both scenarios is `threshold` in `tests/Load/config.json.dist`, applied by `buildOptions` in `tests/Load/utils/gatewayLoad.js` to `http_req_duration{test_type:<profile>,kind:budgeted}`, so a breach fails the run. In `iam-management` every administrative write carries the tag `kind:budgeted` (the create, both permission replacements and each repeat of a 409); the reads and the flood do not, and the tag `op:write` marks the same writes for the write target. The budgets are asserted from story 3.2 of #23 on. Story 3.1 of #23 measured them on 2026-12-01 (commit `baa0ac7`, production image, the QA stack of [Performance baselines (issue #23)](operations.md#performance-baselines-issue-23), each profile on a freshly reset database), and story 3.2 set each budget to three times the measured write p(99) rounded up to 10 ms, never above the earlier value; the headroom below is against those measured write p(99):

| Profile | Budget, `kind:budgeted` p(99) (ms) | Write target, `op:write` p(99) (ms) | Measured write p(99) (ms) | Headroom of the budget |
| --- | --- | --- | --- | --- |
| `smoke` | 170 (was 2000) | 1890 | 56.33 | about 3 x |
| `average` | 200 (unchanged; three times would be above it) | 1890 | 107.51 | about 1.9 x |
| `stress` | 1000 (unchanged; three times would be above it) | 1890 | 628.3 | about 1.6 x |
| `spike` | 1350 (was 5000) | 1890 | 449.46 | about 3 x |

### Rates of `iam-management`

The rates of `iam-management` follow the one administrative write rate that the specification names: relay lag p99 at most 2 seconds "while 50 administrative writes per second commit" (NFR-26 in `specs/8-iam-scaffolding-and-spikes/prd.md`); no requirement sets a higher management write rate, and NFR-29 gates only the smoke profile. One iteration of the management workload is three writes (a create, which takes no policy version, and two grant replacements, which do), and it receives 40% of the profile's `rps`. The `average` profile (`rps` 40: 16 iterations, 48 writes per second) therefore runs at the NFR-26 rate and the `stress` and `spike` profiles (`rps` 80: 96 writes per second) at twice it, the headroom factor of the data plane (NFR-34). The first profiles of Story 16.6 offered 120 and 240 writes per second (`rps` 100 average, 200 stress and spike; this change lowers them to 40, 80 and 80 on the grounds of NFR-26), two and a half and five times the specified rate. They were lowered only after the conflict fix of the guarded unit of work (a verdict now conflicts only when the actor's own rights changed, not on any concurrent write): measured on the compose host with that fix and with the descriptor limit of the servers raised, 120 offered writes per second passed every check but missed the write p(99) target of 2000 ms (the measured p(99) was about 2.1 s), while 240 saturated the single control-plane replica and its pool of 10 connections (every policy-versioned write commits under the one policy-epoch row lock and the audit chain-head lock, by design of the gap-free policy version, FR-2 and FR-49), so the run measured the host instead of the service. The summary reports the write p(99) of each profile (the thresholds `http_req_duration{scenario:<profile>_management,op:write}`, each with the target of 1890 ms). A full run of the scenario on the 4-core compose host, with the other compose projects of the host running, measured write p(99) of about 76 ms (smoke), 105 ms (average), 534 ms (stress) and 777 ms (spike), and 640 ms over the whole run. The baseline run of story 3.1 of #23 (2026-12-01, commit `baa0ac7`, one profile per run on a freshly reset database) measured 56.33 ms (smoke), 107.51 ms (average), 628.3 ms (stress) and 449.46 ms (spike), with every check passed and no dropped iteration. Run the profiles of this scenario one at a time against a database that a run has not written yet: the role names and idempotency keys of the scenario (`load-role-<VU>-<ITER>`) repeat between runs, so a second run against the same database replays the creates of the first and its permission writes fail with 412. Capacity beyond the specified rate is the subject of the benchmark runs of Story 16.7, not of this scenario. The preallocated virtual users (`vus`) of the three load profiles cover the iterations in flight (the rate times the iteration duration, about 1 s at p(99) because a management iteration waits for the relay twice), so that k6 does not start virtual users during the run and drop iterations while it does; this sizes the load generator and leaves the offered rates unchanged.

### Parameters of the first-release workload

`workload.firstRelease` in `tests/Load/config.json.dist` names the workload of the first release: a peak of 1,000 requests per second and 2,000 with headroom. The `average` profile of `gateway-proxy` runs at the peak and its `stress` profile at the headroom, so Story 16.7 reuses them for the benchmark runs on EKS. From one load generator against one gateway these two profiles, and the `spike` profile, cannot pass as shipped (story 3.1 of #23, 2026-12-01): k6 opens one connection per virtual user (900 to 1,800 for the proxied share, and every held stream another one), while the gateway admits 64 connections per client address and 32 per subject (`EdgeLimits` in `crates/service/src/bootstrap/gateway/edge.rs`), so about 97% of the requests end with `EOF` before any response; and the unique documents of the GraphQL cache-miss share (about 135 to 270 per second, one token) exceed `GRAPHQL_PARSE_MISSES_PER_SECOND` (20 per subject), so they are answered 429. The latencies of those profiles recorded in [Performance baselines (issue #23)](operations.md#performance-baselines-issue-23) come from a variant with the same offered rates, at most 14 virtual users per workload (a local `config.json`) and the parse limits raised on the gateway. Story 3.2 of #23 set the `gateway-proxy` p(99) budget of every profile to 50 ms (were 500, 200, 1000 and 5000 ms), the floor of the rule, against measured p99 of 4.24 ms (smoke) and 4.55, 7.57 and 5.92 ms (variant).

#### What the shipped profiles of `gateway-proxy` are for

The shipped `average`, `stress` and `spike` profiles of `gateway-proxy` are sized for the multi-generator benchmark of Story 16.7 (several load generators, client addresses and subjects against the EKS fleet), not for one generator on one host. They are kept as shipped: `EdgeLimits` and the rates stay unchanged. Two consequences follow:

- `make average-load-tests` (and the `stress`, `spike` and `load-tests` targets) starts its own `-load` project without a gateway, so it skips `gateway-proxy` with a notice; the scenario runs only against a stack that has a gateway, through the runner below.
- From one generator most connections end with `EOF` at the edge limits, so their checks fail; their latencies are not a baseline.

NFR-2 (the average scenario against a proxied route has zero `5xx` responses) was verified with the shipped `average` profile on 2026-12-01 (story 3.1 of #23): 132,003 requests at 1,100 requests per second, no response of 500 or above in k6's summary or in the logs of `app` and both gateways. To reproduce it against the QA stack of [Performance baselines (issue #23)](operations.md#performance-baselines-issue-23), with the gateway variables of the table below set (`GATEWAY_URL=http://localhost:18084`, `GATEWAY_ACCESS_TOKEN`, `GATEWAY_REVOKED_TOKEN`, `GATEWAY_EXPECT_1001=true`, `API_HOST` and `API_PORT`), run the average profile alone:

```bash
tests/Load/execute-load-test.sh gateway-proxy false true false false average-
```

Count the responses of 500 or above in the logs of both gateways and of `app`; the run itself exits non-zero because of the failed `EOF` checks, which is expected from one generator.

### Environment

The runner `execute-load-test.sh` passes these variables to K6 when they are set, and skips a gateway scenario (with a notice and status 0) when its required variables are unset, because the isolated environment alone has neither a gateway nor an administrator token. The gateway jobs of the workflows (`gateway-smoke-load-tests` in `load-tests.yml`, `gateway-e2e-tests` in `tests.yml`) set them: they call only `make smoke-load-tests` and `make e2e-tests`, with the data plane started from the compose profile `gateway` and the credentials made by `scripts/ci/gateway-load-env.sh`.

The `gateway-smoke-load-tests` job also starts the stub upstream `gateway-stub` of the profile `gateway` (`scripts/ci/gateway-load-stub.py`: the REST, GraphQL, anonymous, rate-limited, WebSocket and SSE paths of `gateway-proxy.js`, answered over HTTP/1.1; it never closes a stream, so the gateway closes it with 1001 after `STREAM_IDLE_TIMEOUT`) and lists it for the gateway in `config/upstream/gateway-load-endpoints.json` (`UPSTREAM_ENDPOINTS_HOST_FILE`). After `iam-bootstrap --iam-host iam.load.test` (the seeded IAM host is reserved for IAM's own routes) the step `scripts/ci/gateway-load-seed.sh` writes, through the management API with the administrator token, the rate policy, the upstream `load-stub`, the catalogue of the service `load`, the routes of the host `localhost` and the role of the service principal `load-reader`. The job sets `COMPOSE_FILE=docker-compose.yml`, so that the development override does not replace the image under test. The tokens live 900 s, the largest lifetime that IAM's own API accepts for a service token by default. The data plane admits at most 64 connections per client address and 32 per subject, which bounds the virtual users of a profile that reuses one token.

The load stack runs the router sidecar `federation-router` (Story 6.2 of issue #27) and the stub subgraph `federation-stub` (`scripts/ci/federation-stub.py`, listed for the gateway in `config/upstream/gateway-load-endpoints.json`). The job leaves `IAM_GATEWAY_ROUTER_URL` unset, so the compose default names the router on the loopback of the gateway and the readiness of the gateway (its healthcheck, `--probe ready`) also needs the supergraph written by the gateway and loaded by the router; `make start-deps DEPS="iam-gateway federation-router"` waits for it. `scripts/ci/gateway-load-seed.sh` calls `scripts/federation-seed.sh` after its own writes: the subgraphs `iam` and `stub`, the upstreams `federation-stub` and `federation-router`, the federated route `POST /graphql` of the host `federation.load.test` (`GATEWAY_LOAD_FEDERATION_HOST`) and the grants of `load-reader` (`iam-platform-admin` and `gql:stub:*`, so that its token may select `ownerRole { name }`). The job sets `GATEWAY_DOCS_HOSTS=localhost`: the merged document of the docs host covers the routes that the seed writes for the host `localhost`. `gateway-proxy` calls neither a federated route nor a docs host, so its budgets are unaffected. The budgets of `gateway-federation` are in `tests/Load/config.json.dist`: `threshold` per profile (p(99) of `kind:budgeted`, the federated requests: 150, 250, 1000 and 1500 ms at 20, 200, 400 and 400 requests per second; each variant is also held to it alone, `http_req_duration{test_type:<profile>,variant:<variant>}`, so the summary reports the p50 (`med`) and p99 of every variant), `document.smoke.threshold` (50 ms, p(99) of `kind:document`, the merged document, smoke profile only) and `routerHop.smoke.threshold` (5 ms, NFR-17 of issue #27: the p99 of the variant `stub-router` minus the p99 of the variant `stub-bypass` at the smoke rate). k6 cannot compare two metrics in a threshold, so `tests/Load/execute-load-test.sh` writes the end-of-test summary to `tests/Load/results/<prefix>gateway-federation-summary.json` (`--summary-export`) and, after a run with the smoke profile, compares the two p99 with `jq`: the run fails when the difference is above the budget, and the check is skipped with a notice when the run had no `stub-router` variant. The job `gateway-smoke-load-tests` also starts the second gateway `iam-gateway-nobypass` and its router `federation-router-nobypass` of `docker-compose.federation-e2e.yml` (`COMPOSE_FILE=docker-compose.yml:docker-compose.federation-e2e.yml`) and sets `GATEWAY_NOBYPASS_URL=http://localhost:8445`; the seed registers the trusted document (`PUT /api/trusted-documents/{sha256}`) before the gateways start. The measured results of Story 9.4 are in [Router hop, bypass and pod memory under load](operations.md#router-hop-bypass-and-pod-memory-under-load). The `average`, `stress` and `spike` profiles keep their virtual users below the 64 connections per client address that the gateway admits (two executors of at most 30), so one generator offers the rate without `EOF`. The federated path is also proven by the `@federation` end-to-end scenarios (`federation-e2e-tests` in `tests.yml`, see [The federated route and its router sidecar](operations.md#the-federated-route-and-its-router-sidecar)).

| Variable | Scenario | Meaning |
| --- | --- | --- |
| `GATEWAY_URL` (required), `GATEWAY_WS_URL` | `gateway-proxy` | base URLs of the public listener (the WebSocket URL defaults to the same address with `ws`) |
| `GATEWAY_ACCESS_TOKEN` (required) | `gateway-proxy` | bearer token of a caller that holds the keys of the proxied routes |
| `GATEWAY_REVOKED_TOKEN` | `gateway-proxy` | token of a revoked session; the revocation probe runs only when it is set |
| `GATEWAY_REST_PATH`, `GATEWAY_GRAPHQL_PATH`, `GATEWAY_ANONYMOUS_PATH`, `GATEWAY_RATE_LIMITED_PATH`, `GATEWAY_WS_PATH`, `GATEWAY_SSE_PATH` | `gateway-proxy` | paths of the routes under test |
| `GATEWAY_EXPECT_1001` | `gateway-proxy` | `true` when the environment closes idle streams (the smoke job sets `STREAM_IDLE_TIMEOUT` to `2s`): the scenario waits for the 1001 close and reconnects |
| `GATEWAY_URL`, `GATEWAY_ACCESS_TOKEN` (required) | `gateway-federation` | as for `gateway-proxy`; the token must hold the keys of the stub subgraph and of IAM's `Role.name` (the seed grants them to `load-reader`) |
| `GATEWAY_FEDERATION_HOST`, `GATEWAY_FEDERATION_PATH` | `gateway-federation` | the host (default `federation.load.test`, sent as the `Host` header) and the path (default `POST /graphql`) of the federated route |
| `GATEWAY_DOCS_HOST`, `GATEWAY_DOCS_PATH` | `gateway-federation` | the docs host (default `localhost`, one of `GATEWAY_DOCS_HOSTS` of the gateway) and the path of its merged document (default `/api/docs/openapi.json`) |
| `GATEWAY_NOBYPASS_URL` | `gateway-federation` | base URL of a second gateway with `GATEWAY_FEDERATION_BYPASS=false` and its own router sidecar (the job: `http://localhost:8445`, `iam-gateway-nobypass`); without it the variant `stub-router` and the router-hop check are left out |
| `IAM_ADMIN_TOKEN`, `IAM_NO_RIGHTS_TOKEN` (required) | `iam-management` | the administrator and the caller without rights of the flood |
| `IAM_BOOTSTRAP_ADMIN` | `iam-management` | the subject of the administrator token: bootstrapped with `service iam-bootstrap --admin-service` in the isolated environment before the run |

## The isolated environment

Schemathesis and K6 run against the production image in a compose project of their own, `<project>-load`, never against the development stack. The project has its own network and volumes, publishes no database or LocalStack port, and publishes the service on `LOAD_TEST_APP_PORT` (default `18081`). The development service on port 8081 is a debug build and keeps running next to it.

`scripts/with-load-test-stack.sh` builds the production image (unless `BUILD_IMAGE=0`), starts the project and waits until it is healthy, prepares the database, runs the given command with `API_HOST=localhost` and `API_PORT=$LOAD_TEST_APP_PORT`, and always removes the project with its volumes, also when the command fails. When the command fails (a crossed K6 threshold, a failed Schemathesis check), it prints a line with the exit status and the logs of the project, the service's included, to standard error before it removes the project, and exits with the status of the command. It exits with status 2 and prints the logs when the environment does not become healthy.

To test a service that already runs elsewhere, call the runners directly with `API_HOST` and `API_PORT` set; no environment is started then.

## The AWS runner

`make aws-load-tests` runs the load tests on a temporary EC2 instance and `make aws-load-tests-cleanup` removes everything it created. Use it to measure on hardware that is not your own. The host needs Docker and git only: the AWS CLI runs from a pinned image, the run id comes from `/dev/urandom`, and the policy files are rendered with `sed`.

```sh
make aws-load-tests region=eu-west-1 instance_type=c6i.xlarge load_target=smoke-load-tests
make aws-load-tests-cleanup
```

Parameters (all optional): `region`, `ami`, `instance_type`, `instance_tag`, `role`, `branch`, `repo_url`, `security_group`, `load_target`. Defaults: region `us-east-1`; instance type `c6i.xlarge` (4 vCPU, 8 GiB; a cold release build of the image takes about 5 minutes, which a `t2.micro` cannot do); the AMI is Ubuntu 24.04, resolved for the chosen region from the public SSM parameter `/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id`; the repository is `repo_url` (an http or https URL; credentials are removed) or else the `origin` remote of the checkout, converted to HTTPS (a remote that is a local path is refused with exit status 2: give `repo_url=https://…`); the branch is the checked-out branch, which must be pushed; the load target is `smoke-load-tests`.

### Credentials

The runner reads the AWS credentials from the environment of the host and never from a file of the repository:

| Variable | Meaning |
| --- | --- |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | the access key of a user or role allowed to manage the resources listed below |
| `AWS_SESSION_TOKEN` | only with temporary credentials |
| `AWS_REGION` | the region, when the parameter `region` (option `-r`) is not given |

The region is taken from the `region` Make parameter (option `-r`) first, then from the `AWS_REGION` variable of the caller's environment, then `us-east-1`; a value in `.env` is not read for it. The cleanup uses the region recorded in `tests/Load/aws-run.env`, whatever the parameter or the environment say.

Without them (and without local mode) the script stops and names the variables. Export them in the shell, or let a profile tool export them; do not put them in `.env`. The identity needs permissions for EC2 (run and terminate instances, security groups), S3 (bucket, objects, bucket policy), IAM (role, instance profile, managed policy) and the SSM parameter read; use a sandbox account.

### What it does

1. Creates a security group, an S3 bucket, a role with a bucket policy, a managed policy rendered from `s3-access-policy.json`, and an instance profile. Their names carry a run id of 8 hexadecimal characters and are written to `tests/Load/aws-run.env`, which `make aws-load-tests-cleanup` reads. IAM changes need time to propagate: the script retries up to 53 times, 5 seconds apart.
2. Starts the instance with a 30 GB root volume and the shutdown behaviour `terminate`. On the instance, `user-data.sh` installs Docker, git, make and the AWS CLI from Ubuntu packages and snap, clones the repository and branch, runs `make <load_target>`, and in an exit trap uploads `tests/Load/results/` and the cloud-init log, writes `DONE` or `FAILED` to the bucket and shuts the instance down, so it terminates on success and on failure.
3. Waits for `<run-id>/DONE` or `<run-id>/FAILED`, polling every 30 seconds for at most 45 minutes (`wait=false` skips the wait), downloads the results to `tests/Load/results/aws/<run-id>/`, prints `Launched instance: <id>` and `You can access the S3 bucket here: <console URL>`, and exits with status 1 on `FAILED` or on timeout.

Run `make aws-load-tests-cleanup` afterwards, also after a failure or a timeout. It skips resources that no longer exist and removes `aws-run.env`.

### Costs

A smoke run keeps one `c6i.xlarge` instance for the image build (about 5 minutes), the environment start and the profiles, in all roughly 15 minutes of instance time, plus a 30 GB volume and a few megabytes in S3. At the on-demand price of that instance type, which is of the order of 0.15 to 0.20 US dollars per hour in `us-east-1` and differs by region, a run costs a few cents. A run whose `FAILED` marker or timeout leaves the instance up costs by the hour until it is terminated: check the console after a timeout. Prices change; look up the current price of the instance type in your region before you run `average`, `stress` or `spike` profiles for a long time. The security group, bucket and role cost next to nothing, but the cleanup target removes them so that nothing is left behind.

### What is verified

The AWS flow is verified only against the LocalStack dry run: with `LOCAL_MODE_ENV=true` every call goes to the LocalStack container on `LOCALSTACK_PORT` with the placeholder credentials `test`, the AMI is a fixed placeholder, and the wait is skipped because the emulator does not execute user data. The Bats suite asserts the two output markers and a clean `make aws-load-tests-cleanup` in that mode. Nothing in CI starts a real instance. The first real run is yours: expect to adjust the permissions of the identity, the instance type or the region, and report what you had to change.
