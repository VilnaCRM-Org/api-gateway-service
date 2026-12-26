#!/usr/bin/env bats
# The certificate of a listener that ends TLS itself, renewed as cert-manager renews it: the Secret changes and the
# kubelet replaces the mounted files (Story 16.6). The clusters of VilnaCRM serve plain HTTP behind the edge (ADR 0040).

load helper

setup() { cluster_setup; }

# issue <days> <common name>: a new pair of the test CA in the Secret.
issue() {
  openssl req -new -newkey rsa:2048 -nodes -keyout "$BATS_FILE_TMPDIR/tls.key" -subj "/CN=$2" -out "$BATS_FILE_TMPDIR/tls.csr" 2>/dev/null
  openssl x509 -req -in "$BATS_FILE_TMPDIR/tls.csr" -CA "$STATE/ca.crt" -CAkey "$STATE/ca.key" -days "$1" -out "$BATS_FILE_TMPDIR/tls.crt" \
    -extfile <(echo 'subjectAltName = DNS:gateway') 2>/dev/null
  store "$BATS_FILE_TMPDIR/tls.crt" "$BATS_FILE_TMPDIR/tls.key"
}
store() {
  kubectl --namespace "$NAMESPACE" create secret generic tls-gateway --from-file=tls.crt="$1" --from-file=tls.key="$2" --dry-run=client --output yaml |
    kubectl apply --server-side --force-conflicts --filename - >/dev/null
  # The kubelet looks at the volumes of a pod again at once when the pod changes, else within about a minute.
  kubectl --namespace "$NAMESPACE" annotate pod tls-gateway "renewed=$(date +%s%N)" --overwrite >/dev/null 2>&1 || true
}

# served: the common name of the certificate that a new connection gets.
served() {
  in_pod "$NAMESPACE" pod/probe 'import socket, ssl, sys
context = ssl._create_unverified_context()
with context.wrap_socket(socket.create_connection((sys.argv[1], 8080), 5), server_hostname="gateway") as connection:
    sys.stdout.buffer.write(connection.getpeercert(True))' \
    "$(kubectl --namespace "$NAMESPACE" get pod tls-gateway --output jsonpath='{.status.podIP}')" |
    openssl x509 -inform DER -noout -subject | sed 's/.*CN *= *//'
}
serves() { [ "$(served)" = "$1" ]; }
logged() { kubectl --namespace "$NAMESPACE" logs tls-gateway | grep -q "$1"; }

# The pod that the chart renders, with a certificate in place of GATEWAY_PLAIN_HTTP. It is in no Service and in no fleet,
# because their selectors want the instance label.
setup_file() {
  cluster_setup
  kubectl --namespace "$NAMESPACE" delete pod tls-gateway --ignore-not-found --wait --now >/dev/null 2>&1
  issue 1 first
  k get rollout iam-gateway --output json | jq '.spec.template | {apiVersion: "v1", kind: "Pod", spec,
    metadata: {name: "tls-gateway", labels: (.metadata.labels | del(.["app.kubernetes.io/instance"], .["app.kubernetes.io/name"]))}}
    | .spec.terminationGracePeriodSeconds = 1
    | .spec.volumes += [{name: "tls", secret: {secretName: "tls-gateway"}}]
    | .spec.containers |= map(.volumeMounts += [{name: "tls", mountPath: "/etc/service/tls", readOnly: true}]
      | .env += [{name: "GATEWAY_PLAIN_HTTP", value: "false"}, {name: "GATEWAY_CLIENT_ADDRESS_HEADER", value: ""},
        {name: "GATEWAY_PROXY_TRUSTED_CIDRS", value: ""}, {name: "GATEWAY_TLS_CERT_FILE", value: "/etc/service/tls/tls.crt"},
        {name: "GATEWAY_TLS_KEY_FILE", value: "/etc/service/tls/tls.key"}])' |
    kubectl --namespace "$NAMESPACE" apply --filename - >/dev/null
  eventually 60 serves first
}

teardown_file() { kubectl --namespace "$NAMESPACE" delete pod/tls-gateway secret/tls-gateway --ignore-not-found >/dev/null; }

@test "a renewed certificate reaches new connections without a restart" {
  issue 1 second
  run eventually 120 serves second
  assert_success
  assert_equal "$(kubectl --namespace "$NAMESPACE" get pod tls-gateway --output jsonpath='{.status.containerStatuses[0].restartCount}')" 0
}

@test "a malformed certificate is logged and the last valid one stays" {
  printf 'no certificate\n' >"$BATS_TEST_TMPDIR/broken"
  store "$BATS_TEST_TMPDIR/broken" "$BATS_FILE_TMPDIR/tls.key"
  run eventually 120 logged 'gateway certificate reload failed'
  assert_success
  assert serves second
}
