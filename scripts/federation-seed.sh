#!/usr/bin/env bash
# Seed the federated graph of the local stack (Story 5.5 of issue #27, ADR 0034) through the IAM management API.
#
# Usage: scripts/federation-seed.sh
# Runs against a running IAM control plane (`app`) once the stack of the profile `gateway` is up: `iam-gateway`, its
# router sidecar `federation-router` and the stub subgraph `federation-stub`. As the administrator it writes:
#   - the SDL of the stub subgraph (config/federation/stub-subgraph.graphql) as the GraphQL specification of the
#     service `stub`, activated, so that its fields are grantable keys;
#   - the upstream `federation-stub` of the service `stub` (the Service `federation-stub`, port 8080, without
#     `forwardCredentials`), which the gateway resolves through its endpoints file;
#   - the subgraph registrations of `iam` (IAM's own schema) and `stub`, with the routing URLs the router calls; the
#     second registration composes the supergraph of both, which the gateway writes to the router's file, and binds
#     the stub to the upstream `federation-stub` at `/graphql` (Stories 8.3 and 8.6), so that an operation the stub
#     answers alone bypasses the router;
#   - the upstream `federation-router` of the reserved service `federation`, with `forwardCredentials`, so that the
#     router passes the caller's token on to IAM, which authenticates it again;
#   - the federated route `POST /graphql` of the host FEDERATION_SEED_HOST on that upstream, and the federated route
#     `POST /graphql` of the host FEDERATION_TRUSTED_SEED_HOST flagged `trustedDocumentsOnly` (Story 7.4), which
#     accepts only registered trusted documents;
#   - the role `federation-reader` with the key `gql:stub:*`, assigned with the system role `iam-platform-admin` to
#     the subject FEDERATION_READER_SUBJECT, an administrator of the local stack that may also select the stub's
#     fields (IAM refuses an assignment to the caller itself, so it is not the subject of IAM_ADMIN_TOKEN);
#   - the owner role of the stub's canned projects: `PUT /owner-role` of the stub, sent from inside its container with
#     FEDERATION_STUB_EXEC (the stub publishes no port), points `Project.ownerRole` at the role `federation-reader`, so
#     that IAM resolves `ownerRole { name }`. The stub keeps it in memory: run the seed again after it restarts.
# Every step can run again: a write that exists already is found and kept.
# Reads IAM_ADMIN_TOKEN (required: a token of a platform administrator), IAM_URL (default
# http://localhost:${APP_PORT:-8081}), FEDERATION_SEED_HOST (default localhost), FEDERATION_TRUSTED_SEED_HOST (default
# trusted.localhost), FEDERATION_SEED_NAMESPACE (default local, the POD_NAMESPACE of the compose gateway; also the
# namespace of the upstream `federation-stub`), FEDERATION_IAM_ROUTING_URL (default http://app:8081/api/graphql),
# FEDERATION_STUB_ROUTING_URL (default http://federation-stub:8080/graphql), FEDERATION_READER_SUBJECT
# (`<user|service>:<id>`, default service:federation-admin) and FEDERATION_STUB_EXEC (the command, split at spaces, that
# runs a program in the stub's container; default `docker compose exec -T federation-stub`).
# Exit status: 0; 1 when a call is refused (its response is printed); 2 on a usage or tool error.
set -euo pipefail

command -v curl >/dev/null || { echo "federation-seed.sh: curl is required" >&2; exit 2; }
command -v jq >/dev/null || { echo "federation-seed.sh: jq is required" >&2; exit 2; }
[ -n "${IAM_ADMIN_TOKEN:-}" ] || { echo "federation-seed.sh: IAM_ADMIN_TOKEN is not set" >&2; exit 2; }

root="$(cd "$(dirname "$0")/.." && pwd)"
sdl_file="${root}/config/federation/stub-subgraph.graphql"
[ -r "$sdl_file" ] || { echo "federation-seed.sh: ${sdl_file} is not readable" >&2; exit 2; }

iam_url="${IAM_URL:-http://localhost:${APP_PORT:-8081}}"
host="${FEDERATION_SEED_HOST:-localhost}"
trusted_host="${FEDERATION_TRUSTED_SEED_HOST:-trusted.localhost}"
namespace="${FEDERATION_SEED_NAMESPACE:-local}"
iam_routing_url="${FEDERATION_IAM_ROUTING_URL:-http://app:8081/api/graphql}"
stub_routing_url="${FEDERATION_STUB_ROUTING_URL:-http://federation-stub:8080/graphql}"
read -r -a stub_exec <<<"${FEDERATION_STUB_EXEC:-docker compose exec -T federation-stub}"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

# call <method> <path> <body> [extra curl args...]: prints the response body and keeps the headers in
# $workdir/headers. A status outside 200-299 and other than ALLOW_STATUS prints the response to standard error and
# ends the script with 1.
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
  if [ "${status#2}" = "$status" ] && [ "$status" != "${ALLOW_STATUS:-}" ]; then
    echo "federation-seed.sh: ${method} ${path} answered ${status}:" >&2
    printf '%s\n' "$response" >&2
    exit 1
  fi
  printf '%s' "$response"
}

etag() { sed -n 's/^[Ee][Tt][Aa][Gg]: *//p' "$workdir/headers" | tr -d '\r\n'; }

reader="${FEDERATION_READER_SUBJECT:-service:federation-admin}"
reader_kind="${reader%%:*}"
reader_id="${reader#*:}"
case "$reader_kind" in
  user | service) ;;
  *) echo "federation-seed.sh: FEDERATION_READER_SUBJECT is not <user|service>:<id>" >&2; exit 2 ;;
esac
[ -n "$reader_id" ] && [ "$reader_id" != "$reader" ] \
  || { echo "federation-seed.sh: FEDERATION_READER_SUBJECT is not <user|service>:<id>" >&2; exit 2; }

# 1. The stub's SDL, uploaded (the same SDL again answers 200 with its version) and activated (200 when active).
spec_id="$(call POST /api/graphql-specs "$(jq -nc --rawfile sdl "$sdl_file" '{service:"stub",sdl:$sdl}')" | jq -r .id)"
call POST "/api/graphql-specs/${spec_id}/permissions" '{}' >/dev/null

# upstream_id <name> <body> <idempotency key>: the id of the upstream <name>, created from <body> when it is missing.
upstream_id() {
  local id
  id="$(call GET '/api/upstreams?limit=100' '' | jq -r --arg name "$1" '[.items[] | select(.name == $name)][0].id // empty')"
  [ -n "$id" ] || id="$(call POST /api/upstreams "$2" --header "Idempotency-Key: $3" | jq -r .id)"
  printf '%s' "$id"
}

# 2. The subgraph registrations: IAM first, then the stub, whose registration composes the supergraph of both and
#    binds it to its gateway upstream, so that an operation the stub answers alone bypasses the router.
stub_upstream_id="$(upstream_id federation-stub "$(jq -nc --arg namespace "$namespace" \
  '{name:"federation-stub",namespace:$namespace,service:"federation-stub",catalogService:"stub",port:8080,
    protocol:"http1",forwardCredentials:false}')" federation-stub-upstream)"
call PUT /api/subgraphs/iam "$(jq -nc --arg url "$iam_routing_url" '{routingUrl:$url}')" >/dev/null
call PUT /api/subgraphs/stub "$(jq -nc --arg url "$stub_routing_url" --arg upstream "$stub_upstream_id" \
  '{routingUrl:$url,upstreamId:$upstream,path:"/graphql"}')" >/dev/null

# 3. The upstream of the federated route: the gateway sends its requests to GATEWAY_ROUTER_URL, and the upstream
#    supplies the timeouts, the concurrency limit and `forwardCredentials`.
router_upstream_id="$(upstream_id federation-router "$(jq -nc --arg namespace "$namespace" \
  '{name:"federation-router",namespace:$namespace,service:"federation-router",catalogService:"federation",
    port:4000,protocol:"http1",forwardCredentials:true}')" federation-upstream)"

# 4. The federated routes POST /graphql of the host and, accepting only trusted documents, of the trusted host.
# federated_route <host> <trustedDocumentsOnly>
federated_route() {
  local route_id
  route_id="$(call GET "/api/routes?limit=100&host=${1}&service=federation" '' \
    | jq -r '[.items[] | select(.pathPattern == "/graphql")][0].id // empty')"
  [ -z "$route_id" ] || return 0
  call POST /api/routes "$(jq -nc --arg host "$1" --arg upstream "$router_upstream_id" --argjson trusted "$2" \
    '{host:$host,methods:["POST"],pathPattern:"/graphql",service:"federation",upstreamId:$upstream,graphql:true,
      federated:true,trustedDocumentsOnly:$trusted}')" \
    --header "Idempotency-Key: federation-route-${1}" >/dev/null
}
federated_route "$host" false
federated_route "$trusted_host" true

# 5. The reader: an administrator that also holds the stub's keys.
role_id="$(call GET '/api/roles?limit=100&namePrefix=federation-reader' '' \
  | jq -r '[.items[] | select(.name == "federation-reader")][0].id // empty')"
if [ -z "$role_id" ]; then
  role_id="$(call POST /api/roles \
    '{"name":"federation-reader","description":"Reader of the stub subgraph of the local federated graph."}' \
    --header 'Idempotency-Key: federation-reader-role' | jq -r .id)"
fi
call GET "/api/roles/${role_id}" '' >/dev/null
call PUT "/api/roles/${role_id}/permissions" '{"keys":["gql:stub:*"]}' --header "If-Match: $(etag)" >/dev/null
admin_role_id="$(call GET '/api/roles?limit=100&namePrefix=iam-platform-admin&kind=system' '' \
  | jq -r '[.items[] | select(.name == "iam-platform-admin")][0].id // empty')"
[ -n "$admin_role_id" ] || { echo "federation-seed.sh: the role iam-platform-admin is not bootstrapped" >&2; exit 1; }
# assign <role id>: a repeated assignment answers 409 and is kept.
assign() {
  ALLOW_STATUS=409 call POST /api/user-roles "$(jq -nc --arg kind "$reader_kind" --arg id "$reader_id" \
    --arg role "$1" '{subject:{kind:$kind,id:$id},roleId:$role,scope:{kind:"global"}}')" >/dev/null
}
assign "$admin_role_id"
assign "$role_id"

# 6. The owner role of the stub's projects, set inside the stub's container.
"${stub_exec[@]}" python -c '
import json, sys, urllib.request
request = urllib.request.Request("http://127.0.0.1:8080/owner-role", method="PUT",
    data=json.dumps({"id": sys.argv[1]}).encode(), headers={"Content-Type": "application/json"})
urllib.request.urlopen(request, timeout=5)
' "$role_id" || { echo "federation-seed.sh: the owner role of the stub could not be set" >&2; exit 1; }

echo "federation-seed.sh: seeded the subgraphs iam and stub (bound to the upstream federation-stub), the federated routes POST /graphql on the hosts ${host} and ${trusted_host} (trusted documents only) and the reader ${reader}"
