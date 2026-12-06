import crypto from 'k6/crypto';
import exec from 'k6/execution';
import http from 'k6/http';

import {
  bearer,
  buildOptions,
  gatewayEnvironment,
  loadEndpointConfig,
  verify,
} from '../utils/gatewayLoad.js';
import Utils from '../utils/utils.js';

// The federated endpoint and the merged OpenAPI document under load (Story 6.2 of issue #27): a federated GraphQL
// route that the gateway serves through its router sidecar (and, for an operation that one subgraph answers alone,
// through the router bypass), and the prebuilt merged document of a docs host. Open model like `gateway-proxy`: every
// profile is a constant-arrival-rate executor and a dropped iteration fails the run. The federated route and the
// docs host are virtual hosts of the one public listener: the scenario addresses them with the Host header.
//
// The federated requests are split into variants (Story 9.4), each tagged `variant` so that the summary reports its
// p50 (`med`) and p99: `router`, a query over both subgraphs, which only the router answers; `stub-bypass`, a query
// the stub answers alone, sent to the gateway with the router bypass; `stub-router`, the same query sent to a second
// gateway without the bypass (GATEWAY_NOBYPASS_URL; the variant is left out when it is unset), so the p99 difference
// of the two is the cost of the router hop; and `trusted-document`, the persisted-query hash of a registered trusted
// document over both subgraphs. tests/Load/execute-load-test.sh checks that difference against the router-hop budget
// (`routerHop.smoke.threshold` in config.json.dist).

const scenarioName = 'gateway-federation';
const utils = new Utils();
const environment = gatewayEnvironment(utils);
const federationHost = utils.getEnv('GATEWAY_FEDERATION_HOST') ?? 'federation.load.test';
const federationPath = utils.getEnv('GATEWAY_FEDERATION_PATH') ?? '/graphql';
const docsHost = utils.getEnv('GATEWAY_DOCS_HOST') ?? 'localhost';
const docsPath = utils.getEnv('GATEWAY_DOCS_PATH') ?? '/api/docs/openapi.json';
const noBypassUrl = utils.getEnv('GATEWAY_NOBYPASS_URL');
const endpoint = loadEndpointConfig(utils, scenarioName).endpoint;

// A selection over both subgraphs goes through the router; the second operation is answered by the stub alone.
const CROSS_SUBGRAPH = 'query Owners { projects { id name ownerRole { name } } }';
const STUB_ONLY = 'query Names { projects { id name } }';
// The trusted document that scripts/ci/gateway-load-seed.sh registers under the sha256 of exactly these bytes.
const TRUSTED_DOCUMENT = open('../fixtures/gateway-federation-trusted-document.graphql');
const TRUSTED_HASH = crypto.sha256(TRUSTED_DOCUMENT, 'hex');

const VARIANTS = {
  router: { url: environment.gatewayUrl, body: { query: CROSS_SUBGRAPH }, needsOwner: true },
  'stub-bypass': { url: environment.gatewayUrl, body: { query: STUB_ONLY }, needsOwner: false },
  'stub-router': { url: noBypassUrl, body: { query: STUB_ONLY }, needsOwner: false },
  'trusted-document': {
    url: environment.gatewayUrl,
    body: { extensions: { persistedQuery: { version: 1, sha256Hash: TRUSTED_HASH } } },
    needsOwner: true,
  },
};

// One round of the federated mix. The two stub-only variants alternate in their order, so that neither always
// follows the other.
const MIX = [
  'router',
  'stub-bypass',
  'stub-router',
  'trusted-document',
  'router',
  'stub-router',
  'stub-bypass',
  'trusted-document',
  'router',
].filter(variant => noBypassUrl || variant !== 'stub-router');

const PROFILES = ['smoke', 'average', 'stress', 'spike'];

// Each variant is held to the budget of its profile on its own, so the summary reports p50 and p99 per variant (the
// existing `kind:budgeted` threshold over all federated requests stays as it is). The merged document has its own
// budget on the smoke profile (`document.smoke.threshold`): the document is prebuilt and precompressed, so no request
// builds it.
function scenarioThresholds() {
  const thresholds = {};
  const documentBudget = endpoint.document?.smoke?.threshold;
  if (documentBudget) {
    thresholds['http_req_duration{test_type:smoke,kind:document}'] = [`p(99)<${documentBudget}`];
  }
  PROFILES.filter(profile => utils.getCLIVariable(`run_${profile}`) !== 'false').forEach(
    profile => {
      new Set(MIX).forEach(variant => {
        thresholds[`http_req_duration{test_type:${profile},variant:${variant}}`] = [
          `p(99)<${endpoint[profile].threshold}`,
        ];
      });
    }
  );
  return thresholds;
}

export const options = buildOptions(
  utils,
  scenarioName,
  [
    { exec: 'federated', share: 0.9 },
    { exec: 'document', share: 0.1 },
  ],
  scenarioThresholds()
);

function projectsAnswered(response, needsOwner) {
  if (response.status !== 200) {
    return false;
  }
  const body = response.json();
  const projects = body?.data?.projects;
  return (
    !body.errors &&
    Array.isArray(projects) &&
    projects.length > 0 &&
    (!needsOwner || projects.every(project => typeof project.ownerRole?.name === 'string'))
  );
}

function send(variant, tags) {
  const { url, body } = VARIANTS[variant];
  return http.post(`${url}${federationPath}`, JSON.stringify(body), {
    headers: bearer(environment.accessToken, {
      'Content-Type': 'application/json',
      Host: federationHost,
    }),
    tags,
  });
}

// Warm-up before the measured profiles: every variant opens its connections (k6 to the gateways, the gateway to the
// router or to the stub, the router to the subgraphs) here, so that a connection set-up is not the p99 of a variant.
// A variant that does not answer stops the run with its status, for example a trusted document the seed did not
// register (400 `persisted_query_not_found`).
export function setup() {
  new Set(MIX).forEach(variant => {
    for (let attempt = 0; attempt < 10; attempt += 1) {
      const response = send(variant, { kind: 'warm-up', variant });
      if (!projectsAnswered(response, VARIANTS[variant].needsOwner)) {
        throw new Error(`variant ${variant} answered ${response.status}: ${response.body}`);
      }
    }
  });
}

export function federated() {
  const variant = MIX[exec.scenario.iterationInTest % MIX.length];
  const response = send(variant, { kind: 'budgeted', variant });
  verify(response, 'federated answer carries the projects without errors', res =>
    projectsAnswered(res, VARIANTS[variant].needsOwner)
  );
}

export function document() {
  const response = http.get(`${environment.gatewayUrl}${docsPath}`, {
    headers: { Host: docsHost, 'Accept-Encoding': 'gzip' },
    tags: { kind: 'document', route: 'merged-document' },
  });
  verify(
    response,
    'merged document is served (status 200, OpenAPI 3.1)',
    res => res.status === 200 && String(res.json('openapi')).startsWith('3.1')
  );
}
