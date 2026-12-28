# Shared setup of the cluster tests. They need a cluster of `scripts/ci/k3d.sh up` with the chart installed.

NAMESPACE=api-gateway-test
# shellcheck disable=SC2034 # the suites and setup_suite.bash read it
VERIFY_NAME=verify.localhost
ADMINISTRATOR=00000000-0000-4000-8000-000000000001

cluster_setup() {
  bats_load_library bats-support
  bats_load_library bats-assert
  REPO_ROOT="$(cd "${BATS_TEST_DIRNAME}/../.." && pwd)"
  cd "$REPO_ROOT" || return 1
  STATE="${K3D_STATE_DIR:-$REPO_ROOT/target/k3d}"
  export KUBECONFIG="$STATE/kubeconfig" STATE
}

k() { kubectl --namespace "$NAMESPACE" "$@"; }
token() { scripts/ci/k3d.sh token "$@"; }

# in_pod <namespace> <pod or deployment> <Python program> [argument...]: runs it in the container `client` or the stub.
in_pod() {
  local space="$1" pod="$2" program="$3"
  shift 3
  kubectl --namespace "$space" exec "$pod" -- timeout 60 python3 -c "$program" "$@"
}

# reach <namespace> <pod> <host> <port>: prints open, or closed after three seconds without an answer.
reach() {
  in_pod "$1" "$2" 'import socket, sys
try:
    socket.create_connection((sys.argv[1], int(sys.argv[2])), 3).close()
    print("open")
except OSError:
    print("closed")' "$3" "$4"
}

# request <namespace> <pod> <method> <URL> [<body> [<header>...]]: prints the status, a line break and the body.
request() {
  in_pod "$1" "$2" 'import sys, urllib.request, urllib.error
method, url, body, headers = sys.argv[1], sys.argv[2], sys.argv[3].encode() or None, sys.argv[4:]
call = urllib.request.Request(url, data=body, method=method, headers=dict(h.split(": ", 1) for h in headers))
try:
    answer = urllib.request.urlopen(call, timeout=20)
except urllib.error.HTTPError as error:
    answer = error
print(answer.status)
print(answer.read().decode())' "$3" "$4" "${5:-}" "${@:6}"
}

# iam <method> <path> [<body> [<header>...]]: a call of the administrator to iam-control from its own namespace.
iam() {
  request "$NAMESPACE" pod/probe "$1" "http://iam-control:8081${2}" "${3:-}" \
    "Authorization: Bearer $(token "$ADMINISTRATOR")" 'Content-Type: application/json' "${@:4}"
}

# public <path> <token> [<header>...]: a call through the tunnel and the edge to the published host.
public() {
  request cloudflared deployment/tunnel GET "http://traefik.edge.svc${1}" '' "Host: api.vilnacrmtest.com" \
    "Authorization: Bearer ${2}" "${@:3}"
}

# eventually <seconds> <command...>: repeats the command until it succeeds.
eventually() {
  local deadline=$((SECONDS + $1))
  shift
  until "$@"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 1
  done
}

# broker_file <path>: writes its input to a file in the pod of the broker that only its user can read. `kubectl exec`
# sometimes loses the input and still succeeds, and Kafka takes empty settings as a connection without TLS, so it
# compares the checksum.
broker_file() {
  local content sum
  content="$(cat)"
  sum="$(sha256sum <<<"$content" | cut -d' ' -f1)"
  eventually 30 write_broker_file "$1" "$content" "$sum"
}
write_broker_file() {
  kubectl --namespace kafka-test exec --stdin deployment/kafka -- sh -c "umask 077; cat >'$1'" <<<"$2" || return 1
  [ "$(kubectl --namespace kafka-test exec deployment/kafka -- sha256sum "$1" | cut -d' ' -f1)" = "$3" ]
}

healthy() { k wait --for=jsonpath='{.status.phase}'=Healthy "rollout/$1" --timeout="${2:-120}s"; }

# account <namespace> <ServiceAccount> [<audience>]: a token as a projected volume of the pod of that name holds it.
account() {
  kubectl --namespace "$1" create token "$2" --duration 10m --audience "${3:-api-gateway}" --bound-object-kind Pod --bound-object-name "$2"
}

# register_public_host: gives the public host its one route, as the Job of a service does it: from the namespace of the
# service, with the token of the listed ServiceAccount. Prints the status of the write.
register_public_host() {
  in_pod stub-test pod/route-register 'import json, sys, urllib.request, urllib.error
base, token = "http://iam-control.api-gateway-test.svc:8081", sys.argv[1]
def call(method, path, body=None, **headers):
    headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json", **headers}
    data = json.dumps(body).encode() if body else None
    return urllib.request.urlopen(urllib.request.Request(base + path, data=data, method=method, headers=headers), timeout=30)
upstream = next(u["id"] for u in json.load(call("GET", "/api/upstreams?limit=100"))["items"] if u["name"] == "verify")
path = "/api/route-configurations/api.vilnacrmtest.com"
routes = {"routes": [{"methods": ["GET"], "pathPattern": "/v1/items", "service": "verify", "upstreamId": upstream}]}
try:
    print(call("PUT", path, routes, **{"If-Match": call("GET", path).headers["ETag"]}).status)
except urllib.error.HTTPError as error:
    print(error.status, error.read().decode())' "$(account stub-test route-register)"
}
