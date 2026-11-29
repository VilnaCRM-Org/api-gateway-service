import http from 'k6/http';

import { bearer, buildOptions, verify } from '../utils/gatewayLoad.js';
import Utils from '../utils/utils.js';

// The management API of iam-control under load (Story 16.6): administrative writes in both write modes
// (`Prefer: wait=published` and `Prefer: wait=propagated`), reads, and a flood of requests that are refused
// with 403 while the latency of the writes is measured. Open model: constant-arrival-rate with a threshold of 0
// on `dropped_iterations`. The write latency threshold is a target, not a capacity gate (Story 16.7).

const scenarioName = 'iam-management';
const utils = new Utils();
const baseUrl = utils.getBaseHttpUrl();
const adminToken = utils.getEnv('IAM_ADMIN_TOKEN');
const refusedToken = utils.getEnv('IAM_NO_RIGHTS_TOKEN');

export const options = buildOptions(
  utils,
  scenarioName,
  [
    { exec: 'management', share: 0.4 },
    { exec: 'flood', share: 0.6 },
  ],
  { 'http_req_duration{kind:write}': ['p(99)<2000'] }
);

function writeHeaders(extra = {}) {
  return bearer(adminToken, { 'Content-Type': 'application/json', ...extra });
}

function permissionsWrite(roleId, version, mode) {
  return http.put(`${baseUrl}/roles/${roleId}/permissions`, JSON.stringify({ keys: [] }), {
    headers: writeHeaders({ 'If-Match': version, Prefer: `wait=${mode}` }),
    tags: { kind: 'write', mode },
  });
}

export function management() {
  const name = `load-role-${__VU}-${__ITER}`;
  const created = http.post(
    `${baseUrl}/roles`,
    JSON.stringify({ name, description: 'load test' }),
    {
      headers: writeHeaders({ 'Idempotency-Key': `load-${name}` }),
      tags: { kind: 'write', mode: 'create' },
    }
  );
  verify(created, 'role is created (status 201)', res => res.status === 201);
  if (created.status !== 201) {
    return;
  }
  const roleId = created.json('id');

  const published = permissionsWrite(roleId, created.headers.Etag, 'published');
  verify(published, 'published write is acknowledged', res => [200, 202, 204].includes(res.status));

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
