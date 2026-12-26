{{/*
The settings of the service (docs/environment.md). Plain values are in the ConfigMap of the workload,
whose checksum restarts the pods. Values from a Secret or from the pod itself are in `env`.
*/}}

{{- define "api-gateway.kafkaConfig" -}}
KAFKA_BOOTSTRAP_SERVERS: {{ .Values.kafka.bootstrapServers | quote }}
KAFKA_SECURITY_PROTOCOL: SASL_SSL
KAFKA_CONFIG_GATES: {{ .Values.kafka.configGates | quote }}
KAFKA_CA_FILE: /etc/service/kafka-ca/ca.crt
{{- end -}}

{{- define "api-gateway.gatewayConfig" -}}
{{- $v := index .Values "vilna-service" -}}
APP_ENV: prod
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
ACCESS_LOG_STORE: {{ .Values.accessLog.store | quote }}
LOKI_PUSH_URL: {{ .Values.accessLog.pushUrl | quote }}
{{ include "api-gateway.kafkaConfig" . }}
KAFKA_CLIENT_ID: iam-gateway
KAFKA_SASL_USERNAME: iam-gateway
KAFKA_BOOTSTRAP_SASL_USERNAME: iam-gateway-bootstrap
{{- with .Values.clientAddress.header }}
GATEWAY_CLIENT_ADDRESS_HEADER: {{ . | quote }}
GATEWAY_PROXY_TRUSTED_CIDRS: {{ join "," $.Values.clientAddress.trustedCidrs | quote }}
{{- end }}
{{- end -}}

{{/* What `serve` needs and the bootstrap Job needs too, because it loads the same configuration. */}}
{{- define "api-gateway.controlCommon" -}}
APP_ENV: prod
JWT_PUBLIC_KEYS_FILE: /etc/service/jwt/jwt-public-keys.pem
IAM_NAMESPACE: {{ .Release.Namespace | quote }}
TOKEN_MEMO_CAPACITY: {{ int .Values.tokenMemoCapacity | quote }}
ACCESS_LOG_STORE: {{ .Values.accessLog.store | quote }}
LOKI_QUERY_URL: {{ .Values.accessLog.queryUrl | quote }}
{{ include "api-gateway.kafkaConfig" . }}
KAFKA_CLIENT_ID: iam-control
KAFKA_SASL_USERNAME: iam-control
{{- end -}}

{{- define "api-gateway.controlConfig" -}}
{{ include "api-gateway.controlCommon" . }}
APP_PORT: "8081"
FRESHNESS_HARD_BOUND: {{ .Values.freshnessHardBound | quote }}
ACCESS_LOG_QUERY_MAX_RANGE: {{ .Values.accessLog.queryMaxRange | quote }}
KAFKA_PROBE_SASL_USERNAME: iam-control-probe
SYNC_FENCE_POD_DISCOVERY: kubernetes
GATEWAY_NAMESPACE: {{ .Release.Namespace | quote }}
GATEWAY_FLEET_LABEL: app.kubernetes.io/name=iam-gateway
{{- if .Values.serviceAccounts.enabled }}
SERVICE_ACCOUNT_AUDIENCE: {{ .Values.serviceAccounts.audience | quote }}
{{- $entries := list }}
{{- range .Values.serviceAccounts.principals }}
{{- $entries = append $entries (include "api-gateway.principal" .) }}
{{- end }}
SERVICE_ACCOUNT_ALLOWLIST: {{ join "," $entries | quote }}
{{- end }}
{{- end -}}

{{/* One entry of serviceAccounts.principals as `name=system:serviceaccount:ns:name`. */}}
{{- define "api-gateway.principal" -}}
{{- printf "%s=system:serviceaccount:%s:%s" .name .namespace .serviceAccount -}}
{{- end -}}

{{/* One variable from a Secret. Args: list NAME secret key. */}}
{{- define "api-gateway.secretEnv" -}}
- name: {{ index . 0 }}
  valueFrom:
    secretKeyRef:
      name: {{ index . 1 }}
      key: {{ index . 2 }}
{{- end -}}

{{/* One variable from the pod. Args: list NAME fieldPath. */}}
{{- define "api-gateway.fieldEnv" -}}
- name: {{ index . 0 }}
  valueFrom:
    fieldRef:
      fieldPath: {{ index . 1 }}
{{- end -}}

{{/*
The database URL of one login. The schema admits only a host that is the read-write Service, because
the relay holds a session that a pooler or a replica cannot give it. Kubernetes expands
$(DATABASE_PASSWORD), so the password must hold only characters that need no escape in a URL.
Args: dict "root" "login" (database.runtime or database.owner).
*/}}
{{- define "api-gateway.databaseEnv" -}}
{{- $db := .root.Values.database -}}
{{ include "api-gateway.secretEnv" (list "DATABASE_PASSWORD" .login.secret "password") }}
- name: DATABASE_URL
  value: {{ printf "postgres://%s:$(DATABASE_PASSWORD)@%s:%d/%s?sslmode=verify-full&sslrootcert=/etc/service/database-ca/ca.crt" .login.user $db.host (int $db.port) $db.name | quote }}
{{- end -}}

{{/* Read-only volumes and their mounts. Args: a list of lists name, kind (`secret` or `configMap`),
object, mountPath. A directory, never a subPath, so that a renewed file reaches the running pod. */}}
{{- define "api-gateway.fileVolumes" -}}
{{- range . }}
- name: {{ index . 0 }}
  {{ index . 1 }}:
    {{ ternary "secretName" "name" (eq (index . 1) "secret") }}: {{ index . 2 }}
{{- end }}
{{- end -}}

{{- define "api-gateway.fileMounts" -}}
{{- range . }}
- name: {{ index . 0 }}
  mountPath: {{ index . 3 }}
  readOnly: true
{{- end }}
{{- end -}}
