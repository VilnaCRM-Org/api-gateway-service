#!/usr/bin/env bats
# Checks of the platform resources under deploy/platform/ (Story 15.4, FR-53, FR-72, FR-88, NFR-25, architecture.md
# sections 9.1, 17.11 and 17.12). Like deploy-manifests.bats, the resources are plain, already-rendered YAML, so the
# invariants are read with grep, sed and awk and no renderer is needed. This file is separate because every Bats
# file that exists on the base reference is protected.
#
# The helpers read one YAML document of a file (manifest), the lines nested below a key (block), the value of a
# key (value_of) and the operations of one ACL entry of a KafkaUser (acl_ops).

bats_require_minimum_version 1.8.0
load test_helper

# bats file_tags=repository

setup() {
  _common_setup
  dir="${REPO_ROOT}/deploy/platform"
}

# The YAML document of <file> with the given kind and metadata name.
manifest() {
  awk -v kind="$2" -v name="$3" '
    function flush() {
      if (doc != "" && hit_kind && hit_name) {
        printf "%s", doc
        found = 1
      }
      doc = ""
      hit_kind = 0
      hit_name = 0
    }
    /^---$/ { flush(); next }
    { doc = doc $0 "\n" }
    $0 == "kind: " kind { hit_kind = 1 }
    $0 == "  name: " name { hit_name = 1 }
    END { flush(); exit(found ? 0 : 1) }
  ' "${dir}/$1"
}

# The lines nested below the first line of <text> whose trimmed content is <opening>.
block() {
  awk -v open="$2" '
    function indent(s) { match(s, /^ */); return RLENGTH }
    function trim(s) { sub(/^ +/, "", s); return s }
    found && $0 !~ /^ *$/ && indent($0) <= base { exit }
    found { print; next }
    trim($0) == open { found = 1; base = indent($0) }
  ' <<<"$1"
}

# Succeeds when <text> holds the line <expected>, ignoring its indentation.
has_line() {
  if ! sed -E 's/^ +//' <<<"$1" | grep -Fxq -- "$2"; then
    echo "missing line: $2" >&2
    return 1
  fi
}

# Succeeds when <text> holds no line that contains <unwanted>.
lacks() {
  if grep -Fq -- "$2" <<<"$1"; then
    echo "unexpected text: $2" >&2
    return 1
  fi
}

# Succeeds when the block below <opening> of <text> holds the line <expected>.
block_has() {
  has_line "$(block "$1" "$2")" "$3"
}

# The value of the first key <key> of <text>.
value_of() {
  sed -n -E "s/^ *$2: *//p" <<<"$1" | head -n 1
}

# The operations of the ACL entry of <doc> for the resource <type> and <name> (no name: a cluster resource).
acl_ops() {
  awk -v t="$2" -v n="${3:--}" '
    { line = $0; sub(/^ +/, "", line) }
    line ~ /^- resource:/ { inres = 1; rtype = ""; rname = "-"; next }
    inres && line ~ /^type: / { rtype = substr(line, 7); next }
    inres && line ~ /^name: / { rname = substr(line, 7); next }
    inres && line ~ /^operations: / { if (rtype == t && rname == n) print substr(line, 13) }
  ' <<<"$1"
}

# The number of ACL entries of <doc>.
acl_count() {
  grep -c -E '^ *- resource:' <<<"$1" || true
}

# The keys that the lines of <text> (shaped "key = value,") set.
keys_of() {
  sed -n -E 's/^ *([a-z_]+) *=.*/\1/p' <<<"$1" | sort | tr '\n' ' '
}

@test "the Kafka cluster is a KRaft cluster named iam with three brokers and three controllers" {
  kafka="$(manifest strimzi/kafka.yaml Kafka iam)"
  has_line "${kafka}" "strimzi.io/kraft: enabled"
  has_line "${kafka}" "strimzi.io/node-pools: enabled"
  brokers="$(manifest strimzi/kafka.yaml KafkaNodePool brokers)"
  has_line "${brokers}" "strimzi.io/cluster: iam"
  [ "$(value_of "${brokers}" replicas)" = "3" ]
  block_has "${brokers}" "roles:" "- broker"
  lacks "$(block "${brokers}" "roles:")" "- controller"
  controllers="$(manifest strimzi/kafka.yaml KafkaNodePool controllers)"
  has_line "${controllers}" "strimzi.io/cluster: iam"
  [ "$(value_of "${controllers}" replicas)" = "3" ]
  block_has "${controllers}" "roles:" "- controller"
  lacks "$(block "${controllers}" "roles:")" "- broker"
}

@test "the brokers sit one per zone and the cluster is rack aware" {
  kafka="$(manifest strimzi/kafka.yaml Kafka iam)"
  block_has "${kafka}" "rack:" "topologyKey: topology.kubernetes.io/zone"
  brokers="$(manifest strimzi/kafka.yaml KafkaNodePool brokers)"
  spread="$(block "${brokers}" "topologySpreadConstraints:")"
  has_line "${spread}" "- maxSkew: 1"
  has_line "${spread}" "topologyKey: topology.kubernetes.io/zone"
  has_line "${spread}" "whenUnsatisfiable: DoNotSchedule"
  has_line "${spread}" "strimzi.io/pool-name: brokers"
}

@test "the brokers have replication factor 3, min.insync.replicas 2, no unclean election and no automatic topics" {
  kafka="$(manifest strimzi/kafka.yaml Kafka iam)"
  config="$(block "${kafka}" "config:")"
  has_line "${config}" "default.replication.factor: 3"
  has_line "${config}" "min.insync.replicas: 2"
  has_line "${config}" "unclean.leader.election.enable: false"
  has_line "${config}" "auto.create.topics.enable: false"
  has_line "${config}" "offsets.topic.replication.factor: 3"
  has_line "${config}" "transaction.state.log.replication.factor: 3"
  has_line "${config}" "transaction.state.log.min.isr: 2"
}

@test "the brokers use simple authorization without the allow-everyone fallback" {
  kafka="$(manifest strimzi/kafka.yaml Kafka iam)"
  block_has "${kafka}" "authorization:" "type: simple"
  config="$(block "${kafka}" "config:")"
  has_line "${config}" "allow.everyone.if.no.acl.found: false"
  lacks "${kafka}" "allow.everyone.if.no.acl.found: true"
  lacks "${kafka}" "super.users"
  listener="$(block "${kafka}" "listeners:")"
  has_line "${listener}" "port: 9093"
  has_line "${listener}" "tls: true"
  block_has "${listener}" "authentication:" "type: scram-sha-512"
}

@test "the state topic has one partition, three replicas and each setting of section 9.1" {
  topic="$(manifest strimzi/kafkatopics.yaml KafkaTopic iam.policy.state.v1)"
  has_line "${topic}" "strimzi.io/cluster: iam"
  has_line "${topic}" "topicName: iam.policy.state.v1"
  [ "$(value_of "${topic}" partitions)" = "1" ]
  [ "$(value_of "${topic}" replicas)" = "3" ]
  config="$(block "${topic}" "config:")"
  has_line "${config}" "cleanup.policy: compact"
  has_line "${config}" "min.insync.replicas: 2"
  has_line "${config}" "message.timestamp.type: LogAppendTime"
  has_line "${config}" "min.compaction.lag.ms: 3600000"
  has_line "${config}" "max.compaction.lag.ms: 86400000"
  has_line "${config}" "delete.retention.ms: 604800000"
  has_line "${config}" "max.message.bytes: 1048576"
  has_line "${config}" "segment.bytes: 67108864"
  has_line "${config}" "segment.ms: 3600000"
  has_line "${config}" "min.cleanable.dirty.ratio: 0.1"
  has_line "${config}" "unclean.leader.election.enable: false"
  [ "$(grep -c . <<<"${config}")" = "11" ]
}

@test "the events topic deletes after seven days with three replicas" {
  topic="$(manifest strimzi/kafkatopics.yaml KafkaTopic iam.events.v1)"
  has_line "${topic}" "strimzi.io/cluster: iam"
  [ "$(value_of "${topic}" partitions)" = "1" ]
  [ "$(value_of "${topic}" replicas)" = "3" ]
  config="$(block "${topic}" "config:")"
  has_line "${config}" "cleanup.policy: delete"
  has_line "${config}" "retention.ms: 604800000"
  [ "$(grep -c . <<<"${config}")" = "2" ]
}

@test "only iam-control may write the IAM topics" {
  control="$(manifest strimzi/kafkausers.yaml KafkaUser iam-control)"
  has_line "$(acl_ops "${control}" topic iam.policy.state.v1)" "[Write, Describe, DescribeConfigs, Read]"
  has_line "$(acl_ops "${control}" topic iam.events.v1)" "[Write, Describe, DescribeConfigs]"
  for user in iam-gateway iam-gateway-bootstrap notification-service; do
    doc="$(manifest strimzi/kafkausers.yaml KafkaUser "${user}")"
    for topic in iam.policy.state.v1 iam.events.v1; do
      ops="$(acl_ops "${doc}" topic "${topic}")"
      lacks "${ops}" Write
      lacks "${ops}" Alter
      lacks "${ops}" All
    done
  done
}

@test "iam-control reads the state topic by assign and holds DescribeConfigs on the cluster" {
  control="$(manifest strimzi/kafkausers.yaml KafkaUser iam-control)"
  has_line "$(acl_ops "${control}" topic iam.policy.state.v1)" "[Write, Describe, DescribeConfigs, Read]"
  [ "$(grep -c -E '^ *type: group$' <<<"${control}")" = "1" ]
  has_line "$(acl_ops "${control}" group iam-control-user-events)" "[Read]"
  has_line "$(acl_ops "${control}" cluster)" "[IdempotentWrite, Describe, DescribeConfigs]"
  has_line "$(acl_ops "${control}" transactionalId iam-relay)" "[Write, Describe]"
  has_line "$(acl_ops "${control}" topic user.events.v1)" "[Read, Describe]"
  block_has "${control}" "authentication:" "type: scram-sha-512"
}

@test "both gateway principals may only read and describe the state topic" {
  for user in iam-gateway iam-gateway-bootstrap; do
    doc="$(manifest strimzi/kafkausers.yaml KafkaUser "${user}")"
    [ "$(acl_count "${doc}")" = "1" ]
    has_line "$(acl_ops "${doc}" topic iam.policy.state.v1)" "[Read, Describe, DescribeConfigs]"
    block_has "${doc}" "authentication:" "type: scram-sha-512"
    lacks "${doc}" "type: group"
    lacks "${doc}" "type: cluster"
  done
}

@test "the notification service reads and describes the events topic and notifications only" {
  doc="$(manifest strimzi/kafkausers.yaml KafkaUser notification-service)"
  [ "$(acl_count "${doc}")" = "2" ]
  has_line "$(acl_ops "${doc}" topic iam.events.v1)" "[Read, Describe]"
  has_line "$(acl_ops "${doc}" topic notifications)" "[Read, Describe]"
}

@test "only iam-gateway-bootstrap carries a quota" {
  [ "$(grep -c "consumerByteRate" "${dir}/strimzi/kafkausers.yaml")" = "1" ]
  [ "$(grep -c -E "^ *(quotas|producerByteRate|requestPercentage|controllerMutationRate):" "${dir}/strimzi/kafkausers.yaml")" = "1" ]
  bootstrap="$(manifest strimzi/kafkausers.yaml KafkaUser iam-gateway-bootstrap)"
  block_has "${bootstrap}" "quotas:" "consumerByteRate: 33554432"
  for user in iam-control iam-gateway notification-service; do
    doc="$(manifest strimzi/kafkausers.yaml KafkaUser "${user}")"
    lacks "${doc}" "quotas:"
  done
}

@test "the negative-probe principal iam-control-probe is a SCRAM user without any ACL" {
  doc="$(manifest strimzi/kafkausers.yaml KafkaUser iam-control-probe)"
  has_line "${doc}" "strimzi.io/cluster: iam"
  block_has "${doc}" "authentication:" "type: scram-sha-512"
  [ "$(acl_count "${doc}")" = "0" ]
  lacks "${doc}" "authorization:"
  lacks "${doc}" "acls:"
  lacks "${doc}" "quotas:"
}

@test "every KafkaUser belongs to the cluster iam" {
  [ "$(grep -c "^kind: KafkaUser$" "${dir}/strimzi/kafkausers.yaml")" = "5" ]
  [ "$(grep -c "strimzi.io/cluster: iam$" "${dir}/strimzi/kafkausers.yaml")" = "5" ]
}

@test "Kafka 4.0.0 runs with metadata version 4.0-IV3 and the default rebalance protocols" {
  kafka="$(manifest strimzi/kafka.yaml Kafka iam)"
  [ "$(value_of "${kafka}" version)" = "4.0.0" ]
  [ "$(value_of "${kafka}" metadataVersion)" = "4.0-IV3" ]
  config="$(block "${kafka}" "config:" | grep -v -E '^ *#')"
  lacks "${config}" "group.coordinator.rebalance.protocols"
  lacks "${config}" "group.consumer.migration.policy"
}

@test "the entity operators are written as { } and kept by prettier-ignore lines" {
  kafka="$(manifest strimzi/kafka.yaml Kafka iam)"
  operators="$(block "${kafka}" "entityOperator:")"
  has_line "${operators}" "topicOperator: { }"
  has_line "${operators}" "userOperator: { }"
  [ "$(grep -c "# prettier-ignore" <<<"${operators}")" = "2" ]
  [ "$(grep -B1 -E "^ *(topicOperator|userOperator): \{ \}$" <<<"${operators}" | grep -c "# prettier-ignore")" = "2" ]
}

@test "Valkey runs one primary and two replicas with Sentinel, one pod per zone" {
  sts="$(manifest valkey/statefulset.yaml StatefulSet iam-valkey)"
  [ "$(value_of "${sts}" replicas)" = "3" ]
  spread="$(block "${sts}" "topologySpreadConstraints:")"
  has_line "${spread}" "- maxSkew: 1"
  has_line "${spread}" "topologyKey: topology.kubernetes.io/zone"
  has_line "${spread}" "whenUnsatisfiable: DoNotSchedule"
  has_line "${sts}" "- name: valkey"
  has_line "${sts}" "- name: sentinel"
  has_line "${sts}" "containerPort: 26379"
  config="$(manifest valkey/configmap.yaml ConfigMap valkey-config)"
  has_line "${config}" "sentinel monitor iam iam-valkey-0.iam-valkey.valkey.svc 6379 2"
}

@test "Valkey mounts the optional TLS Secret read-only into both containers and every empty map is written { }" {
  sts="$(manifest valkey/statefulset.yaml StatefulSet iam-valkey)"
  volumes="$(block "${sts}" "volumes:")"
  tls="$(block "${volumes}" "- name: tls")"
  has_line "${tls}" "secretName: valkey-tls"
  has_line "${tls}" "optional: true # until the ConfigMap carries the TLS directives; remove it then"
  has_line "${tls}" "defaultMode: 288 # octal 0440: the group of the pod (fsGroup 999) reads the key, nobody writes it"
  [ "$(grep -c "mountPath: /etc/valkey-tls" <<<"${sts}")" = "2" ]
  [ "$(grep -A1 "mountPath: /etc/valkey-tls" <<<"${sts}" | grep -c "readOnly: true")" = "2" ]
  has_line "${sts}" "containerPort: 6380"
  has_line "${sts}" "containerPort: 26380"
  has_line "${volumes}" "emptyDir: { }"
  [ "$(grep -B1 -F "emptyDir: { }" <<<"${volumes}" | grep -c "# prettier-ignore")" = "1" ]
}

@test "the Sentinel start script copies its configuration with cat, never cp, and then appends the secrets" {
  config="$(manifest valkey/configmap.yaml ConfigMap valkey-config)"
  has_line "${config}" "cat /etc/valkey/sentinel.conf > /tmp/sentinel.conf"
  lacks "${config}" "cp /etc/valkey/sentinel.conf"
  has_line "${config}" "exec valkey-sentinel /tmp/sentinel.conf"
}

@test "Valkey takes its password from a Secret and admits the gateway pods only" {
  sts="$(manifest valkey/statefulset.yaml StatefulSet iam-valkey)"
  has_line "${sts}" "name: valkey-auth"
  lacks "${sts}" "value: "
  policy="$(manifest valkey/networkpolicy.yaml NetworkPolicy iam-valkey-ingress)"
  has_line "${policy}" "kubernetes.io/metadata.name: iam"
  has_line "${policy}" "app.kubernetes.io/part-of: iam-gateway"
  has_line "${policy}" "policyTypes: [Ingress]"
  [ "$(grep -c "namespaceSelector" <<<"${policy}")" = "1" ]
  lacks "${policy}" "ipBlock"
}

@test "Loki keeps the access lane 90 days and the audit lane 400 days with structured metadata" {
  file="${dir}/loki/configmap.yaml"
  has_line "$(cat "${file}")" "allow_structured_metadata: true"
  has_line "$(cat "${file}")" "retention_enabled: true"
  has_line "$(cat "${file}")" "replication_factor: 3"
  access="$(awk '/selector: .\{lane="access"\}./ { found = 1; next } found && /period:/ { print $2; exit }' "${file}")"
  audit="$(awk '/selector: .\{lane="audit"\}./ { found = 1; next } found && /period:/ { print $2; exit }' "${file}")"
  [ "${access}" = "2160h" ]
  [ "${audit}" = "9600h" ]
  [ "$((2160 / 24))" = "90" ]
  [ "$((9600 / 24))" = "400" ]
}

@test "the Loki push API admits the gateway pods and Alloy, the query frontend iam-control only" {
  push="$(manifest loki/networkpolicy.yaml NetworkPolicy loki-distributor-ingress)"
  has_line "${push}" "app.kubernetes.io/part-of: iam-gateway"
  has_line "${push}" "kubernetes.io/metadata.name: alloy"
  query="$(manifest loki/networkpolicy.yaml NetworkPolicy loki-query-frontend-ingress)"
  has_line "${query}" "app.kubernetes.io/name: iam-control"
  lacks "${query}" "iam-gateway"
}

@test "Loki denies all ingress by default and admits its own components on the HTTP, gRPC and memberlist ports" {
  deny="$(manifest loki/networkpolicy.yaml NetworkPolicy default-deny-ingress)"
  has_line "${deny}" "podSelector: { }"
  has_line "${deny}" "policyTypes: [Ingress]"
  lacks "${deny}" "ingress:"
  internal="$(manifest loki/networkpolicy.yaml NetworkPolicy loki-internal)"
  has_line "${internal}" "podSelector: { }"
  for port in 3100 9095 7946; do
    has_line "${internal}" "port: ${port}"
  done
  lacks "${internal}" namespaceSelector
  lacks "${internal}" ipBlock
}

@test "Alloy may read pods and pod logs in namespace iam only, through a Role and no ClusterRole" {
  role="$(manifest alloy/rbac.yaml Role alloy)"
  has_line "${role}" "namespace: iam"
  has_line "${role}" "resources: [pods]"
  has_line "${role}" "resources: [pods/log]"
  has_line "${role}" "verbs: [get, list, watch]"
  has_line "${role}" "verbs: [get]"
  [ "$(grep -c "resources:" <<<"${role}")" = "2" ]
  binding="$(manifest alloy/rbac.yaml RoleBinding alloy)"
  has_line "${binding}" "namespace: iam"
  has_line "$(block "${binding}" "subjects:")" "namespace: alloy"
  run grep -rEn "^kind: (ClusterRole|ClusterRoleBinding)$" "${dir}"
  [ "${status}" -ne 0 ]
}

@test "the Alloy pipeline sets only the five fixed labels" {
  config="$(manifest alloy/configmap.yaml ConfigMap alloy-config)"
  static="$(block "$(block "${config}" "stage.static_labels {")" "values = {")"
  dynamic="$(block "$(block "${config}" "stage.labels {")" "values = {")"
  [ "$(keys_of "${static}")" = "app env " ]
  [ "$(keys_of "${dynamic}")" = "decision lane upstream " ]
  has_line "${config}" 'values = ["app", "env", "lane", "decision", "upstream"]'
  has_line "${config}" 'app = "iam-gateway",'
}

@test "Alloy parses the JSON lines of the gateway on every node and needs no privileges" {
  config="$(manifest alloy/configmap.yaml ConfigMap alloy-config)"
  has_line "${config}" "stage.json {"
  has_line "${config}" 'regex         = "iam-gateway"'
  has_line "${config}" 'regex         = sys.env("NODE_NAME")'
  ds="$(manifest alloy/daemonset.yaml DaemonSet alloy)"
  has_line "${ds}" "runAsNonRoot: true"
  has_line "${ds}" "allowPrivilegeEscalation: false"
  has_line "${ds}" "readOnlyRootFilesystem: true"
  lacks "${ds}" "hostPath"
  lacks "${ds}" "privileged: true"
}

@test "the platform resources hold no Secret and every resource carries its namespace" {
  run grep -rn -E "^kind: Secret$" "${dir}"
  [ "${status}" -ne 0 ]
  for file in strimzi/kafka.yaml strimzi/kafkatopics.yaml strimzi/kafkausers.yaml; do
    [ "$(grep -c "^  namespace: kafka$" "${dir}/${file}")" = "$(grep -c "^kind: " "${dir}/${file}")" ]
  done
  [ "$(grep -c "^  namespace: valkey$" "${dir}/valkey/statefulset.yaml")" = "1" ]
  [ "$(grep -c "^  namespace: loki$" "${dir}/loki/configmap.yaml")" = "1" ]
  [ "$(grep -c "^  namespace: alloy$" "${dir}/alloy/daemonset.yaml")" = "1" ]
}

@test "ADR 0029 is indexed and operations.md notes the raised containerLogMaxSize" {
  grep -Fq "(0029-kafka-on-strimzi-and-the-configuration-gates.md)" "${REPO_ROOT}/docs/adr/README.md"
  [ -f "${REPO_ROOT}/docs/adr/0029-kafka-on-strimzi-and-the-configuration-gates.md" ]
  grep -Fq "containerLogMaxSize" "${REPO_ROOT}/docs/operations.md"
}
