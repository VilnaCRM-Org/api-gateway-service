#!/usr/bin/env bash
# Seed the gateway smoke load tests (Story 16.6) through the IAM management API.
#
# Usage: scripts/ci/gateway-load-seed.sh
# Runs after `service iam-bootstrap --admin-service "$IAM_BOOTSTRAP_ADMIN" --iam-host iam.load.test` (the host of the
# seeded IAM routes is reserved for them, so the routes below live on another host) and before the
# gateway starts (a running gateway would pick the writes up from the state topic as well). As the administrator
# it writes what tests/Load/scripts/gateway-proxy.js calls on the stub upstream of scripts/ci/gateway-load-stub.py:
#   - the rate policy `load-limited` (one request per second per subject) for /v1/limited;
#   - the upstream `load-stub` (Service `load-stub` on port 8080 over HTTP/1.1, the catalogue service `load`);
#   - the OpenAPI document and the GraphQL schema of the service `load`, activated, so that its keys are grantable;
#   - the routes of the host `localhost`: /v1/items, /graphql, /public/status (anonymous), /v1/limited, /stream/ws
#     and /stream/sse (streaming);
#   - the role `load-reader` with the wildcard grants of the service `load`, assigned to the service principal
#     `load-reader`, the subject of GATEWAY_ACCESS_TOKEN;
#   - the federated graph of tests/Load/scripts/gateway-federation.js (Story 6.2 of issue #27), through
#     scripts/federation-seed.sh: the subgraphs `iam` and `stub` (the stub is `federation-stub`, which must be running:
#     the seed sets its owner role from inside its container), the upstreams `federation-stub` and `federation-router`
#     and the federated route `POST /graphql` of the host GATEWAY_LOAD_FEDERATION_HOST (default federation.load.test),
#     with `load-reader` also holding `iam-platform-admin` and `gql:stub:*`, so that its token may select
#     `ownerRole { name }`. The merged document of the docs host needs no seed: the docs host is `localhost`
#     (GATEWAY_DOCS_HOSTS), whose routes are the ones above;
#   - the trusted document of the variant `trusted-document` of gateway-federation.js (Story 9.4 of issue #27): the
#     bytes of tests/Load/fixtures/gateway-federation-trusted-document.graphql, registered under their sha256, the
#     persisted-query hash the scenario sends.
# Reads IAM_ADMIN_TOKEN (required), IAM_URL (default http://localhost:${APP_PORT:-8081}), GATEWAY_LOAD_HOST
# (default localhost), GATEWAY_LOAD_NAMESPACE (default local, the POD_NAMESPACE of the compose gateway),
# GATEWAY_LOAD_FEDERATION_HOST (default federation.load.test) and FEDERATION_STUB_EXEC (see scripts/federation-seed.sh,
# for a compose project other than the default one).
# Exit status: 0; 1 when a call is refused (its response is printed); 2 on a usage or tool error.
set -euo pipefail

command -v curl >/dev/null || { echo "gateway-load-seed.sh: curl is required" >&2; exit 2; }
command -v jq >/dev/null || { echo "gateway-load-seed.sh: jq is required" >&2; exit 2; }
[ -n "${IAM_ADMIN_TOKEN:-}" ] || { echo "gateway-load-seed.sh: IAM_ADMIN_TOKEN is not set" >&2; exit 2; }

iam_url="${IAM_URL:-http://localhost:${APP_PORT:-8081}}"
host="${GATEWAY_LOAD_HOST:-localhost}"
namespace="${GATEWAY_LOAD_NAMESPACE:-local}"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

# call <method> <path> <body> [extra curl args...]: prints the response body, keeps the headers in $workdir/headers.
# A status outside 200-299 prints the response to standard error and ends the script with 1.
call() {
  local method="$1" path="$2" body="$3" status response
  local data=()
  shift 3
  [ -z "$body" ] || data=(--data "$body")
  response="$(curl --silent --show-error --dump-header "$workdir/headers" \
    --request "$method" "${iam_url}${path}" \
    --header "Authorization: Bearer ${IAM_ADMIN_TOKEN}" --header 'Content-Type: application/json' \
    "$@" "${data[@]}")"
  status="$(sed -n '1s/^HTTP\/[0-9.]* \([0-9]*\).*/\1/p' "$workdir/headers")"
  if [ "${status#2}" = "$status" ]; then
    echo "gateway-load-seed.sh: ${method} ${path} answered ${status}:" >&2
    printf '%s\n' "$response" >&2
    exit 1
  fi
  printf '%s' "$response"
}

etag() { sed -n 's/^[Ee][Tt][Aa][Gg]: *//p' "$workdir/headers" | tr -d '\r\n'; }

rate_policy_id="$(call POST /api/rate-policies \
  '{"name":"load-limited","key":"subject","limit":1,"periodMs":1000,"burst":0,"fallback":"full"}' \
  --header 'Idempotency-Key: load-rate-policy' | jq -r .id)"

upstream_id="$(call POST /api/upstreams "$(jq -nc --arg namespace "$namespace" \
  '{name:"load-stub",namespace:$namespace,service:"load-stub",catalogService:"load",port:8080,protocol:"http1"}')" \
  --header 'Idempotency-Key: load-upstream' | jq -r .id)"

openapi_document='{"openapi":"3.1.0","info":{"title":"Load stub","version":"1"},"paths":{'
openapi_document+='"/v1/items":{"get":{"responses":{"200":{"description":"ok"}}}},'
openapi_document+='"/v1/limited":{"get":{"responses":{"200":{"description":"ok"}}}},'
openapi_document+='"/stream/ws":{"get":{"responses":{"101":{"description":"upgrade"}}}},'
openapi_document+='"/stream/sse":{"get":{"responses":{"200":{"description":"ok"}}}}}}'
spec_id="$(call POST /api/openapi-specs "$(jq -nc --arg document "$openapi_document" '{service:"load",document:$document}')" \
  | jq -r .id)"
call POST "/api/openapi-specs/${spec_id}/permissions" '{}' --header 'Idempotency-Key: load-openapi-activation' >/dev/null

spec_id="$(call POST /api/graphql-specs "$(jq -nc '{service:"load",sdl:"type Query { items: [String!]! }"}')" | jq -r .id)"
call POST "/api/graphql-specs/${spec_id}/permissions" '{}' --header 'Idempotency-Key: load-graphql-activation' >/dev/null

# route <method> <path> <extra JSON members>
route() {
  call POST /api/routes "$(jq -nc --arg host "$host" --arg method "$1" --arg path "$2" --arg upstream "$upstream_id" \
    --argjson extra "$3" '{host:$host,methods:[$method],pathPattern:$path,service:"load",upstreamId:$upstream} + $extra')" \
    --header "Idempotency-Key: load-route-${1}-${2//\//-}" >/dev/null
}
route GET /v1/items '{}'
route POST /graphql '{"graphql":true}'
route GET /public/status '{"anonymous":true}'
route GET /v1/limited "$(jq -nc --arg policy "$rate_policy_id" '{ratePolicyIds:[$policy]}')"
route GET /stream/ws '{"streaming":true}'
route GET /stream/sse '{"streaming":true}'

role_id="$(call POST /api/roles '{"name":"load-reader","description":"Reader of the gateway smoke load tests."}' \
  --header 'Idempotency-Key: load-role' | jq -r .id)"
role_etag="$(etag)"
call PUT "/api/roles/${role_id}/permissions" '{"keys":["rest:load:*","gql:load:*"]}' \
  --header "If-Match: ${role_etag}" --header 'Idempotency-Key: load-role-permissions' >/dev/null
call POST /api/user-roles "$(jq -nc --arg role "$role_id" \
  '{subject:{kind:"service",id:"load-reader"},roleId:$role,scope:{kind:"global"}}')" \
  --header 'Idempotency-Key: load-reader-assignment' >/dev/null

# The federated graph: the reader of the load tests is the administrator-and-stub reader of the federation seed.
# The second host is the trusted-documents-only host of that seed, unused by the load tests.
federation_host="${GATEWAY_LOAD_FEDERATION_HOST:-federation.load.test}"
IAM_URL="$iam_url" FEDERATION_SEED_HOST="$federation_host" FEDERATION_TRUSTED_SEED_HOST="trusted.${federation_host}" \
  FEDERATION_SEED_NAMESPACE="$namespace" FEDERATION_READER_SUBJECT="service:load-reader" \
  "$(dirname "$0")/../federation-seed.sh" >/dev/null

# The trusted document: 201 when it is new, 200 when it is registered already.
trusted_document="$(dirname "$0")/../../tests/Load/fixtures/gateway-federation-trusted-document.graphql"
trusted_hash="$(sha256sum <"$trusted_document" | cut -d ' ' -f 1)"
call PUT "/api/trusted-documents/${trusted_hash}" \
  "$(jq -nc --rawfile document "$trusted_document" '{document:$document,clientName:"gateway-load"}')" >/dev/null

echo "gateway-load-seed.sh: seeded the upstream load-stub and its routes on host ${host}, the federated route on host ${federation_host} and the trusted document ${trusted_hash}"
