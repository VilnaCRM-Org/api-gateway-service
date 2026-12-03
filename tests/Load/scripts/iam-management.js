import http from 'k6/http';
import { sleep } from 'k6';

import { bearer, buildOptions, verify } from '../utils/gatewayLoad.js';
import Utils from '../utils/utils.js';

// The management API of iam-control under load (Story 16.6): administrative writes in both write modes
// (`Prefer: wait=published` and `Prefer: wait=propagated`), reads, and a flood of requests that are refused
// with 403 while the latency of the writes is measured. Open model: constant-arrival-rate with a threshold of 0
// on `dropped_iterations`. The write latency threshold is a target, not a capacity gate (Story 16.7).
//
// Every administrative write carries the tag `kind:budgeted`, so that the p(99) budget of its profile
// (`threshold` of `iam-management` in `config.json.dist`, applied by `buildOptions` to
// `http_req_duration{test_type:<profile>,kind:budgeted}`) fails the run when it is breached. The tag `op:write`
// keeps the write target of the whole run and of each profile apart from the reads and the flood.

const scenarioName = 'iam-management';
const WRITE_P99_TARGET_MS = 1890;
const PROFILES = ['smoke', 'average', 'stress', 'spike'];
// The tags of every administrative write: budgeted by its profile, and a write for the write target.
const WRITE_TAGS = { kind: 'budgeted', op: 'write' };
const utils = new Utils();
const baseUrl = utils.getBaseHttpUrl();
const adminToken = utils.getEnv('IAM_ADMIN_TOKEN');
const refusedToken = utils.getEnv('IAM_NO_RIGHTS_TOKEN');

// The write latency target for the whole run and for each profile, so that the summary reports the write p(99) of
// every profile (the management iterations of a profile run in the scenario `<profile>_management`).
function writeLatencyThresholds() {
  const target = [`p(99)<${WRITE_P99_TARGET_MS}`];
  const thresholds = { 'http_req_duration{op:write}': target };
  PROFILES.forEach(profile => {
    thresholds[`http_req_duration{scenario:${profile}_management,op:write}`] = target;
  });
  return thresholds;
}

export const options = buildOptions(
  utils,
  scenarioName,
  [
    { exec: 'management', share: 0.4 },
    { exec: 'flood', share: 0.6 },
  ],
  writeLatencyThresholds()
);

function writeHeaders(extra = {}) {
  return bearer(adminToken, { 'Content-Type': 'application/json', ...extra });
}

// The management API commits a write only while the stored state its guard verdict read still holds: the
// administrator's own assignments, the grants of its roles and the catalogue epoch. Writes of other roles in between
// do not conflict, so the writers of this scenario side by side commit without 409. A 409 means that the
// administrator's own rights changed meanwhile; the client repeats the request, and as the version of the role is
// unchanged the same If-Match holds.
const MAX_CONFLICT_RETRIES = 8;
const CONFLICT_BACKOFF_SECONDS = 0.05;

function permissionsWrite(roleId, version, mode) {
  let response;
  for (let attempt = 0; attempt <= MAX_CONFLICT_RETRIES; attempt += 1) {
    response = http.put(`${baseUrl}/roles/${roleId}/permissions`, JSON.stringify({ keys: [] }), {
      headers: writeHeaders({ 'If-Match': version, Prefer: `wait=${mode}` }),
      tags: { ...WRITE_TAGS, mode },
    });
    if (response.status !== 409) {
      break;
    }
    sleep(CONFLICT_BACKOFF_SECONDS * (attempt + 1));
  }
  return response;
}

export function management() {
  const name = `load-role-${__VU}-${__ITER}`;
  const created = http.post(
    `${baseUrl}/roles`,
    JSON.stringify({ name, description: 'load test' }),
    {
      headers: writeHeaders({ 'Idempotency-Key': `load-${name}` }),
      tags: { ...WRITE_TAGS, mode: 'create' },
    }
  );
  verify(created, 'role is created (status 201)', res => res.status === 201);
  if (created.status !== 201) {
    return;
  }
  const roleId = created.json('id');

  const published = permissionsWrite(roleId, created.headers.Etag, 'published');
  const publishedAcknowledged = verify(published, 'published write is acknowledged', res =>
    [200, 202, 204].includes(res.status)
  );
  // Without the ETag of an acknowledged write the next write could only fail its precondition (412), which would
  // count one failure twice.
  if (!publishedAcknowledged) {
    return;
  }

  const propagated = permissionsWrite(roleId, published.headers.Etag, 'propagated');
  verify(propagated, 'propagated write is acknowledged', res =>
    [200, 202, 204].includes(res.status)
  );

  const read = http.get(`${baseUrl}/roles/${roleId}`, {
    headers: bearer(adminToken),
    tags: { kind: 'read' },
  });
  verify(read, 'role is read (status 200)', res => res.status === 200);
}

export function flood() {
  const response = http.post(
    `${baseUrl}/roles`,
    JSON.stringify({ name: `refused-${__VU}-${__ITER}` }),
    {
      headers: bearer(refusedToken, { 'Content-Type': 'application/json' }),
      tags: { kind: 'flood' },
    }
  );
  verify(response, 'refused request is answered 403', res => res.status === 403);
}
