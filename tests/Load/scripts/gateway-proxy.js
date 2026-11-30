import exec from 'k6/execution';
import http from 'k6/http';
import ws from 'k6/ws';

import { bearer, buildOptions, gatewayEnvironment, verify } from '../utils/gatewayLoad.js';
import Utils from '../utils/utils.js';

// The data plane under load (Story 16.6): proxied REST and GraphQL traffic with document-cache hits and
// misses, anonymous and rate-limited routes, a revocation probe, and WebSocket and SSE streams that reconnect
// after the gateway closed them with 1001. Open model: every profile is a constant-arrival-rate executor and a
// dropped iteration fails the run. The thresholds are targets; Story 16.7 gates latency and capacity.

const scenarioName = 'gateway-proxy';
const utils = new Utils();
const environment = gatewayEnvironment(utils);

export const options = buildOptions(utils, scenarioName, [
  { exec: 'proxy', share: 0.9 },
  // A held stream lasts up to six seconds at two iterations a second: sixteen users cover those in flight.
  { exec: 'streams', share: 0.1, minVus: 16 },
]);

// One round of the proxied mix is 20 iterations: the weights below are the shares of a round.
const MIX = [
  ...Array(6).fill('rest'),
  ...Array(5).fill('graphqlHit'),
  ...Array(3).fill('graphqlMiss'),
  ...Array(3).fill('anonymous'),
  ...Array(2).fill('rateLimited'),
  'revocation',
];

// The gateway authorizes the coordinates that a document selects and refuses one that selects none (`{ __typename }`),
// so both documents select `Query.items`, a field of the schema that the smoke environment's stub service declares.
const GRAPHQL_HIT_DOCUMENT = 'query CacheHit { items }';
const STREAM_HOLD_SECONDS = 12;

function budgeted(kind) {
  return { tags: { kind: 'budgeted', route: kind } };
}

function rest() {
  const response = http.get(`${environment.gatewayUrl}${environment.restPath}`, {
    headers: bearer(environment.accessToken),
    ...budgeted('rest'),
  });
  verify(response, 'rest is proxied (status 200)', res => res.status === 200);
}

function graphql(document, label) {
  const response = http.post(
    `${environment.gatewayUrl}${environment.graphqlPath}`,
    JSON.stringify({ query: document }),
    {
      headers: bearer(environment.accessToken, { 'Content-Type': 'application/json' }),
      ...budgeted(label),
    }
  );
  verify(response, `${label} is answered (status 200)`, res => res.status === 200);
}

function graphqlHit() {
  graphql(GRAPHQL_HIT_DOCUMENT, 'graphql cache hit');
}

function graphqlMiss() {
  // A document text that no earlier iteration sent: its alias is unique to the virtual user and iteration.
  graphql(`query CacheMiss { miss_${__VU}_${__ITER}: items }`, 'graphql cache miss');
}

function anonymous() {
  const response = http.get(
    `${environment.gatewayUrl}${environment.anonymousPath}`,
    budgeted('anonymous')
  );
  verify(response, 'anonymous route needs no token (status 200)', res => res.status === 200);
}

function rateLimited() {
  const response = http.get(`${environment.gatewayUrl}${environment.rateLimitedPath}`, {
    headers: bearer(environment.accessToken),
    ...budgeted('rate-limited'),
  });
  verify(
    response,
    'rate-limited route answers 200 or 429 with Retry-After',
    res => res.status === 200 || (res.status === 429 && res.headers['Retry-After'] !== undefined)
  );
}

function revocation() {
  if (!environment.revokedToken) {
    return;
  }
  const response = http.get(`${environment.gatewayUrl}${environment.restPath}`, {
    headers: bearer(environment.revokedToken),
    ...budgeted('revocation'),
  });
  verify(
    response,
    'revoked token is refused (status 401 with WWW-Authenticate)',
    res => res.status === 401 && res.headers['Www-Authenticate'] !== undefined
  );
}

const HANDLERS = { rest, graphqlHit, graphqlMiss, anonymous, rateLimited, revocation };

export function proxy() {
  // The iteration number of the scenario, not of the virtual user: with many preallocated users each one runs few
  // iterations, and a per-user counter would send every request through the first entry of the mix.
  HANDLERS[MIX[exec.scenario.iterationInTest % MIX.length]]();
}

/**
 * Opens a WebSocket and holds it. With `expectClose` it waits for the close of the gateway, which the smoke
 * environment provokes through `STREAM_IDLE_TIMEOUT` (1001); otherwise it closes the socket after a moment.
 *
 * @returns {{status: number, closeCode: number|undefined}}
 */
function holdWebSocket(expectClose) {
  let closeCode;
  const response = ws.connect(
    `${environment.gatewayWsUrl}${environment.wsPath}`,
    { headers: bearer(environment.accessToken), tags: { kind: 'stream' } },
    socket => {
      socket.on('close', code => {
        closeCode = code;
      });
      socket.setTimeout(() => socket.close(), expectClose ? STREAM_HOLD_SECONDS * 1000 : 500);
    }
  );
  return { status: response.status, closeCode };
}

function holdSse(expectClose) {
  const response = http.get(`${environment.gatewayUrl}${environment.ssePath}`, {
    headers: bearer(environment.accessToken, { Accept: 'text/event-stream' }),
    timeout: expectClose ? `${STREAM_HOLD_SECONDS}s` : '1s',
    tags: { kind: 'stream' },
  });
  // A stream that the gateway did not end is cut by the client timeout (k6 error code 1050).
  return response.status === 200 || (!expectClose && response.error_code === 1050);
}

export function streams() {
  const expectClose = environment.expectStreamClose;

  const first = holdWebSocket(expectClose);
  verify(first, 'websocket upgrade succeeds (status 101)', res => res.status === 101);
  if (expectClose) {
    verify(first, 'websocket is closed with 1001', res => res.closeCode === 1001);
    const second = holdWebSocket(false);
    verify(second, 'websocket reconnects after 1001 (status 101)', res => res.status === 101);
  }

  const sseOpened = holdSse(expectClose);
  verify(sseOpened, 'sse stream opens (status 200)', opened => opened === true);
  if (expectClose) {
    verify(holdSse(false), 'sse stream reconnects after its end', opened => opened === true);
  }
}
