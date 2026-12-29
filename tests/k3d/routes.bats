#!/usr/bin/env bats
# The route client of a release (Story 16.7) and the test traffic of the platform (ADR 0042), through the edge.

load helper

SHADOW='x-vilna-shadow: shadow-of-the-cluster-tests'
SYNTHETIC='x-vilna-synthetic: synthetic-of-the-cluster-tests'

setup() { cluster_setup; }

teardown_file() {
  cluster_setup
  kubectl --namespace stub-test delete pod/register service/verify-stub-canary deployment/new-version configmap/verify-routes --ignore-not-found --wait=false >/dev/null
  synthetic '[]'
}

# synthetic <JSON list>: the synthetic accounts of the service `verify`, changed as Argo CD changes a ConfigMap.
synthetic() {
  local rules
  rules="$(k get configmap iam-test-traffic --output json | jq --argjson accounts "$1" \
    '{data: {"rules.json": (.data["rules.json"] | fromjson | .syntheticAccounts = {verify: $accounts} | tojson)}}')"
  k patch configmap iam-test-traffic --patch "$rules" >/dev/null
}

# register: runs the released image as the Job of the platform does, and prints its log. The exit status is that of the client.
register() {
  kubectl --namespace stub-test delete pod register --ignore-not-found --wait >/dev/null
  kubectl --namespace stub-test create configmap verify-routes --dry-run=client --output yaml --from-literal=routes.json='{
    "host": "api.vilnacrmtest.com",
    "routes": [
      { "methods": ["GET"], "pathPattern": "/v1/items", "service": "verify", "upstream": "verify" },
      { "methods": ["POST"], "pathPattern": "/graphql", "service": "verify", "upstream": "verify", "graphql": true }
    ]
  }' | kubectl apply --server-side --force-conflicts --filename - >/dev/null
  kubectl apply --filename - >/dev/null <<EOF
apiVersion: v1
kind: Pod
metadata: { name: register, namespace: stub-test, labels: { vilna.io/egress-gateway-control: 'true' } }
spec:
  serviceAccountName: route-register
  automountServiceAccountToken: false
  restartPolicy: Never
  securityContext: { runAsNonRoot: true, runAsUser: 10001, seccompProfile: { type: RuntimeDefault } }
  containers:
    - name: register
      image: $(k get rollout iam-control --output jsonpath='{.spec.template.spec.containers[0].image}')
      command: [/app/service, route-register]
      env:
        - { name: ROUTE_SERVICE, value: verify }
        - { name: ROUTE_FILE, value: /routes/routes.json }
        - { name: ROUTE_GATEWAY_URL, value: http://iam-control.api-gateway-test.svc:8081 }
        - { name: ROUTE_TOKEN_FILE, value: /var/run/secrets/gateway/token }
      securityContext: { allowPrivilegeEscalation: false, readOnlyRootFilesystem: true, capabilities: { drop: [ALL] } }
      volumeMounts:
        - { name: routes, mountPath: /routes, readOnly: true }
        - { name: token, mountPath: /var/run/secrets/gateway, readOnly: true }
  volumes:
    - { name: routes, configMap: { name: verify-routes } }
    - name: token
      projected: { sources: [{ serviceAccountToken: { audience: api-gateway, expirationSeconds: 600, path: token } }] }
EOF
  eventually 240 ended
  kubectl --namespace stub-test logs pod/register
  [ "$(phase)" = Succeeded ]
}
phase() { kubectl --namespace stub-test get pod register --output jsonpath='{.status.phase}'; }
ended() { [[ "$(phase)" == @(Succeeded|Failed) ]]; }

# post_graphql [<header>...]: a query of verify-reader, which counts as a write.
post_graphql() {
  request cloudflared deployment/tunnel POST http://traefik.edge.svc/graphql '{"query":"{ items }"}' 'Host: api.vilnacrmtest.com' \
    'Content-Type: application/json' "Authorization: Bearer $(token verify-reader)" "$@"
}
accepted() { [ "$(post_graphql "$SYNTHETIC" | head -n 1)" = 200 ]; }

@test "the client registers the routes of its service once, and a repeat writes nothing" {
  local version
  run register
  assert_success
  assert_output --partial '"message":"registered the routes"'
  assert_output --partial '"target_service":"verify"'
  assert_output --partial '"host":"api.vilnacrmtest.com"'
  version="$(iam GET /api/policy-status | tail -n +2 | jq .committedVersion)"
  run register
  assert_success
  assert_output --partial '"message":"nothing to change in the routes"'
  assert_output --partial '"target_service":"verify"'
  assert_output --partial '"host":"api.vilnacrmtest.com"'
  assert_equal "$(iam GET /api/policy-status | tail -n +2 | jq .committedVersion)" "$version"
  run post_graphql
  assert_line --index 0 200
}

@test "a shadow token opens the new version only, and a wrong one opens nothing" {
  local reader
  reader="$(token verify-reader)"
  run public /v1/items "$reader" 'x-vilna-shadow: wrong'
  assert_line --index 0 403
  assert_output --partial test_token_rejected
  # The new version has no Service yet, and the gateway does not fall back to the old one.
  run public /v1/items "$reader" "$SHADOW"
  assert_line --index 0 502
  kubectl apply --filename - >/dev/null <<'EOF'
apiVersion: v1
kind: Service
metadata: { name: verify-stub-canary, namespace: stub-test }
spec:
  selector: { app: new-version }
  ports: [{ port: 8080 }]
---
apiVersion: apps/v1
kind: Deployment
metadata: { name: new-version, namespace: stub-test }
spec:
  selector: { matchLabels: { app: new-version } }
  template:
    metadata: { labels: { app: new-version } }
    spec:
      terminationGracePeriodSeconds: 1
      containers:
        - name: echo
          image: python:3.15-alpine@sha256:13776e2caf0d34b5e76aedb7cec8682d4912b694e2cfda15ec7391124c1d211b
          command:
            - python3
            - -c
            - |
              import http.server
              class Echo(http.server.BaseHTTPRequestHandler):
                  protocol_version = "HTTP/1.1"
                  def do_GET(self):
                      body = ("new version\n" + "\n".join(self.headers).lower()).encode()
                      self.send_response(200)
                      self.send_header("Content-Length", str(len(body)))
                      self.end_headers()
                      self.wfile.write(body)
              http.server.ThreadingHTTPServer(("", 8080), Echo).serve_forever()
          readinessProbe: { httpGet: { path: /, port: 8080 }, periodSeconds: 1 }
EOF
  kubectl --namespace stub-test wait --for=condition=Available deployment/new-version --timeout=60s
  opened() { [ "$(public /v1/items "$reader" "$SHADOW" | sed -n 2p)" = 'new version' ]; }
  eventually 20 opened
  run public /v1/items "$reader" "$SHADOW" 'x-vilna-variant: b'
  assert_line --index 0 200
  refute_output --partial x-vilna
  # A visitor stays on the old version.
  run public /v1/items "$reader" 'x-vilna-variant: b'
  assert_line --index 0 200
  assert_output --partial '"items"'
}

@test "the QA agents write for a synthetic account only, and a new list needs no restart" {
  local pods
  pods="$(k get pods --selector app.kubernetes.io/name=iam-gateway --output name)"
  run post_graphql "$SYNTHETIC"
  assert_line --index 0 403
  assert_output --partial synthetic_tenant_required
  run k logs --selector app.kubernetes.io/name=iam-gateway --tail=-1 --since=1m
  assert_output --partial 'outside a synthetic tenant'
  synthetic '["service:verify-reader"]'
  # The kubelet renews a mounted ConfigMap within about a minute.
  eventually 150 accepted
  assert_equal "$(k get pods --selector app.kubernetes.io/name=iam-gateway --output name)" "$pods"
}
