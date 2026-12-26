{{/*
A Rollout of the library with what it has no key for. Args: dict "ctx", "args", "env" (YAML list),
"ports" (YAML list), "files" (the argument of api-gateway.fileVolumes).
*/}}
{{- define "api-gateway.rollout" -}}
{{- $rollout := include "vilna-service.rollout" .ctx | fromYaml -}}
{{- /* A pod must stay ready this long before the next one is replaced. */ -}}
{{- $_ := set $rollout.spec "minReadySeconds" 15 -}}
{{- /* The network ways that are no class of the library: the Kubernetes API and the log store. */ -}}
{{- range list "vilna.io/egress-api-server" "vilna.io/egress-logs" -}}
{{- $_ := set $rollout.spec.template.metadata.labels . "true" -}}
{{- end -}}
{{- $pod := $rollout.spec.template.spec -}}
{{- $container := first $pod.containers -}}
{{- $_ := set $container "args" .args -}}
{{- $_ := set $container "env" (.env | fromYamlArray) -}}
{{- $_ := set $container "ports" (concat $container.ports (.ports | default "[]" | fromYamlArray)) -}}
{{- $_ := set $container "volumeMounts" (concat $container.volumeMounts (include "api-gateway.fileMounts" .files | fromYamlArray)) -}}
{{- $_ := set $pod "containers" (list $container) -}}
{{- $_ := set $pod "volumes" (concat $pod.volumes (include "api-gateway.fileVolumes" .files | fromYamlArray)) -}}
{{- toYaml $rollout -}}
{{- end -}}

{{- define "api-gateway.podEnv" -}}
{{ include "api-gateway.fieldEnv" (list "POD_NAME" "metadata.name") }}
{{ include "api-gateway.fieldEnv" (list "POD_NAMESPACE" "metadata.namespace") }}
{{ include "api-gateway.fieldEnv" (list "POD_IP" "status.podIP") }}
{{- end -}}

{{- define "api-gateway.gatewayRollout" -}}
{{- $values := .root.Values -}}
{{- $env := printf "%s\n%s\n%s\n%s"
  (include "api-gateway.podEnv" .)
  (include "api-gateway.secretEnv" (list "KAFKA_SASL_PASSWORD" "iam-gateway" "password"))
  (include "api-gateway.secretEnv" (list "KAFKA_BOOTSTRAP_SASL_PASSWORD" "iam-gateway-bootstrap" "password"))
  (include "api-gateway.secretEnv" (list "RATE_LIMIT_STORE_URL" "iam-valkey" "url")) -}}
{{- $ports := toYaml (list
  (dict "name" "internal" "containerPort" 9090 "protocol" "TCP")
  (dict "name" "decision" "containerPort" 9091 "protocol" "TCP")) -}}
{{- $files := list
  (list "jwt-public-keys" "secret" "iam-jwt-public-keys" "/etc/service/jwt")
  (list "kafka-ca" "configMap" $values.kafka.caConfigMap "/etc/service/kafka-ca")
  (list "valkey-ca" "configMap" $values.valkey.caConfigMap "/etc/service/valkey-ca") -}}
{{- include "api-gateway.rollout" (dict "ctx" . "args" (list "gateway") "env" $env "ports" $ports "files" $files) -}}
{{- end -}}

{{/* The files that iam-control and the bootstrap Job mount. */}}
{{- define "api-gateway.controlFiles" -}}
{{- $values := .root.Values -}}
{{- toYaml (list
  (list "jwt-public-keys" "secret" "iam-jwt-public-keys" "/etc/service/jwt")
  (list "kafka-ca" "configMap" $values.kafka.caConfigMap "/etc/service/kafka-ca")
  (list "database-ca" "configMap" $values.database.caConfigMap "/etc/service/database-ca")) -}}
{{- end -}}

{{/* DATABASE_LISTEN_URL stays unset: the service then uses DATABASE_URL, the same instance. */}}
{{- define "api-gateway.controlRollout" -}}
{{- $values := .root.Values -}}
{{- $env := printf "%s\n%s\n%s\n%s\n%s"
  (include "api-gateway.podEnv" .)
  (include "api-gateway.databaseEnv" (dict "root" .root "login" $values.database.runtime))
  (include "api-gateway.secretEnv" (list "KAFKA_SASL_PASSWORD" "iam-control" "password"))
  (include "api-gateway.secretEnv" (list "KAFKA_PROBE_SASL_PASSWORD" "iam-control-probe" "password"))
  (include "api-gateway.secretEnv" (list "ACCESS_LOG_CURSOR_KEY" "iam-control-access-log" "cursor-key")) -}}
{{- include "api-gateway.rollout" (dict "ctx" . "args" (list "serve") "env" $env "files" (include "api-gateway.controlFiles" . | fromYamlArray)) -}}
{{- end -}}

{{/*
The Services that the library cannot render: it has one Service per workload. Their own name label
keeps them out of the ServiceMonitor of iam-gateway.
*/}}
{{- define "api-gateway.services" -}}
{{- $selector := include "vilna-service.selectorLabels" . | fromYaml -}}
{{- $docs := list -}}
{{- range $name, $spec := dict
  "iam-gateway-decision" (dict "type" "ClusterIP" "ports" (list (dict "name" "decision" "port" 9091 "targetPort" "decision" "protocol" "TCP")))
  "iam-gateway-internal" (dict "type" "ClusterIP" "ports" (list (dict "name" "internal" "port" 9090 "targetPort" "internal" "protocol" "TCP")))
  "iam-gateway-peers" (dict "type" "ClusterIP" "clusterIP" "None" "ports" (list (dict "name" "internal" "port" 9090 "targetPort" "internal" "protocol" "TCP"))) -}}
{{- $labels := merge (dict "app.kubernetes.io/name" $name) (include "vilna-service.labels" $ | fromYaml) -}}
{{- $metadata := dict "name" $name "namespace" $.root.Release.Namespace "labels" $labels -}}
{{- $docs = append $docs (toYaml (dict "apiVersion" "v1" "kind" "Service" "metadata" $metadata "spec" (set $spec "selector" $selector))) -}}
{{- end -}}
{{- join "\n---\n" $docs -}}
{{- end -}}

{{- define "api-gateway.endpointslices" -}}
{{- if .root.Values.platformGrants.endpointSlices -}}
{{- include "vilna-service.peerdiscovery" . -}}
{{- end -}}
{{- end -}}
