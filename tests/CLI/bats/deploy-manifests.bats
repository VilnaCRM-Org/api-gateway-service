#!/usr/bin/env bats
# Checks of the reference manifests under deploy/kubernetes/ (Story 15.3, FR-88, NFR-39, architecture.md section 17).
# The manifests are plain, already-rendered YAML, so the invariants are read with grep, sed and awk: no renderer
# (kustomize, kubectl, yq) is needed on the host. The strict yamllint run of lint-yaml covers the syntax.
#
# The helpers below read one YAML document of a file (manifest), the lines nested below a key (block) and the
# value of a key (value_of). The manifests are formatted by Prettier, so a block ends at the first line that is
# indented no deeper than its opening line.

bats_require_minimum_version 1.8.0
load test_helper

# bats file_tags=repository

setup() {
  _common_setup
  dir="${REPO_ROOT}/deploy/kubernetes"
}

# The YAML document of <file> with the given kind and metadata name, and optionally the metadata namespace.
manifest() {
  awk -v kind="$2" -v name="$3" -v ns="${4:-}" '
    function flush() {
      if (doc != "" && hit_kind && hit_name && (ns == "" || hit_ns)) {
        printf "%s", doc
        found = 1
      }
      doc = ""
      hit_kind = 0
      hit_name = 0
      hit_ns = 0
    }
    /^---$/ { flush(); next }
    { doc = doc $0 "\n" }
    $0 == "kind: " kind { hit_kind = 1 }
    $0 == "  name: " name { hit_name = 1 }
    $0 == "  namespace: " ns { hit_ns = 1 }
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

# Succeeds when <text> holds the line <expected>, ignoring its indentation and a leading "- " of a list item.
has_line() {
  if ! sed -E 's/^ +//; s/^- //' <<<"$1" | grep -Fxq -- "$2"; then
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

# The items of an env list that start at "- name: <NAME>", with the <extra> lines that follow.
env_item() {
  local text
  text="$(sed -E 's/^ +//' <<<"$1" | grep -A"$3" -Fx -- "- name: $2")" || return 1
  tr '\n' ' ' <<<"${text}" | sed -E 's/ +$//'
}

# The list items of <text> that start with <opener> (for example "- maxSkew") and contain <needle>.
list_item() {
  awk -v opener="$2" -v needle="$3" '
    function trim(s) { sub(/^ +/, "", s); return s }
    function flush() {
      if (index(item, needle) > 0) {
        printf "%s", item
      }
      item = ""
    }
    index(trim($0), opener) == 1 { flush() }
    { item = item $0 "\n" }
    END { flush() }
  ' <<<"$1"
}

# The lines of an ingress or egress rule (opened by <opener>) that opens <port>, from the document in <text>.
rule_for_port() {
  awk -v opener="$2" -v port="$3" '
    function flush() {
      if (rule ~ ("port: " port "\n")) {
        printf "%s", rule
      }
      rule = ""
    }
    $0 == opener { flush() }
    { rule = rule $0 "\n" }
    END { flush() }
  ' <<<"$1"
}

# --- The gateway Deployment --------------------------------------------------------------------------------

@test "gateway: CPU request and limit with TOKIO_WORKER_THREADS equal to the limit, memory request equal to the limit" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  resources="$(block "${output}" resources:)"
  requests="$(block "${resources}" requests:)"
  limits="$(block "${resources}" limits:)"
  has_line "${requests}" "cpu: '1'"
  has_line "${limits}" "cpu: '2'"
  memory_request="$(value_of "${requests}" memory)"
  memory_limit="$(value_of "${limits}" memory)"
  [[ "${memory_request}" == "2Gi" ]]  # unchanged: the 1,000,000-user measurement of Story 9.4 needs it
  [[ "${memory_request}" == "${memory_limit}" ]]
  env="$(block "${output}" env:)"
  [[ "$(env_item "${env}" TOKIO_WORKER_THREADS 1)" == "- name: TOKIO_WORKER_THREADS value: '2'" ]]
}

@test "gateway: the runtime threads, the downward API and the shared hard bound" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  env="$(block "${output}" env:)"
  [[ "$(env_item "${env}" TOKIO_WORKER_THREADS 1)" == "- name: TOKIO_WORKER_THREADS value: '2'" ]]
  [[ "$(env_item "${env}" POD_NAME 3)" == "- name: POD_NAME valueFrom: fieldRef: fieldPath: metadata.name" ]]
  [[ "$(env_item "${env}" POD_NAMESPACE 3)" == "- name: POD_NAMESPACE valueFrom: fieldRef: fieldPath: metadata.namespace" ]]
  [[ "$(env_item "${env}" FRESHNESS_HARD_BOUND 4)" == "- name: FRESHNESS_HARD_BOUND valueFrom: configMapKeyRef: name: iam-fleet key: FRESHNESS_HARD_BOUND" ]]
}

@test "gateway: the Deployment and its pods carry the fleet label, and no replica count is set" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  deployment="${output}"
  block_has "${deployment}" labels: "app.kubernetes.io/part-of: iam-gateway"
  template="$(block "${deployment}" template:)"
  block_has "${template}" labels: "app.kubernetes.io/part-of: iam-gateway"
  selector="$(block "${deployment}" selector:)"
  block_has "${selector}" matchLabels: "app.kubernetes.io/part-of: iam-gateway"
  lacks "${deployment}" "replicas:"
}

@test "gateway: the startup, readiness and liveness probes use the probe port with the settings of section 17.5" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  startup="$(block "${output}" startupProbe:)"
  block_has "${startup}" httpGet: "path: /internal/startup"
  block_has "${startup}" httpGet: "port: 9092"
  has_line "${startup}" "periodSeconds: 2"
  has_line "${startup}" "failureThreshold: 150"
  readiness="$(block "${output}" readinessProbe:)"
  block_has "${readiness}" httpGet: "path: /internal/ready"
  block_has "${readiness}" httpGet: "port: 9092"
  has_line "${readiness}" "periodSeconds: 2"
  has_line "${readiness}" "failureThreshold: 1"
  liveness="$(block "${output}" livenessProbe:)"
  block_has "${liveness}" httpGet: "path: /ping"
  block_has "${liveness}" httpGet: "port: 9092"
  has_line "${liveness}" "periodSeconds: 5"
  has_line "${liveness}" "failureThreshold: 3"
}

@test "gateway: the preStop hook is an exec of service drain and the termination grace is 90 seconds" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  prestop="$(block "$(block "${output}" lifecycle:)" preStop:)"
  has_line "${prestop}" "exec:"
  has_line "${prestop}" "command: [/app/service, drain]"
  lacks "${prestop}" httpGet
  lacks "${prestop}" sleep
  has_line "${output}" "terminationGracePeriodSeconds: 90"
}

@test "gateway: rolling update, ready seconds, zone and host spread and the gateway node pool toleration" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  deployment="${output}"
  has_line "${deployment}" "minReadySeconds: 15"
  update="$(block "${deployment}" rollingUpdate:)"
  has_line "${update}" "maxSurge: 3"
  has_line "${update}" "maxUnavailable: 0"
  spread="$(block "${deployment}" topologySpreadConstraints:)"
  zone="$(list_item "${spread}" "- maxSkew" "topology.kubernetes.io/zone")"
  has_line "${zone}" "maxSkew: 1"
  has_line "${zone}" "whenUnsatisfiable: DoNotSchedule"
  has_line "${zone}" "minDomains: 3"
  host="$(list_item "${spread}" "- maxSkew" "kubernetes.io/hostname")"
  has_line "${host}" "maxSkew: 1"
  has_line "${host}" "whenUnsatisfiable: ScheduleAnyway"
  has_line "${zone}" "matchLabelKeys: [pod-template-hash]"
  has_line "${host}" "matchLabelKeys: [pod-template-hash]"
  tolerations="$(block "${deployment}" tolerations:)"
  has_line "${tolerations}" "key: vilnacrm.io/dedicated"
  has_line "${tolerations}" "value: iam-gateway"
  has_line "${tolerations}" "effect: NoSchedule"
}

@test "gateway: the probe port 9092 and the four listener ports are the only container ports" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  ports="$(block "${output}" ports:)"
  for port in 8443 8444 9090 9091 9092; do
    has_line "${ports}" "containerPort: ${port}"
  done
  [[ "$(grep -c 'containerPort:' <<<"${ports}")" == "5" ]]
}

# --- The Services -------------------------------------------------------------------------------------------

@test "service iam-gateway: an NLB with IP targets, Proxy Protocol v2, cross-zone off and the readiness health check" {
  run manifest service-iam-gateway.yaml Service iam-gateway iam
  assert_success
  service="${output}"
  annotations="$(block "${service}" annotations:)"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-type: external"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-nlb-target-type: ip"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-scheme: internet-facing"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-healthcheck-path: /internal/ready"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-healthcheck-port: '9092'"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-healthcheck-interval: '5'"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-healthcheck-healthy-threshold: '2'"
  has_line "${annotations}" "service.beta.kubernetes.io/aws-load-balancer-healthcheck-unhealthy-threshold: '2'"
  group="$(grep 'target-group-attributes:' <<<"${annotations}")"
  [[ "${group}" == *"proxy_protocol_v2.enabled=true"* ]]
  [[ "${group}" == *"deregistration_delay.timeout_seconds=120"* ]]
  [[ "${group}" == *"deregistration_delay.connection_termination.enabled=true"* ]]
  load_balancer="$(grep 'aws-load-balancer-attributes:' <<<"${annotations}")"
  [[ "${load_balancer}" == *"load_balancing.cross_zone.enabled=false"* ]]
  has_line "${service}" "type: LoadBalancer"
  ports="$(block "${service}" ports:)"
  has_line "${ports}" "port: 443"
  has_line "${ports}" "targetPort: 8443"
  [[ "$(grep -c 'port:' <<<"${ports}")" == "1" ]]
}

@test "services: decision, internal and mesh are ClusterIP Services that expose only their own port" {
  declare -A expected=([iam-gateway-decision]=9091 [iam-gateway-internal]=9090 [iam-gateway-mesh]=8444)
  for name in "${!expected[@]}"; do
    run manifest "service-${name}.yaml" Service "${name}" iam
    assert_success
    has_line "${output}" "type: ClusterIP"
    ports="$(block "${output}" ports:)"
    has_line "${ports}" "port: ${expected[${name}]}"
    has_line "${ports}" "targetPort: ${expected[${name}]}"
    [[ "$(grep -c 'port:' <<<"${ports}")" == "1" ]]
    lacks "${output}" "clusterIP: None"
  done
}

@test "service iam-gateway-peers: headless on 9090 and without not-ready addresses" {
  run manifest service-iam-gateway-peers.yaml Service iam-gateway-peers iam
  assert_success
  has_line "${output}" "clusterIP: None"
  has_line "${output}" "publishNotReadyAddresses: false"
  ports="$(block "${output}" ports:)"
  has_line "${ports}" "port: 9090"
  [[ "$(grep -c 'port:' <<<"${ports}")" == "1" ]]
}

@test "service iam-control: ClusterIP on port 80 to the application port" {
  run manifest service-iam-control.yaml Service iam-control iam
  assert_success
  has_line "${output}" "type: ClusterIP"
  ports="$(block "${output}" ports:)"
  has_line "${ports}" "port: 80"
  has_line "${ports}" "targetPort: 8081"
  run manifest control-deployment.yaml Deployment iam-control iam
  assert_success
  env="$(block "${output}" env:)"
  [[ "$(env_item "${env}" APP_PORT 1)" == "- name: APP_PORT value: '8081'" ]]
}

# --- The control plane --------------------------------------------------------------------------------------

@test "control: two pods, one extra during a rollout, and 1 CPU and 512 MiB requested" {
  run manifest control-deployment.yaml Deployment iam-control iam
  assert_success
  has_line "${output}" "replicas: 2"
  update="$(block "${output}" rollingUpdate:)"
  has_line "${update}" "maxSurge: 1"
  has_line "${update}" "maxUnavailable: 0"
  requests="$(block "$(block "${output}" resources:)" requests:)"
  has_line "${requests}" "cpu: '1'"
  has_line "${requests}" "memory: 512Mi"
  limits="$(block "$(block "${output}" resources:)" limits:)"
  lacks "${limits}" cpu
}

@test "both Deployments read FRESHNESS_HARD_BOUND from the same key of the ConfigMap iam-fleet" {
  hard_bound_item="- name: FRESHNESS_HARD_BOUND valueFrom: configMapKeyRef: name: iam-fleet key: FRESHNESS_HARD_BOUND"
  for file in gateway-deployment.yaml control-deployment.yaml; do
    name="${file%-deployment.yaml}"
    run manifest "${file}" Deployment "iam-${name}" iam
    assert_success
    env="$(block "${output}" env:)"
    [[ "$(env_item "${env}" FRESHNESS_HARD_BOUND 4)" == "${hard_bound_item}" ]]
  done
  run manifest configmap-iam-fleet.yaml ConfigMap iam-fleet iam
  assert_success
  has_line "$(block "${output}" data:)" "FRESHNESS_HARD_BOUND: 15s"
}

@test "jobs: iam-migrate runs the migrations and iam-bootstrap passes --iam-host" {
  run manifest job-iam-migrate.yaml Job iam-migrate iam
  assert_success
  has_line "${output}" "args: [migrate]"
  run manifest job-iam-bootstrap.yaml Job iam-bootstrap iam
  assert_success
  args="$(block "${output}" args:)"
  has_line "${args}" "iam-bootstrap"
  has_line "${args}" "--iam-host"
  has_line "${args}" "--admin-user"
}

# --- Autoscaling, disruption budgets ------------------------------------------------------------------------

@test "hpa: 6 to 9 replicas at 40% of the pod's CPU requests, scale-up 3 pods per minute, scale-down 1 pod per 2 minutes after 600 seconds" {
  run manifest hpa-iam-gateway.yaml HorizontalPodAutoscaler iam-gateway iam
  assert_success
  hpa="${output}"
  has_line "${hpa}" "minReplicas: 6"
  has_line "${hpa}" "maxReplicas: 9"
  has_line "${hpa}" "name: iam-gateway"
  metric="$(block "${hpa}" metrics:)"
  has_line "${metric}" "name: cpu"
  has_line "${metric}" "averageUtilization: 40"
  up="$(block "$(block "${hpa}" behavior:)" scaleUp:)"
  has_line "${up}" "value: 3"
  has_line "${up}" "periodSeconds: 60"
  down="$(block "$(block "${hpa}" behavior:)" scaleDown:)"
  has_line "${down}" "stabilizationWindowSeconds: 600"
  has_line "${down}" "value: 1"
  has_line "${down}" "periodSeconds: 120"
}

@test "pod disruption budgets: maxUnavailable 1 for the gateway and minAvailable 1 for the control plane" {
  run manifest poddisruptionbudgets.yaml PodDisruptionBudget iam-gateway iam
  assert_success
  has_line "${output}" "maxUnavailable: 1"
  lacks "${output}" minAvailable
  run manifest poddisruptionbudgets.yaml PodDisruptionBudget iam-control iam
  assert_success
  has_line "${output}" "minAvailable: 1"
  lacks "${output}" maxUnavailable
}

# --- RBAC ---------------------------------------------------------------------------------------------------

@test "rbac: the gateway may only get, list and watch EndpointSlices, in the upstream namespaces and in iam" {
  for namespace in iam user-service core-service; do
    run manifest rbac.yaml Role iam-gateway-endpointslices "${namespace}"
    assert_success
    has_line "${output}" "resources: [endpointslices]"
    has_line "${output}" "verbs: [get, list, watch]"
    has_line "${output}" "apiGroups: [discovery.k8s.io]"
    [[ "$(grep -c 'resources:' <<<"${output}")" == "1" ]]
    run manifest rbac.yaml RoleBinding iam-gateway-endpointslices "${namespace}"
    assert_success
    has_line "$(block "${output}" subjects:)" "name: iam-gateway"
  done
}

@test "rbac: the control plane may only get and list pods in namespace iam" {
  run manifest rbac.yaml Role iam-control-pods iam
  assert_success
  has_line "${output}" "resources: [pods]"
  has_line "${output}" "verbs: [get, list]"
  [[ "$(grep -c 'resources:' <<<"${output}")" == "1" ]]
  run manifest rbac.yaml RoleBinding iam-control-pods iam
  assert_success
  has_line "$(block "${output}" subjects:)" "name: iam-control"
}

@test "rbac: nothing is cluster-wide" {
  run grep -rEn '^kind: ClusterRole' "${dir}"
  assert_failure
}

# --- Network policies ---------------------------------------------------------------------------------------

@test "network policy: traffic in namespace iam is denied by default" {
  run manifest networkpolicies.yaml NetworkPolicy default-deny iam
  assert_success
  has_line "${output}" "podSelector: { }"
  has_line "${output}" "policyTypes: [Ingress, Egress]"
  lacks "${output}" "ingress:"
  lacks "${output}" "egress:"
}

@test "network policy: iam-control admits ingress only from gateway pods and Jobs" {
  run manifest networkpolicies.yaml NetworkPolicy iam-control-ingress iam
  assert_success
  has_line "${output}" "policyTypes: [Ingress]"
  from="$(block "${output}" ingress:)"
  has_line "${from}" "app.kubernetes.io/part-of: iam-gateway"
  has_line "${from}" "app.kubernetes.io/component: job"
  lacks "${from}" namespaceSelector
  lacks "${from}" ipBlock
  [[ "$(grep -c 'podSelector:' <<<"${from}")" == "2" ]]
}

@test "network policy: each gateway port admits only its own callers" {
  run manifest networkpolicies.yaml NetworkPolicy iam-gateway-ingress iam
  assert_success
  policy="${output}"
  [[ "$(grep -c '^ *port: ' <<<"${policy}")" == "5" ]]
  opener="    - from:"

  rule="$(rule_for_port "${policy}" "${opener}" 8443)"
  has_line "${rule}" "cidr: 10.0.0.0/24"
  lacks "${rule}" namespaceSelector
  lacks "${rule}" podSelector

  rule="$(rule_for_port "${policy}" "${opener}" 9090)"
  has_line "${rule}" "app.kubernetes.io/name: iam-control"
  has_line "${rule}" "app.kubernetes.io/part-of: iam-gateway"
  lacks "${rule}" namespaceSelector
  lacks "${rule}" ipBlock

  rule="$(rule_for_port "${policy}" "${opener}" 9091)"
  has_line "${rule}" "vilnacrm.io/iam-role: decision-caller"
  lacks "${rule}" ipBlock
  lacks "${rule}" podSelector

  rule="$(rule_for_port "${policy}" "${opener}" 9092)"
  has_line "${rule}" "cidr: 10.0.0.0/24"
  has_line "${rule}" "kubernetes.io/metadata.name: monitoring"
  lacks "${rule}" podSelector

  rule="$(rule_for_port "${policy}" "${opener}" 8444)"
  has_line "${rule}" "vilnacrm.io/iam-role: microservice"
  lacks "${rule}" ipBlock
  lacks "${rule}" podSelector
}

@test "network policy: gateway egress reaches gateway pods on 9090 and never PostgreSQL" {
  run manifest networkpolicies.yaml NetworkPolicy iam-gateway-egress iam
  assert_success
  policy="${output}"
  rule="$(rule_for_port "${policy}" "    - to:" 9090)"
  has_line "${rule}" "app.kubernetes.io/part-of: iam-gateway"
  lacks "${policy}" "port: 5432"
  has_line "${policy}" "policyTypes: [Egress]"
  # SX-01: the seeded IAM upstream is iam-control, reached on the container port of its Service.
  rule="$(rule_for_port "${policy}" "    - to:" 8081)"
  has_line "${rule}" "app.kubernetes.io/name: iam-control"
  has_line "${rule}" "protocol: TCP"
  lacks "${rule}" namespaceSelector
  lacks "${rule}" ipBlock
  run manifest networkpolicies.yaml NetworkPolicy iam-control-egress iam
  assert_success
  rule="$(rule_for_port "${output}" "    - to:" 5432)"
  has_line "${rule}" "cidr: 10.0.0.0/8"
}

@test "network policy: upstream namespaces admit ingress only from gateway pods" {
  for namespace in user-service core-service; do
    run manifest networkpolicies-upstream.yaml NetworkPolicy default-deny-ingress "${namespace}"
    assert_success
    has_line "${output}" "policyTypes: [Ingress]"
    lacks "${output}" "ingress:"
    run manifest networkpolicies-upstream.yaml NetworkPolicy allow-ingress-from-iam-gateway "${namespace}"
    assert_success
    from="$(block "${output}" ingress:)"
    has_line "${from}" "kubernetes.io/metadata.name: iam"
    has_line "${from}" "app.kubernetes.io/part-of: iam-gateway"
    lacks "${from}" ipBlock
    [[ "$(grep -c -- '- from:' <<<"${from}")" == "1" ]]
  done
}

# --- Secrets and the shape of the directory -----------------------------------------------------------------

@test "secrets are referenced and mounted, and no Secret object is committed" {
  run grep -rEn '^kind: Secret$|^stringData:|^type: Opaque' "${dir}"
  assert_failure
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  volumes="$(block "${output}" volumes:)"
  has_line "${volumes}" "secretName: iam-gateway-tls"
  has_line "${volumes}" "secretName: iam-jwt-public-keys"
  has_line "${volumes}" "secretName: iam-cluster-ca-cert"
  lacks "${output}" "mountPath: /etc/service/database"
  lacks "${output}" DATABASE_URL
}

@test "the directory is plain YAML: no Kustomize overlay and no renderer input" {
  run find "${dir}" -type f \( -iname 'kustomization*' -o -name 'Chart.yaml' -o -name '*.tpl' -o -name '*.jsonnet' \)
  assert_success
  assert_output ''
  run grep -rIl -e 'kind: Kustomization' -e 'bases:' -e 'resources:.*\.\./' -e '{{' "${dir}" --include='*.yaml'
  assert_failure
}

@test "every manifest file of the directory is a YAML file that ends with a newline" {
  run find "${dir}" -maxdepth 1 -type f ! -name '*.yaml'
  assert_success
  assert_output ''
  for file in "${dir}"/*.yaml; do
    [[ "$(tail -c 1 "${file}" | od -An -tx1)" == " 0a" ]]
  done
}

@test "ADR 0028 exists and is indexed" {
  assert_file_exist "${REPO_ROOT}/docs/adr/0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md"
  run grep -F '(0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md)' "${REPO_ROOT}/docs/adr/README.md"
  assert_success
}


# --- The federation router sidecar (Story 9.1 of issue #27, ADR 0034) ----------------------------------------

# The item of the list <text> (a containers or initContainers block) whose first line is "- name: <name>"; items
# are split at the indentation of the first list item only, so the nested lists of a container stay in it.
container_item() {
  awk -v name="$2" '
    function indent(s) { match(s, /^ */); return RLENGTH }
    function trim(s) { sub(/^ +/, "", s); return s }
    function flush() {
      if (hit) {
        printf "%s", item
      }
      item = ""
      hit = 0
    }
    base == "" && trim($0) ~ /^- / { base = indent($0) }
    base != "" && indent($0) == base && trim($0) ~ /^- / {
      flush()
      hit = (trim($0) == "- name: " name)
    }
    { item = item $0 "\n" }
    END { flush() }
  ' <<<"$1"
}

@test "router: a native sidecar after a placeholder step, on the release image of its own Dockerfile" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  init="$(block "${output}" initContainers:)"
  [[ "$(grep -cE '^ *- name: ' <<<"$(grep -E "^ {8}- name: " <<<"${init}")")" == "2" ]]
  first="$(grep -m 1 -E '^ *- name: ' <<<"${init}" | sed -E 's/^ +//')"
  [[ "${first}" == "- name: supergraph-placeholder" ]]
  router="$(container_item "${init}" federation-router)"
  [[ -n "${router}" ]]
  has_line "${router}" "restartPolicy: Always"
  image="$(value_of "${router}" image)"
  [[ "${image}" =~ ^ghcr\.io/vilnacrm-org/api-gateway-service-federation-router:[0-9]+\.[0-9]+\.[0-9]+$ ]]
  service_image="$(value_of "$(block "${output}" containers:)" image)"
  [[ "${image##*:}" == "${service_image##*:}" ]]
  placeholder="$(container_item "${init}" supergraph-placeholder)"
  lacks "${placeholder}" "restartPolicy:"
  [[ "$(value_of "${placeholder}" image)" =~ @sha256:[0-9a-f]{64}$ ]]
}

@test "router: hardened like the gateway, 128/256 MiB measured, CPU request and a CPU limit of 1 that sets its single HTTP worker" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  init="$(block "${output}" initContainers:)"
  for name in federation-router supergraph-placeholder; do
    item="$(container_item "${init}" "${name}")"
    security="$(block "${item}" securityContext:)"
    has_line "${security}" "allowPrivilegeEscalation: false"
    has_line "${security}" "readOnlyRootFilesystem: true"
    has_line "${security}" "runAsNonRoot: true"
    has_line "${security}" "runAsUser: 65532"
    has_line "${security}" "runAsGroup: 65532"
    has_line "$(block "${security}" capabilities:)" "drop: [ALL]"
  done
  router="$(container_item "${init}" federation-router)"
  requests="$(block "$(block "${router}" resources:)" requests:)"
  limits="$(block "$(block "${router}" resources:)" limits:)"
  has_line "${requests}" "memory: 128Mi"
  has_line "${limits}" "memory: 256Mi"
  [[ -n "$(value_of "${requests}" cpu)" ]]
  has_line "${limits}" "cpu: '1'"
  run manifest configmap-federation-router.yaml ConfigMap federation-router iam
  assert_success
  has_line "$(block "${output}" http:)" "workers: container"
}

@test "router: the supergraph volume is read-write for the gateway, read-only for the router, 32Mi at most" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  deployment="${output}"
  volumes="$(block "${deployment}" volumes:)"
  supergraph="$(container_item "${volumes}" supergraph)"
  has_line "${supergraph}" "sizeLimit: 32Mi"
  has_line "${supergraph}" "emptyDir:"
  gateway="$(container_item "$(block "${deployment}" containers:)" gateway)"
  mount="$(list_item "$(block "${gateway}" volumeMounts:)" "- name" "name: supergraph")"
  has_line "${mount}" "mountPath: /supergraph"
  lacks "${mount}" readOnly
  init="$(block "${deployment}" initContainers:)"
  router="$(container_item "${init}" federation-router)"
  mount="$(list_item "$(block "${router}" volumeMounts:)" "- name" "name: supergraph")"
  has_line "${mount}" "mountPath: /supergraph"
  has_line "${mount}" "readOnly: true"
  config="$(list_item "$(block "${router}" volumeMounts:)" "- name" "name: federation-router-config")"
  has_line "${config}" "mountPath: /app/router.config.yaml"
  has_line "${config}" "subPath: router.config.yaml"
  has_line "${config}" "readOnly: true"
  placeholder="$(container_item "${init}" supergraph-placeholder)"
  mount="$(list_item "$(block "${placeholder}" volumeMounts:)" "- name" "name: supergraph")"
  has_line "${mount}" "mountPath: /supergraph"
  lacks "${mount}" readOnly
  config_volume="$(container_item "${volumes}" federation-router-config)"
  has_line "${config_volume}" "name: federation-router"
}

@test "router: the gateway names the supergraph file, the loopback router and its readiness route" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  env="$(block "${output}" env:)"
  [[ "$(env_item "${env}" GATEWAY_SUPERGRAPH_FILE 1)" == "- name: GATEWAY_SUPERGRAPH_FILE value: /supergraph/supergraph.graphql" ]]
  [[ "$(env_item "${env}" GATEWAY_ROUTER_URL 1)" == "- name: GATEWAY_ROUTER_URL value: http://127.0.0.1:4000" ]]
  [[ "$(env_item "${env}" GATEWAY_ROUTER_READY_PATH 1)" == "- name: GATEWAY_ROUTER_READY_PATH value: /readiness" ]]
}

@test "router: loopback only, so no container port, no kubelet probe and no Service reaches it" {
  run manifest gateway-deployment.yaml Deployment iam-gateway iam
  assert_success
  router="$(container_item "$(block "${output}" initContainers:)" federation-router)"
  for key in "ports:" "containerPort" "startupProbe:" "readinessProbe:" "livenessProbe:"; do
    lacks "${router}" "${key}"
  done
  run grep -En 'port: 4000|targetPort: 4000' "${dir}"/service-*.yaml "${dir}"/networkpolicies*.yaml
  assert_failure
  run manifest configmap-federation-router.yaml ConfigMap federation-router iam
  assert_success
  http="$(block "${output}" http:)"
  has_line "${http}" "host: 127.0.0.1"
  has_line "${http}" "port: 4000"
}

@test "router: the ConfigMap carries deploy/federation-router/router.config.yaml unchanged" {
  run manifest configmap-federation-router.yaml ConfigMap federation-router iam
  assert_success
  embedded="$(block "$(block "${output}" data:)" "router.config.yaml: |" | sed -E 's/^    //')"
  [[ "${embedded}" == "$(cat "${REPO_ROOT}/deploy/federation-router/router.config.yaml")" ]]
}

@test "router: gateway egress reaches the IAM subgraph on iam-control and the upstream namespaces, no new ingress" {
  run manifest networkpolicies.yaml NetworkPolicy iam-gateway-egress iam
  assert_success
  policy="${output}"
  rule="$(rule_for_port "${policy}" "    - to:" 8081)"
  has_line "${rule}" "app.kubernetes.io/name: iam-control"
  has_line "${policy}" "vilnacrm.io/iam-role: upstream"
  run manifest networkpolicies.yaml NetworkPolicy iam-gateway-ingress iam
  assert_success
  lacks "${output}" "port: 4000"
}
