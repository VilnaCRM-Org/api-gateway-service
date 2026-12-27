import http from 'k6/http';

import { bearer, verify } from '../utils/gatewayLoad.js';

// The functional smoke of a deployed gateway (Story 16.14, T16.14.2): one pass over the routes that
// scripts/verify/seed.sh registers on the verify host. It asserts behaviour, never latency, so its only threshold is
// that every check holds. The event stream is a lane of its own (deploy/verify/run.sh), because k6 reads a response to
// its end. This file lives beside `scripts/`, not in it: every file there is a load scenario of `make load-tests`.

const REQUIRED = ['VERIFY_BASE_URL', 'VERIFY_HOST', 'VERIFY_TOKEN', 'VERIFY_STRANGER_TOKEN'];

REQUIRED.filter(name => !__ENV[name]).forEach(name => {
  throw new Error(`${name} is not set`);
});

const base = __ENV.VERIFY_BASE_URL;
const hostHeader = { Host: __ENV.VERIFY_HOST };
const reader = bearer(__ENV.VERIFY_TOKEN, hostHeader);
const stranger = bearer(__ENV.VERIFY_STRANGER_TOKEN, hostHeader);

export const options = {
  vus: 1,
  iterations: 1,
  thresholds: { checks: ['rate==1'] },
};

function reasonOf(response) {
  try {
    return JSON.stringify(response.json());
  } catch {
    return '';
  }
}

function rest() {
  const url = `${base}/v1/items`;
  verify(
    http.get(url, { headers: reader }),
    'a token with the key is relayed unchanged',
    res => res.status === 200 && res.body.includes('"items"')
  );
  verify(
    http.get(url, { headers: hostHeader }),
    'no token is refused with 401',
    res => res.status === 401
  );
  verify(
    http.get(url, { headers: stranger }),
    'a token without the key is refused with 403 and a reason',
    res => res.status === 403 && reasonOf(res) !== ''
  );
}

function graphql() {
  const response = http.post(
    `${base}/graphql`,
    JSON.stringify({ query: 'query Verify { items }' }),
    {
      headers: { ...reader, 'Content-Type': 'application/json' },
    }
  );
  verify(
    response,
    'a GraphQL query is relayed',
    res => res.status === 200 && res.body.includes('"data"')
  );
}

function rateLimit() {
  // The policy admits one request a minute, and the store counts them for all pods. When one call of the store takes
  // longer than RATE_LIMIT_STORE_TIMEOUT, at any position, the pod decides it with a count of its own (ADR 0027). So
  // the store and each pod admit at most one, and with up to two pods one of four calls has to be refused. Without a
  // limit all four pass, and the check is red.
  const answers = [1, 2, 3, 4].map(() => http.get(`${base}/v1/limited`, { headers: reader }));
  verify(
    answers,
    'a call of the limited route is answered with 200 or 429 and nothing else',
    all => all.every(res => res.status === 200 || res.status === 429)
  );
  verify(
    answers.find(res => res.status === 429) || answers[3],
    'a caller above its limit is refused with 429',
    res => res.status === 429 && res.headers['Retry-After'] !== undefined
  );
}

function decision(token, id) {
  return http.post(
    `${__ENV.VERIFY_DECISION_URL}/api/access-validations`,
    JSON.stringify({
      credential: token,
      service: 'verify',
      requestId: id,
      rest: { method: 'GET', path: '/v1/items' },
    }),
    { headers: { ...bearer(__ENV.VERIFY_DECISION_TOKEN), 'Content-Type': 'application/json' } }
  );
}

function decisions() {
  verify(
    decision(__ENV.VERIFY_TOKEN, 'verify-allowed'),
    'the decision API allows the reader (allowed)',
    res => res.status === 200 && res.json('reason') === 'allowed'
  );
  verify(
    decision(__ENV.VERIFY_STRANGER_TOKEN, 'verify-denied'),
    'the decision API denies the stranger (permission_missing)',
    res => res.status === 200 && res.json('reason') === 'permission_missing'
  );
}

export default function smoke() {
  rest();
  graphql();
  rateLimit();
  // The decision listener is not published at the edge, so a run from outside the cluster has no URL for it.
  if (__ENV.VERIFY_DECISION_URL) {
    decisions();
  }
  if (__ENV.VERIFY_IAM_URL) {
    verify(
      http.get(`${__ENV.VERIFY_IAM_URL}/api/health`),
      'the control plane is healthy',
      res => res.status === 204
    );
  }
}
