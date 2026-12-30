#!/usr/bin/env bats
# What the cluster lets through, and whom the gateway believes (Stories 16.4, 16.5 and 16.7).

load helper

setup() { cluster_setup; }

# registrar <method> <path> <token> [<body> [<header>...]]: a call from the pod of the service, in its own namespace.
registrar() {
  request stub-test pod/route-register "$1" "http://iam-control.api-gateway-test.svc:8081${2}" "${4:-}" "Authorization: Bearer $3" \
    'Content-Type: application/json' "${@:5}"
}

@test "a listed ServiceAccount registers a route set, and a repeat changes nothing" {
  local version
  version="$(iam GET /api/policy-status | tail -n +2 | jq .committedVersion)"
  # The first registration is that of setup_suite.
  run register_public_host
  assert_success
  assert_output 200
  assert_equal "$(iam GET /api/policy-status | tail -n +2 | jq .committedVersion)" "$version"
}

@test "a ServiceAccount that is not listed is refused, whatever its namespace" {
  local caller
  for caller in "stub-test stranger" "observability route-register"; do
    # shellcheck disable=SC2086 # two words on purpose
    run registrar GET '/api/upstreams' "$(account $caller)"
    assert_line --index 0 401
  done
}

@test "a token of the listed ServiceAccount for another audience is refused" {
  run registrar GET '/api/upstreams' "$(account stub-test route-register https://kubernetes.default.svc)"
  assert_line --index 0 401
}

@test "a token that is bound to no pod is refused, although its ServiceAccount is listed" {
  run registrar GET '/api/upstreams' "$(kubectl --namespace stub-test create token route-register --duration 10m --audience api-gateway)"
  assert_line --index 0 401
}

@test "the only cluster-wide right of the gateway is to create a TokenReview" {
  local bound account
  for account in iam-gateway iam-control; do
    bound="$(kubectl get clusterrolebindings --output json | jq -r --arg account "$account" --arg space "$NAMESPACE" \
      '[.items[] | select(any(.subjects[]?; .kind == "ServiceAccount" and .name == $account and .namespace == $space)) | .roleRef.name] | join(",")')"
    if [ "$account" = iam-control ]; then assert_equal "$bound" api-gateway-token-review; else assert_equal "$bound" ''; fi
  done
  assert_equal "$(kubectl get clusterrole api-gateway-token-review --output json | jq -c '[.rules[] | [.resources, .verbs]]')" '[[["tokenreviews"],["create"]]]'
}

@test "from outside its namespace only the edge reaches the gateway, and only a labelled pod of a service reaches iam-control" {
  local address control
  address="$(k get pod --selector app.kubernetes.io/name=iam-gateway --output jsonpath='{.items[0].status.podIP}')"
  control="$(k get pod --selector app.kubernetes.io/name=iam-control --output jsonpath='{.items[0].status.podIP}')"
  assert_equal "$(reach stub-test deployment/verify-stub "$address" 8080)" closed
  assert_equal "$(reach cloudflared deployment/tunnel "$address" 8080)" closed
  assert_equal "$(reach cloudflared deployment/tunnel "$address" 9090)" closed
  assert_equal "$(reach stub-test deployment/verify-stub "$control" 8081)" closed
  assert_equal "$(reach stub-test pod/route-register "$control" 8081)" open
  # The same probe finds an open port from inside, so `closed` above is the policy and not a dead listener.
  assert_equal "$(reach "$NAMESPACE" pod/probe "$address" 8080)" open
  assert_equal "$(reach "$NAMESPACE" pod/probe "$control" 8081)" open
}

@test "of the gateway only iam-control has a way to the log store" {
  assert_equal "$(reach stub-test deployment/verify-stub victoria-logs.logs.svc 9428)" closed
  assert_equal "$(reach "$NAMESPACE" pod/probe victoria-logs.logs.svc 9428)" closed
  # That iam-control reaches it shows in the test that finds a decision.
  assert_equal "$(k get pods --selector vilna.io/egress-logs=true --output json | jq -r '[.items[].metadata.labels["app.kubernetes.io/name"]] | unique | join(",")')" iam-control
}

@test "each account reads exactly its own Secrets, and the edge none" {
  local account secret expected allowed
  # What the pods need, from the chart itself: every VARIABLE=secret/key of the settings.
  expected="$(python3 - "$STATE/chart.yaml" <<'PY'
import sys
import yaml
with open(sys.argv[1], encoding="utf-8") as rendered:
    documents = [d for d in yaml.safe_load_all(rendered) if d]
for document in documents:
    name, listed = document["metadata"]["name"], None
    if document["kind"] == "ConfigMap":
        listed = document["data"].get("KUBERNETES_SECRETS")
    if document["kind"] == "Job":
        pod = document["spec"]["template"]["spec"]
        # The check through the gateway has no account and no token, so it reads no Secret.
        if document["metadata"]["labels"].get("app.kubernetes.io/component") == "gateway-check":
            assert "serviceAccountName" not in pod and pod["automountServiceAccountToken"] is False
            continue
        name, listed = pod["serviceAccountName"], {e["name"]: e.get("value") for e in pod["containers"][0]["env"]}["KUBERNETES_SECRETS"]
    for entry in listed.split(",") if listed else []:
        print(name, entry.split("=")[1].split("/")[0])
PY
)"
  allowed="$(for account in iam-gateway iam-control iam-bootstrap iam-migrate; do
    for secret in $(kubectl --namespace api-gateway-secrets get secrets --output jsonpath='{.items[*].metadata.name}'); do
      ! kubectl --namespace api-gateway-secrets auth can-i get "secret/$secret" --as "system:serviceaccount:$NAMESPACE:$account" >/dev/null 2>&1 || echo "$account $secret"
    done
  done)"
  assert_equal "$(sort <<<"$allowed")" "$(sort -u <<<"$expected")"
  for account in "$NAMESPACE:iam-gateway" "$NAMESPACE:iam-control" "$NAMESPACE:default" edge:traefik; do
    run kubectl --namespace api-gateway-secrets auth can-i list secrets --as "system:serviceaccount:$account"
    assert_output --partial no
  done
  run kubectl --namespace api-gateway-secrets auth can-i get secret/iam-control-database --as system:serviceaccount:edge:traefik
  assert_output --partial no
  # The edge can read this namespace, so it holds no Secret at all.
  assert_equal "$(k get secrets --output name)" ''
}

@test "the gateway has no path to the database" {
  assert_equal "$(reach "$NAMESPACE" pod/probe pg-rw.databases.svc 5432)" closed
  assert_equal "$(reach "$NAMESPACE" pod/probe kafka.kafka-test.svc 9093)" open
  assert_equal "$(reach "$NAMESPACE" pod/probe valkey-0.valkey-test.svc.cluster.local 6379)" open
  run k get pods --selector app.kubernetes.io/name=iam-gateway --output jsonpath='{.items[0].metadata.labels}'
  refute_output --partial egress-databases
}

@test "the broker holds exactly the Kafka rights of the chart" {
  local expected actual
  expected="$(python3 - deploy/chart/values.yaml tests/k3d/kafka.yaml <<'PY'
import sys
import yaml
acls = []
for path in sys.argv[1:]:
    with open(path, encoding="utf-8") as file:
        values = yaml.safe_load(file)
    acls += values.get("vilna-service", {}).get("kafka", values)["acls"]
for line in sorted(f"{acl['user']} {acl['type']} {acl['name']} {operation}".replace("_", "").upper().replace("TRANSACTIONAL-ID", "TRANSACTIONALID")
                   for acl in acls for operation in acl["operations"]):
    print(line)
PY
)"
  actual="$(kubectl --namespace kafka-test exec deployment/kafka -- env KAFKA_HEAP_OPTS=-Xmx128m \
    /opt/kafka/bin/kafka-acls.sh --bootstrap-server 127.0.0.1:9092 --list | python3 -c 'import re, sys
target = None
for line in sys.stdin:
    if found := re.search(r"resourceType=(\w+), name=([^,]+), patternType=(\w+)", line):
        target = found
    if entry := re.search(r"principal=User:([^,]+), host=(\S+), operation=(\w+), permissionType=(\w+)", line):
        assert (target[3], entry[2], entry[4]) == ("LITERAL", "*", "ALLOW"), line
        print(f"{entry[1]} {target[1]} {target[2]} {entry[3]}".replace("_", "").upper())' | sort)"
  assert_equal "$actual" "$(sort <<<"$expected")"
}

@test "the login of the gateway cannot write the policy state" {
  broker_file /tmp/gateway.properties <<EOF
security.protocol=SASL_SSL
sasl.mechanism=SCRAM-SHA-512
sasl.jaas.config=org.apache.kafka.common.security.scram.ScramLoginModule required username="iam-gateway" password="$(cat "$STATE/kafka-iam-gateway")";
ssl.truststore.type=PEM
ssl.truststore.location=/tmp/ca.pem
enable.idempotence=false
EOF
  broker_file /tmp/ca.pem <"$STATE/ca.crt"
  run kubectl --namespace kafka-test exec deployment/kafka -- sh -c 'echo forged | KAFKA_HEAP_OPTS=-Xmx128m timeout 30 \
    /opt/kafka/bin/kafka-console-producer.sh --bootstrap-server kafka.kafka-test.svc:9093 \
    --command-config /tmp/gateway.properties --topic iam.policy.state.v1 2>&1'
  assert_output --partial 'Not authorized to access topics: [iam.policy.state.v1]'
}

@test "the runtime login cannot change the audit log or its trigger" {
  local statement
  for statement in 'UPDATE iam_security_audit_events SET outcome = outcome' 'DELETE FROM iam_security_audit_events' \
    'ALTER TABLE iam_security_audit_events DISABLE TRIGGER ALL' 'TRUNCATE iam_security_audit_events' \
    'DELETE FROM iam_security_audit_chain_head' 'CREATE TABLE intruder ()'; do
    # shellcheck disable=SC2016 # the shell of the pod expands it
    run kubectl --namespace databases exec deployment/postgres -- sh -c \
      'PGPASSWORD="$RUNTIME_PASSWORD" psql --no-psqlrc --host 127.0.0.1 --username iam_runtime --dbname gateway --command "$1" 2>&1' sh "$statement"
    assert_failure
    assert_output --regexp 'permission denied|must be owner'
  done
}

# address_of <request id>: the network of the client in the access record, from the log store, as the collector left it.
address_of() {
  kubectl get --raw "/api/v1/namespaces/logs/services/victoria-logs:9428/proxy/select/logsql/query?query=_msg%3A%22${1}%22" |
    jq --raw-output --arg id "$1" '._msg | fromjson? | select(.request_id == $id) | .client_network // empty'
}
recorded() { [ -n "$(address_of "$1")" ]; }

@test "the edge names the client, and nobody else can" {
  local reader id other
  reader="$(token verify-reader)"
  request_id() { # <value of CF-Connecting-IP>: the id of a request through the tunnel and the edge
    in_pod cloudflared deployment/tunnel 'import sys, urllib.request
token, address = sys.argv[1:3]
call = urllib.request.Request("http://traefik.edge.svc/v1/items", headers={"Host": "api.vilnacrmtest.com", "Authorization": "Bearer " + token, **({"CF-Connecting-IP": address} if address else {}), "X-Forwarded-For": "198.51.100.9", "Forwarded": "for=198.51.100.9"})
print(urllib.request.urlopen(call, timeout=20).headers["x-request-id"])' "$reader" "$1"
  }
  id="$(request_id 203.0.113.7)"
  other="$(request_id '')"
  eventually 40 recorded "$other"
  eventually 10 recorded "$id"
  assert_equal "$(address_of "$id")" 203.0.x.x/24
  # The header is believed from the edge, so nobody but the tunnel may talk to the edge.
  assert_equal "$(reach stub-test deployment/verify-stub traefik.edge.svc 80)" closed
  assert_equal "$(reach "$NAMESPACE" pod/probe traefik.edge.svc 80)" closed
  assert_equal "$(reach cloudflared deployment/tunnel traefik.edge.svc 80)" open
  # X-Forwarded-For and Forwarded of the client say nothing: without the header the address is that of the edge.
  assert_equal "$(address_of "$other")" "$(kubectl --namespace edge get pod --selector app.kubernetes.io/name=traefik --output jsonpath='{.items[0].status.podIP}' | cut -d. -f1,2).x.x/24"
}

@test "iam-control finds a decision of the gateway in the log store" {
  local subject since until
  subject="$(cat /proc/sys/kernel/random/uuid)"
  since="$(date -u -d '-5 minutes' +%Y-%m-%dT%H:%M:%SZ)" until="$(date -u -d '+5 minutes' +%Y-%m-%dT%H:%M:%SZ)"
  run public /v1/items "$(token "$subject")"
  assert_line --index 0 403
  # shellcheck disable=SC2329 # `eventually` calls it
  found() {
    iam GET "/api/access-decisions?from=${since}&until=${until}&subjectId=${subject}&decision=deny" | tail -n +2 |
      jq --exit-status --arg subject "$subject" '.items | length == 1 and .[0].subjectId == $subject and .[0].status == 403' >/dev/null
  }
  run eventually 40 found
  assert_success
}

# The collector of the platform copies a line with `audit_event` to the archive and keeps only fields of these forms
# (docs/edge-and-logs.md of bootstrap-infrastructure).
@test "a decision of either lane leaves a line for the archive in the form of the platform" {
  local lines
  in_pod cloudflared deployment/tunnel 'import sys, urllib.error, urllib.request
call = urllib.request.Request("http://traefik.edge.svc/v1/items", headers={"Host": "api.vilnacrmtest.com", "Authorization": "Bearer " + sys.argv[1], "CF-Connecting-IP": "203.0.113.7"})
try: urllib.request.urlopen(call, timeout=20)
except urllib.error.HTTPError: pass' "$(token verify-stranger)"
  archived() { k logs --selector app.kubernetes.io/name=iam-gateway --container iam-gateway --tail=-1 | jq --raw-input --compact-output 'fromjson? | select(.audit_event?)'; }
  denied() { archived | jq --exit-status --slurp 'any(.audit_event == "audit.decision" and .outcome == "deny" and .source_address == "203.0.113.0")' >/dev/null; }
  eventually 20 denied
  lines="$(archived)"
  # What does not match would be dropped by the collector without a word.
  assert_equal "$(jq --slurp --compact-output 'map(select(
      (.audit_event | test("^(access|audit)[.](decision|aggregate)$") | not)
      or (.outcome // "deny" | test("^[a-z_]{1,32}$") | not)
      or (.reason | test("^[a-z][a-z_]{0,63}$") | not)
      or (.operation // "GET" | test("^[A-Za-z][A-Za-z_]{0,63}$") | not)
      or (.trace_id // ("0" * 32) | test("^[0-9a-f]{32}$") | not)
      or (.user_id // "00000000-0000-4000-8000-000000000000" | test("^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$") | not)))' <<<"$lines")" '[]'
}

@test "a revocation waits for the gateway pod that runs" {
  local pods
  pods="$(iam GET /api/policy-status | tail -n +2)"
  # A version for every pod: a pod that the fence cannot recognise would show null here and be skipped by it.
  assert_equal "$(jq '[.pods[] | select(.appliedVersion == null)] | length' <<<"$pods")" 0
  assert_equal "$(jq '.pods | length' <<<"$pods")" "$(k get pods --selector app.kubernetes.io/name=iam-gateway --output name | wc -l)"
}
