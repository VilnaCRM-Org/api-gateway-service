#!/usr/bin/env bash
# Seed the routes that the deployed verification calls (Story 16.14, T16.14.2) through the management API.
#
# Usage: scripts/verify/seed.sh
# Runs scripts/verify/guard.sh first, so it writes to the test environment only, and to the host VERIFY_HOST only. It
# creates, or finds when an earlier run created them,
#   - the rate policy `verify-limited`: one request per minute per subject;
#   - the upstream `verify-stub` (the stub of scripts/ci/gateway-load-stub.py) of the catalogue service `verify`;
#   - the OpenAPI document and the GraphQL schema of that service, activated;
#   - the role `verify-reader` with the wildcard grants of the service, assigned to the service principal
#     `verify-reader`; the principal `verify-stranger` gets nothing;
# and then replaces the route set of VERIFY_HOST, so a second run changes nothing.
# Reads VERIFY_IAM_URL, VERIFY_HOST, VERIFY_DOMAIN, VERIFY_ADMIN_TOKEN_FILE (a file with the bearer token of a principal
# that may write these entries), VERIFY_STUB_NAMESPACE (default api-gateway-test) and VERIFY_STUB_PORT (default 8080).
# Exit status: 0; 1 a call was refused (its answer is printed); 2 refused by the guard, usage or tool error.
set -euo pipefail

fail() { echo "seed.sh: $1" >&2; exit "${2:-1}"; }
for tool in curl jq; do command -v "$tool" >/dev/null || fail "$tool is required" 2; done
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
[ -r "${VERIFY_ADMIN_TOKEN_FILE:-}" ] || fail "VERIFY_ADMIN_TOKEN_FILE does not name a readable file" 2
"$here/guard.sh" || exit 2

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
run="verify-$(date -u +%Y%m%dT%H%M%S)-$$"

# send <method> <path> <body> [curl option...]: prints the status; the body is in $workdir/body.
send() {
  local method="$1" path="$2" data=()
  [ -z "$3" ] || data=(--header 'Content-Type: application/json' --data "$3")
  shift 3
  (umask 077; printf 'Authorization: Bearer %s\n' "$(cat "$VERIFY_ADMIN_TOKEN_FILE")" >"$workdir/authorization")
  curl --silent --show-error --max-time 60 --request "$method" --header "@${workdir}/authorization" "${data[@]}" "$@" \
    --dump-header "$workdir/headers" --output "$workdir/body" --write-out '%{http_code}' "${VERIFY_IAM_URL}${path}"
}

# call <method> <path> <body> [curl option...]: like send, for an answer that must be 2xx.
call() {
  local status
  status="$(send "$@")" || fail "$1 $2 got no answer"
  [[ "$status" == 2?? ]] || fail "$1 $2 answered ${status}: $(head -c 2000 "$workdir/body")"
}

# find_id <collection> <name>: the id of the entry of that name, read page by page.
find_id() {
  local after="" id
  while true; do
    call GET "/api/$1?limit=100${after:+&after=${after}}" ""
    id="$(jq -r --arg name "$2" '[.items[] | select(.name == $name) | .id][0] // empty' "$workdir/body")"
    [ -z "$id" ] || { printf '%s' "$id"; return 0; }
    after="$(jq -r '.nextCursor // empty | @uri' "$workdir/body")"
    [ -n "$after" ] || fail "$1 holds no entry $2, although its creation was a conflict"
  done
}

# ensure <collection> <name> <body>: the id of the entry, created or found.
ensure() {
  local status
  status="$(send POST "/api/$1" "$3" --header "Idempotency-Key: ${run}-$1")" || fail "POST /api/$1 got no answer"
  case "$status" in
    2??) jq -r .id "$workdir/body" ;;
    409) find_id "$1" "$2" ;;
    *) fail "POST /api/$1 answered ${status}: $(head -c 2000 "$workdir/body")" ;;
  esac
}

policy_id="$(ensure rate-policies verify-limited \
  '{"name":"verify-limited","key":"subject","limit":1,"periodMs":60000,"burst":0,"fallback":"full"}')"
upstream_id="$(ensure upstreams verify-stub "$(jq -nc --arg namespace "${VERIFY_STUB_NAMESPACE:-api-gateway-test}" \
  --argjson port "${VERIFY_STUB_PORT:-8080}" '{name: "verify-stub", namespace: $namespace, service: "verify-stub",
    catalogService: "verify", port: $port, protocol: "http1"}')")"

# activate <collection> <body>: uploads a specification, which is idempotent for the same text, and activates it.
activate() {
  local id
  call POST "/api/$1" "$2"
  id="$(jq -r .id "$workdir/body")"
  call POST "/api/$1/${id}/permissions" '{}' --header "Idempotency-Key: ${run}-$1-activation"
}
activate openapi-specs "$(jq -nc '{service: "verify", document: ({openapi: "3.1.0", info: {title: "Verify stub",
  version: "1"}, paths: (["/v1/items", "/v1/limited", "/stream/sse", "/stream/heartbeat"] | map({key: ., value: {get: {responses:
  {"200": {description: "ok"}}}}}) | from_entries)} | tojson)}')"
activate graphql-specs '{"service":"verify","sdl":"type Query { items: [String!]! }"}'

role_id="$(ensure roles verify-reader '{"name":"verify-reader","description":"Reader of the deployed verification."}')"
call GET "/api/roles/${role_id}/permissions" ""
if ! jq -e '[.. | .key? // empty] | contains(["rest:verify:*", "gql:verify:*"])' "$workdir/body" >/dev/null; then
  etag="$(sed -n 's/^[Ee][Tt][Aa][Gg]: *//p' "$workdir/headers" | tr -d '\r\n')"
  call PUT "/api/roles/${role_id}/permissions" '{"keys":["rest:verify:*","gql:verify:*"]}' \
    --header "If-Match: ${etag}" --header "Idempotency-Key: ${run}-permissions"
fi
status="$(send POST /api/user-roles "$(jq -nc --arg role "$role_id" '{subject: {kind: "service", id: "verify-reader"},
  roleId: $role, scope: {kind: "global"}}')" --header "Idempotency-Key: ${run}-assignment")" || fail "POST /api/user-roles got no answer"
[[ "$status" == 2?? || "$status" == 409 ]] || fail "POST /api/user-roles answered ${status}: $(head -c 2000 "$workdir/body")"

# The declared set, checked by the guard before it is sent.
jq -n --arg host "$VERIFY_HOST" --arg upstream "$upstream_id" --arg policy "$policy_id" '
  def route(method; path; extra): {methods: [method], pathPattern: path, service: "verify", upstreamId: $upstream} + extra;
  {host: $host, routes: [route("GET"; "/v1/items"; {}), route("POST"; "/graphql"; {graphql: true}),
    route("GET"; "/v1/limited"; {ratePolicyIds: [$policy]}), route("GET"; "/stream/sse"; {streaming: true}),
    route("GET"; "/stream/heartbeat"; {streaming: true})]}' >"$workdir/routes.json"
"$here/guard.sh" "$workdir/routes.json" || exit 2
call GET "/api/route-configurations/${VERIFY_HOST}" ""
etag="$(sed -n 's/^[Ee][Tt][Aa][Gg]: *//p' "$workdir/headers" | tr -d '\r\n')"
call PUT "/api/route-configurations/${VERIFY_HOST}" "$(jq -c '{routes}' "$workdir/routes.json")" --header "If-Match: ${etag}"
echo "seed.sh: seeded the routes of ${VERIFY_HOST}"
