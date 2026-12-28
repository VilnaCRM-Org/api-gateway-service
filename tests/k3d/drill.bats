#!/usr/bin/env bats
# The quarterly drill of the Kafka policy state (Story 16.18): lose the topic, restore it from PostgreSQL, prove it.
# It takes about a quarter of an hour, because it waits for the next audit anchor, so only the workflow
# kafka-state-drill.yml and `make k3d-drill` run it. DRILL_REPORT_DIR (default target/k3d) receives drill.json.

load helper

TOPIC=iam.policy.state.v1

setup() { cluster_setup; }

kafka() { kubectl --namespace kafka-test exec deployment/kafka -- env KAFKA_HEAP_OPTS=-Xmx128m "/opt/kafka/bin/$1" --bootstrap-server 127.0.0.1:9092 "${@:2}"; }

public_status() { public /v1/items "$1" | head -n 1; }
# answers <subject> <status>: a token lives for 15 minutes at most, less than the drill, so each call takes a new one. The
# session in it is always the same.
answers() { [ "$(public_status "$(token "$1")")" = "$2" ]; }

# The reader of the drill signs in as the principal of the chart that may only read, over TLS.
drill_reader() {
  local tool
  mkdir -p "$BATS_TEST_TMPDIR/bin"
  for tool in kafka-get-offsets.sh kafka-console-consumer.sh; do ln -sf "$REPO_ROOT/tests/k3d/kafka-tool.sh" "$BATS_TEST_TMPDIR/bin/$tool"; done
  kubectl --namespace kafka-test exec --stdin deployment/kafka -- sh -c 'cat >/tmp/ca.pem' <"$STATE/ca.crt"
  kubectl --namespace kafka-test exec --stdin deployment/kafka -- sh -c 'umask 077; cat >/tmp/drill.properties' <<EOF
security.protocol=SASL_SSL
sasl.mechanism=SCRAM-SHA-512
sasl.jaas.config=org.apache.kafka.common.security.scram.ScramLoginModule required username="iam-state-drill" password="$(cat "$STATE/kafka-iam-state-drill")";
ssl.truststore.type=PEM
ssl.truststore.location=/tmp/ca.pem
EOF
  export KAFKA_BIN="$BATS_TEST_TMPDIR/bin" KAFKA_BOOTSTRAP_SERVERS=kafka.kafka-test.svc:9093 KAFKA_CLIENT_CONFIG=/tmp/drill.properties
}

@test "a lost policy topic is restored from PostgreSQL, and no revoked token comes back" {
  local settings reader=verify-reader revoked
  # Another user in every run, because a revocation outlives the run.
  revoked="$(cat /proc/sys/kernel/random/uuid)"
  answers "$reader" 200
  answers "$revoked" 403
  run iam POST /api/session-revocations "{\"userId\":\"${revoked}\",\"sessionIds\":[\"${revoked}-session\"]}"
  assert_line --index 0 201
  answers "$revoked" 401

  settings="$(kafka kafka-configs.sh --describe --entity-type topics --entity-name "$TOPIC" | grep -oE '^  [a-z.]+=[^ ]+' | tr -d ' ' | sed 's/^/--config /' | tr '\n' ' ')"
  assert [ -n "$settings" ]
  kafka kafka-topics.sh --delete --topic "$TOPIC"
  # Without the topic a gateway has no proof that its state is current, so it refuses everybody.
  run eventually 60 answers "$reader" 503
  assert_success
  # shellcheck disable=SC2086 # a list of options
  kafka kafka-topics.sh --create --topic "$TOPIC" --partitions 1 --replication-factor 1 $settings
  # A pod trusts no topic that is shorter than the one it has read (ADR 0024), so the runbook replaces the pods.
  k delete pod --selector app.kubernetes.io/name=iam-gateway --wait=true

  drill_reader
  k port-forward service/iam-control 18082:8081 >/dev/null 2>&1 3>&- 4>&- &
  echo $! >"$BATS_TEST_TMPDIR/processes"
  # The script reads the file again for every request, as it would read a projected token.
  (umask 077; token "$ADMINISTRATOR" >"$BATS_TEST_TMPDIR/token")
  (while sleep 200; do
    token "$ADMINISTRATOR" >"$BATS_TEST_TMPDIR/token.new" && mv "$BATS_TEST_TMPDIR/token.new" "$BATS_TEST_TMPDIR/token"
  done) 3>&- 4>&- &
  echo $! >>"$BATS_TEST_TMPDIR/processes"
  eventually 20 curl --silent --output /dev/null http://localhost:18082/api/health
  mkdir -p "${DRILL_REPORT_DIR:-$STATE}"
  DRILL_IAM_URL=http://localhost:18082 DRILL_TOKEN_FILE="$BATS_TEST_TMPDIR/token" DRILL_ENVIRONMENT=local \
    scripts/drill/kafka-restore-check.sh --scheduled | tee "${DRILL_REPORT_DIR:-$STATE}/drill.json"
  [ "$(jq -r .result "${DRILL_REPORT_DIR:-$STATE}/drill.json")" = passed ]

  answers "$reader" 200
  answers "$revoked" 401
  # A new pod knows only what the topic holds.
  k delete pod --selector app.kubernetes.io/name=iam-gateway --wait=true
  run eventually 90 answers "$reader" 200
  assert_success
  run public_status "$(token "$revoked")"
  assert_output 401
}

teardown() { [ ! -e "$BATS_TEST_TMPDIR/processes" ] || xargs kill <"$BATS_TEST_TMPDIR/processes" 2>/dev/null || true; }
