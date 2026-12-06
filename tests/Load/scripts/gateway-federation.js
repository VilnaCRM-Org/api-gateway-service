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

const scenarioName = 'gateway-federation';
const utils = new Utils();
const environment = gatewayEnvironment(utils);
const federationHost = utils.getEnv('GATEWAY_FEDERATION_HOST') ?? 'federation.load.test';
const federationPath = utils.getEnv('GATEWAY_FEDERATION_PATH') ?? '/graphql';
const docsHost = utils.getEnv('GATEWAY_DOCS_HOST') ?? 'localhost';
const docsPath = utils.getEnv('GATEWAY_DOCS_PATH') ?? '/api/docs/openapi.json';

// The merged document has its own budget on the smoke profile (`document.smoke.threshold`): the document is prebuilt
// and precompressed, so no request builds it.
const documentBudget = loadEndpointConfig(utils, scenarioName).endpoint.document?.smoke?.threshold;
const documentThresholds = documentBudget
  ? { 'http_req_duration{test_type:smoke,kind:document}': [`p(99)<${documentBudget}`] }
  : {};

export const options = buildOptions(
  utils,
  scenarioName,
  [
    { exec: 'federated', share: 0.9 },
    { exec: 'document', share: 0.1 },
  ],
  documentThresholds
);

// A selection over both subgraphs goes through the router; the second operation is answered by the stub alone.
const CROSS_SUBGRAPH = 'query Owners { projects { id name ownerRole { name } } }';
const STUB_ONLY = 'query Names { projects { id name } }';
// One round of the federated mix is 10 iterations.
const MIX = [...Array(7).fill(CROSS_SUBGRAPH), ...Array(3).fill(STUB_ONLY)];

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

export function federated() {
  const query = MIX[exec.scenario.iterationInTest % MIX.length];
  const response = http.post(
    `${environment.gatewayUrl}${federationPath}`,
    JSON.stringify({ query }),
    {
      headers: bearer(environment.accessToken, {
        'Content-Type': 'application/json',
        Host: federationHost,
      }),
      tags: {
        kind: 'budgeted',
        route: query === CROSS_SUBGRAPH ? 'federated' : 'federated-bypass',
      },
    }
  );
  verify(response, 'federated answer carries the projects without errors', res =>
    projectsAnswered(res, query === CROSS_SUBGRAPH)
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
