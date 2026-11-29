import { check } from 'k6';

/** @typedef {import('./utils.js').default} Utils */

/**
 * Shared helpers of the gateway scenarios (`gateway-proxy`, `iam-management`).
 *
 * Every profile of these scenarios is an open model: a `constant-arrival-rate` executor, so that a service
 * that slows down shows as `dropped_iterations` and not as a quieter test. The thresholds are TARGETS, not
 * capacity gates: latency and capacity are gated by the benchmark runs of Story 16.7.
 */

const PROFILES = ['smoke', 'average', 'stress', 'spike'];

/**
 * Reads the settings of one scenario from `config.json` (the local override) or from `config.json.dist`.
 * A local `config.json` that does not name the scenario falls back to the distributed file, so that a file
 * written for another scenario never breaks this one.
 *
 * @param {Utils} utils
 * @param {string} name the scenario name, a key of `endpoints`
 * @returns {object}
 */
export function loadEndpointConfig(utils, name) {
  const local = utils.getConfig();
  if (local.endpoints?.[name]) {
    return { delay: local.delayBetweenScenarios ?? 0, endpoint: local.endpoints[name] };
  }
  const distributed = JSON.parse(open('../config.json.dist'));
  return { delay: distributed.delayBetweenScenarios ?? 0, endpoint: distributed.endpoints[name] };
}

/**
 * Builds the k6 options of a scenario: for each selected profile one executor per entry of `workloads`
 * (a function name, the share of the profile's rate it receives and, optionally, `minVus`, the least number of
 * preallocated virtual users: a workload whose iterations last seconds, such as a held stream, needs one per
 * iteration in flight or k6 drops iterations while it starts virtual users), the thresholds of the profile and the
 * threshold of 0 for `dropped_iterations`.
 *
 * @param {Utils} utils
 * @param {string} name the scenario name
 * @param {Array<{exec: string, share: number, minVus?: number}>} workloads
 * @param {object} extraThresholds thresholds that belong to the scenario, not to a profile
 * @returns {object} the k6 `options`
 */
export function buildOptions(utils, name, workloads, extraThresholds = {}) {
  const { delay, endpoint } = loadEndpointConfig(utils, name);
  const scenarios = {};
  const thresholds = { dropped_iterations: ['count==0'], ...extraThresholds };
  let startTime = 0;

  PROFILES.filter(profile => utils.getCLIVariable(`run_${profile}`) !== 'false').forEach(
    profile => {
      const config = endpoint[profile];
      if (typeof config.threshold !== 'number' || config.threshold <= 0) {
        throw new Error('Invalid threshold value');
      }
      workloads.forEach(({ exec, share, minVus = 1 }) => {
        scenarios[`${profile}_${exec}`] = {
          executor: 'constant-arrival-rate',
          exec,
          rate: Math.max(1, Math.round(config.rps * share)),
          timeUnit: '1s',
          duration: `${config.duration}s`,
          preAllocatedVUs: Math.max(minVus, Math.round(config.vus * share)),
          maxVUs: Math.max(minVus, config.maxVus ?? config.vus * 4),
          startTime: `${startTime}s`,
          tags: { test_type: profile },
        };
      });
      thresholds[`checks{test_type:${profile}}`] = ['rate>0.99'];
      thresholds[`http_req_duration{test_type:${profile},kind:budgeted}`] = [
        `p(99)<${config.threshold}`,
      ];
      startTime += config.duration + delay;
    }
  );

  return { setupTimeout: '60s', teardownTimeout: '60s', scenarios, thresholds };
}

/**
 * The environment of the gateway scenarios; every value has a default that matches the isolated environment.
 *
 * @param {Utils} utils
 * @returns {object}
 */
export function gatewayEnvironment(utils) {
  const host = utils.getEnv('API_HOST') ?? 'localhost';
  const gatewayUrl = utils.getEnv('GATEWAY_URL') ?? `http://${host}:8443`;
  return {
    gatewayUrl,
    gatewayWsUrl: utils.getEnv('GATEWAY_WS_URL') ?? gatewayUrl.replace(/^http/, 'ws'),
    accessToken: utils.getEnv('GATEWAY_ACCESS_TOKEN'),
    revokedToken: utils.getEnv('GATEWAY_REVOKED_TOKEN'),
    restPath: utils.getEnv('GATEWAY_REST_PATH') ?? '/v1/items',
    graphqlPath: utils.getEnv('GATEWAY_GRAPHQL_PATH') ?? '/graphql',
    anonymousPath: utils.getEnv('GATEWAY_ANONYMOUS_PATH') ?? '/public/status',
    rateLimitedPath: utils.getEnv('GATEWAY_RATE_LIMITED_PATH') ?? '/v1/limited',
    wsPath: utils.getEnv('GATEWAY_WS_PATH') ?? '/stream/ws',
    ssePath: utils.getEnv('GATEWAY_SSE_PATH') ?? '/stream/sse',
    expectStreamClose: utils.getEnv('GATEWAY_EXPECT_1001') === 'true',
  };
}

/**
 * Bearer header of a token, or no header at all for an undefined token.
 *
 * @param {string|undefined} token
 * @param {object} headers more headers
 * @returns {object}
 */
export function bearer(token, headers = {}) {
  return token ? { ...headers, Authorization: `Bearer ${token}` } : headers;
}

/**
 * Runs one named check against a value; the name is the label that the k6 summary shows.
 *
 * @param {*} value
 * @param {string} label
 * @param {(value: *) => boolean} predicate
 * @returns {boolean}
 */
export function verify(value, label, predicate) {
  return check(value, { [label]: predicate });
}
