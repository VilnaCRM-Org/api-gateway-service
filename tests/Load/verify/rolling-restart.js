import http from 'k6/http';
import { Counter, Rate, Trend } from 'k6/metrics';

import { bearer } from '../utils/gatewayLoad.js';

// Steady load on a deployed gateway while its pods are replaced one after the other (Story 16.9). It starts no restart
// itself: docs/operations.md says who starts it and when. A run keeps its connections, as the edge does; a second run
// with VERIFY_FRESH_CONNECTIONS=true opens one for every request, as new clients do. This file lives beside `scripts/`,
// not in it: every file there is a load scenario of `make load-tests`.

const REQUIRED = ['VERIFY_BASE_URL', 'VERIFY_HOST', 'VERIFY_TOKEN'];

REQUIRED.filter(name => !__ENV[name]).forEach(name => {
  throw new Error(`${name} is not set`);
});

const rate = Number(__ENV.VERIFY_RATE || 50);
const duration = __ENV.VERIFY_DURATION || '6m';
// The larger of 0.5 % and twice the error ratio of a run without a restart, which the caller measures first.
const errorCeiling = Math.max(0.005, 2 * Number(__ENV.VERIFY_BASELINE_ERROR_RATIO || 0));

// Behind an edge a request that a pod dropped comes back as 502, 503 or 504. A run on a cluster without other load can ask
// for no failure at all.
const strict = __ENV.VERIFY_STRICT === 'true';

const lost = new Counter('lost_requests');
const failed = new Rate('failed_requests');
const connecting = new Trend('new_connection_ms', true);

export const options = {
  noConnectionReuse: __ENV.VERIFY_FRESH_CONNECTIONS === 'true',
  scenarios: {
    steady: {
      executor: 'constant-arrival-rate',
      rate,
      timeUnit: '1s',
      duration,
      preAllocatedVUs: rate,
      maxVUs: rate * 4,
    },
  },
  thresholds: {
    lost_requests: ['count==0'],
    failed_requests: [strict ? 'rate==0' : `rate<=${errorCeiling}`],
    // A run that could not keep its rate proves nothing.
    dropped_iterations: ['count==0'],
  },
};

// The k6 error codes of a request that never reached the gateway: DNS (11xx), dial (121x) and TLS (13xx).
function neverSent(code) {
  const family = Math.floor(code / 100);
  return family === 11 || family === 13 || Math.floor(code / 10) === 121;
}

export function setup() {
  // The counter has to exist for its threshold to be judged when nothing was lost.
  lost.add(0);
}

export default function steady() {
  const response = http.get(`${__ENV.VERIFY_BASE_URL}/v1/items`, {
    headers: bearer(__ENV.VERIFY_TOKEN, { Host: __ENV.VERIFY_HOST }),
    timeout: '10s',
  });
  failed.add(response.status !== 200);
  if (response.status === 0 && !neverSent(response.error_code)) {
    lost.add(1);
  }
  if (response.timings.connecting > 0) {
    connecting.add(response.timings.connecting);
  }
}
