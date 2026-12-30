#!/usr/bin/env bats
# The Jobs before a sync, and the loss of the database and of Kafka (Story 16.8).

load helper

setup() { cluster_setup; }

# content: every row that the hooks can write, without the clock of the singleton tasks.
content() {
  kubectl --namespace databases exec deployment/postgres -- pg_dump --username postgres --data-only --inserts \
    --exclude-table 'iam_task_state' --exclude-table 'iam_outbox' --exclude-table 'iam_relay_epoch' \
    --exclude-table 'iam_idempotency_keys' gateway | grep '^INSERT' | sort | sha256sum
}

revisions() { k get rollouts --output jsonpath='{range .items[*]}{.metadata.name}={.status.currentPodHash} {end}'; }

@test "a second installation changes neither the database nor a pod" {
  local before pods
  before="$(content)"
  pods="$(k get pods --selector 'app.kubernetes.io/name in (iam-gateway, iam-control)' --output name | sort)"
  run scripts/ci/k3d.sh install --values tests/k3d/values.yaml
  assert_success
  assert_output --partial '"message":"applied the pending migrations"'
  assert_output --partial '"count":0'
  assert_equal "$(content)" "$before"
  assert_equal "$(k get pods --selector 'app.kubernetes.io/name in (iam-gateway, iam-control)' --output name | sort)" "$pods"
}

@test "the administrator and the automated principal exist once" {
  run kubectl --namespace databases exec deployment/postgres -- psql --username postgres --dbname gateway --tuples-only --no-align \
    --command "SELECT subject_kind, subject_id, count(*) FROM iam_user_roles WHERE subject_id IN ('${ADMINISTRATOR}', 'verify') GROUP BY 1, 2 ORDER BY 1"
  assert_success
  assert_line "service|verify|1"
  assert_line "user|${ADMINISTRATOR}|1"
}

@test "a hook that fails stops the installation, and the running version serves on" {
  local before
  before="$(revisions)"
  kubectl --namespace api-gateway-secrets create secret generic iam-migrate-database --from-literal=password=wrong --dry-run=client --output yaml | kubectl apply --server-side --force-conflicts --filename - >/dev/null
  run scripts/ci/k3d.sh install --values tests/k3d/values.yaml --set gateway.workerThreads=1
  kubectl apply --server-side --force-conflicts --filename <(python3 - "$STATE/db-owner" api-gateway-secrets <<'PY'
import base64, json, sys
with open(sys.argv[1], encoding="utf-8") as secret:
    password = base64.b64encode(secret.read().strip().encode()).decode()
print(json.dumps({"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "iam-migrate-database", "namespace": sys.argv[2]}, "data": {"password": password}}))
PY
) >/dev/null
  assert_failure
  assert_output --partial "the hook iam-migrate ended with 'Failed'; no workload was changed"
  assert_equal "$(revisions)" "$before"
  run public /v1/items "$(token verify-reader)"
  assert_line --index 0 200
}

@test "the gateway serves without its database, and iam-control returns with it" {
  local reader before attempt
  # Another name in every attempt, because the policy outlives it.
  attempt="$(openssl rand -hex 4)"
  reader="$(token verify-reader)"
  before="$(iam GET /api/policy-status | tail -n +2 | jq .committedVersion)"
  # The container ends and the volume stays: a database that fails over keeps its data and drops every session.
  kubectl --namespace databases exec deployment/postgres -- sh -c 'kill -INT 1'
  run public /v1/items "$reader"
  assert_line --index 0 200
  recovered() { [ "$(iam POST /api/rate-policies "$1" "Idempotency-Key: failover-$2" 2>/dev/null | head -n 1)" = 201 ]; }
  run eventually 60 recovered "{\"name\":\"after-failover-${attempt}\",\"key\":\"subject\",\"limit\":5,\"periodMs\":1000,\"burst\":0,\"fallback\":\"full\"}" "$attempt"
  assert_success
  # The relay took its session lock again: the write reaches the gateway.
  published() { [ "$(iam GET /api/policy-status | tail -n +2 | jq --argjson before "$before" '.publishedVersion > $before and .publishedVersion == .committedVersion')" = true ]; }
  run eventually 30 published
  assert_success
}

# The Service loses its pod, so nobody can connect to the broker, and the broker keeps its topics.
@test "iam-control starts, serves and accepts a change without Kafka, which is published later" {
  local attempt
  attempt="$(openssl rand -hex 4)"
  kubectl --namespace kafka-test patch service kafka --patch '{"spec":{"selector":{"app":"nobody"}}}' >/dev/null
  k delete pod --selector app.kubernetes.io/name=iam-control >/dev/null
  ready() { k wait --for=condition=Ready pod --selector app.kubernetes.io/name=iam-control --timeout=5s 2>/dev/null; }
  run eventually 90 ready
  if [ "$status" = 0 ]; then
    run iam POST /api/rate-policies "{\"name\":\"without-kafka-${attempt}\",\"key\":\"subject\",\"limit\":5,\"periodMs\":1000,\"burst\":0,\"fallback\":\"full\"}" "Idempotency-Key: kafka-${attempt}"
  fi
  kubectl --namespace kafka-test patch service kafka --patch '{"spec":{"selector":{"app":"kafka"}}}' >/dev/null
  assert_success
  # 202: stored, and not yet seen by the gateways. With Kafka the answer is 201.
  assert_line --index 0 202
  delivered() { [ "$(iam GET /api/policy-status | tail -n +2 | jq '.publishedVersion == .committedVersion')" = true ]; }
  run eventually 90 delivered
  assert_success
  # A gateway refuses requests once its proof of a current policy is too old (ADR 0024), and serves again by itself.
  serving() { [ "$(public /v1/items "$(token verify-reader)" | head -n 1)" = 200 ]; }
  run eventually 60 serving
  assert_success
}
