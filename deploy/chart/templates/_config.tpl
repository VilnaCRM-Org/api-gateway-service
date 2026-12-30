{{/*
The settings of the service (docs/environment.md). Plain values and values from the pod itself are in
`env` of the pod template, so each revision keeps its own. The library still renders the ConfigMap of the workload, which
only pods of a release from before this read. A password is never in either:
the service reads it from a Secret of another namespace (ADR 0041).
*/}}

{{- define "api-gateway.kafkaConfig" -}}
KAFKA_BOOTSTRAP_SERVERS: {{ .Values.kafka.bootstrapServers | quote }}
KAFKA_SECURITY_PROTOCOL: SASL_SSL
KAFKA_CONFIG_GATES: {{ .Values.kafka.configGates | quote }}
KAFKA_CA_FILE: /etc/service/kafka-ca/ca.crt
{{- end -}}

{{/*
The resolver of glibc (resolv.conf(5)). It resends a lost DNS packet after 5 seconds, which is longer than
every time limit of a connection; here it does so after 1 second. Three dots end the walk through the search
domains for the long names of the stores; `pg-rw.databases.svc` has two and still needs that walk.
*/}}
{{- define "api-gateway.resolverOptions" -}}
ndots:3 timeout:1 attempts:3
{{- end -}}

{{- define "api-gateway.gatewayConfig" -}}
{{- $v := index .Values "vilna-service" -}}
APP_ENV: prod
DEPLOYMENT_ENVIRONMENT: {{ .Values.deploymentEnvironment | quote }}
RES_OPTIONS: {{ include "api-gateway.resolverOptions" . | quote }}
TOKIO_WORKER_THREADS: {{ .Values.gateway.workerThreads | quote }}
TOKEN_MEMO_CAPACITY: {{ int .Values.tokenMemoCapacity | quote }}
FRESHNESS_HARD_BOUND: {{ .Values.freshnessHardBound | quote }}
READINESS_AZ_FLOOR: "1"
UPSTREAM_DISCOVERY: kubernetes
UPSTREAM_ZONE_AWARE: "false"
DRAIN_PROPAGATION_DELAY: {{ printf "%ds" (int $v.lifecycle.preStop.seconds) | quote }}
SHUTDOWN_GRACE_PERIOD: {{ printf "%ds" (int $v.drainSeconds) | quote }}
{{- /* Cloudflare cuts a response after 100 silent seconds; the gateway ends the stream properly before that. */}}
STREAM_IDLE_TIMEOUT: "90s"
GATEWAY_LISTEN: "0.0.0.0:8080"
GATEWAY_INTERNAL_LISTEN: "0.0.0.0:9090"
GATEWAY_DECISION_LISTEN: "0.0.0.0:9091"
GATEWAY_PROBE_LISTEN: "0.0.0.0:9092"
GATEWAY_PLAIN_HTTP: "true"
RATE_LIMIT_STORE_CA_FILE: /etc/service/valkey-ca/ca.crt
JWT_PUBLIC_KEYS_FILE: /etc/service/jwt/jwt-public-keys.pem
ACCESS_LOG_STORE: victorialogs
{{ include "api-gateway.secretConfig" (dict "root" . "entries" (list "KAFKA_SASL_PASSWORD=iam-gateway/password" "KAFKA_BOOTSTRAP_SASL_PASSWORD=iam-gateway-bootstrap/password" "RATE_LIMIT_STORE_URL=iam-valkey/url")) }}
{{ include "api-gateway.kafkaConfig" . }}
KAFKA_CLIENT_ID: iam-gateway
KAFKA_SASL_USERNAME: iam-gateway
KAFKA_BOOTSTRAP_SASL_USERNAME: iam-gateway-bootstrap
{{- with .Values.clientAddress.header }}
GATEWAY_CLIENT_ADDRESS_HEADER: {{ . | quote }}
GATEWAY_PROXY_TRUSTED_CIDRS: {{ join "," $.Values.clientAddress.trustedCidrs | quote }}
{{- end }}
{{- if .Values.testTraffic.enabled }}
GATEWAY_TEST_TRAFFIC_FILE: /etc/service/test-traffic/rules.json
{{- end }}
{{- end -}}

{{/* What `serve` needs and the bootstrap Job needs too, because it loads the same configuration. */}}
{{- define "api-gateway.controlCommon" -}}
APP_ENV: prod
DEPLOYMENT_ENVIRONMENT: {{ .Values.deploymentEnvironment | quote }}
RES_OPTIONS: {{ include "api-gateway.resolverOptions" . | quote }}
JWT_PUBLIC_KEYS_FILE: /etc/service/jwt/jwt-public-keys.pem
IAM_NAMESPACE: {{ .Release.Namespace | quote }}
TOKEN_MEMO_CAPACITY: {{ int .Values.tokenMemoCapacity | quote }}
ACCESS_LOG_STORE: victorialogs
LOKI_QUERY_URL: {{ .Values.accessLog.queryUrl | quote }}
{{ include "api-gateway.kafkaConfig" . }}
KAFKA_CLIENT_ID: iam-control
KAFKA_SASL_USERNAME: iam-control
DATABASE_URL: {{ include "api-gateway.databaseUrl" (dict "root" . "login" .Values.database.runtime) | quote }}
{{- if .Values.serviceAccounts.enabled }}
SERVICE_ACCOUNT_AUDIENCE: {{ .Values.serviceAccounts.audience | quote }}
{{- $entries := list }}
{{- $routes := dict }}
{{- range $name, $principal := .Values.serviceAccounts.principals }}
{{- $entries = append $entries (include "api-gateway.principal" (dict "name" $name "principal" $principal)) }}
{{- with $principal.routes }}
{{- $_ := set $routes $name . }}
{{- end }}
{{- end }}
SERVICE_ACCOUNT_ALLOWLIST: {{ join "," $entries | quote }}
SERVICE_ACCOUNT_ROUTES: {{ toJson $routes | quote }}
{{- end }}
{{- end -}}

{{- define "api-gateway.controlConfig" -}}
{{ include "api-gateway.controlCommon" . }}
APP_PORT: "8081"
FRESHNESS_HARD_BOUND: {{ .Values.freshnessHardBound | quote }}
ACCESS_LOG_QUERY_MAX_RANGE: {{ .Values.accessLog.queryMaxRange | quote }}
{{- /* A query may span all that the store keeps, and an older time is refused. */}}
ACCESS_LOG_HOT_RETENTION: {{ .Values.accessLog.queryMaxRange | quote }}
KAFKA_PROBE_SASL_USERNAME: iam-control-probe
{{- $secrets := append (include "api-gateway.controlSecrets" . | fromYamlArray) "KAFKA_PROBE_SASL_PASSWORD=iam-control-probe/password" }}
{{- with .Values.accessLog.queryLogin }}
{{- if .username }}
ACCESS_LOG_QUERY_USERNAME: {{ .username | quote }}
{{- $secrets = append $secrets (printf "ACCESS_LOG_QUERY_PASSWORD=%s/password" .secret) }}
{{- end }}
{{- end }}
{{ include "api-gateway.secretConfig" (dict "root" . "entries" $secrets) }}
SYNC_FENCE_POD_DISCOVERY: kubernetes
GATEWAY_NAMESPACE: {{ .Release.Namespace | quote }}
GATEWAY_FLEET_LABEL: app.kubernetes.io/name=iam-gateway
{{- end -}}

{{/* One entry of serviceAccounts.principals as `name=system:serviceaccount:ns:name`. Args: dict "name" "principal". */}}
{{- define "api-gateway.principal" -}}
{{- printf "%s=system:serviceaccount:%s:%s" .name .principal.namespace .principal.serviceAccount -}}
{{- end -}}

{{/* Which settings the service reads from which Secret. Args: dict "root" "entries", a list of
`VARIABLE=secret/key`. The Roles of the platform name the same Secrets. */}}
{{- define "api-gateway.secretConfig" -}}
KUBERNETES_SECRETS: {{ join "," .entries | quote }}
KUBERNETES_SECRETS_NAMESPACE: {{ .root.Values.secrets.namespace | quote }}
{{- end -}}

{{/* The Secrets that `serve` and the bootstrap Job share. */}}
{{- define "api-gateway.controlSecrets" -}}
- DATABASE_PASSWORD={{ .Values.database.runtime.secret }}/password
- KAFKA_SASL_PASSWORD=iam-control/password
- ACCESS_LOG_CURSOR_KEY=iam-control-access-log/cursor-key
{{- end -}}

{{/* One variable from the pod. Args: list NAME fieldPath. */}}
{{- define "api-gateway.fieldEnv" -}}
- name: {{ index . 0 }}
  valueFrom:
    fieldRef:
      fieldPath: {{ index . 1 }}
{{- end -}}

{{/*
The database URL of one login; the service adds the password. The schema admits only a host that is
the read-write Service, because the relay holds a session that a pooler or a replica cannot give it.
Args: dict "root" "login" (database.runtime or database.owner).
*/}}
{{- define "api-gateway.databaseUrl" -}}
{{- $db := .root.Values.database -}}
{{- printf "postgres://%s@%s:%d/%s?sslmode=verify-full&sslrootcert=/etc/service/database-ca/ca.crt" .login.user $db.host (int $db.port) $db.name -}}
{{- end -}}

{{/* Read-only volumes and their mounts. Args: a list of lists name, ConfigMap, mountPath. A directory, never a subPath, so that a renewed file reaches the running pod. */}}
{{- define "api-gateway.fileVolumes" -}}
{{- range . }}
- name: {{ index . 0 }}
  configMap:
    name: {{ index . 1 }}
{{- end }}
{{- end -}}

{{- define "api-gateway.fileMounts" -}}
{{- range . }}
- name: {{ index . 0 }}
  mountPath: {{ index . 2 }}
  readOnly: true
{{- end }}
{{- end -}}
