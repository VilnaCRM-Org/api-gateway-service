{{/*
A Rollout of the library with what it has no key for. Args: dict "ctx", "args", "env" (YAML list),
"ports" (YAML list), "files" (the argument of api-gateway.fileVolumes), "ways" (more egress labels).
*/}}
{{- define "api-gateway.rollout" -}}
{{- $rollout := include "vilna-service.rollout" .ctx | fromYaml -}}
{{- /* A pod must stay ready this long before the next one is replaced. */ -}}
{{- $_ := set $rollout.spec "minReadySeconds" 15 -}}
{{- /* The network ways that are no class of the library: the Kubernetes API, and the log store. */ -}}
{{- range prepend (.ways | default list) "api-server" -}}
{{- $_ := set $rollout.spec.template.metadata.labels (printf "vilna.io/egress-%s" .) "true" -}}
{{- end -}}
{{- $pod := $rollout.spec.template.spec -}}
{{- $container := first $pod.containers -}}
{{- $_ := set $container "args" .args -}}
{{- /* The settings belong to the revision: a pod of the old version that starts again, for example after an aborted
rollout, keeps its own and never reads those of the new version. */ -}}
{{- $env := .env | fromYamlArray -}}
{{- range $name, $value := .ctx.v.config -}}
{{- $env = append $env (dict "name" $name "value" (toString $value)) -}}
{{- end -}}
{{- $_ := set $container "env" $env -}}
{{- $_ := unset $container "envFrom" -}}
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
{{- $ports := toYaml (list
  (dict "name" "internal" "containerPort" 9090 "protocol" "TCP")
  (dict "name" "decision" "containerPort" 9091 "protocol" "TCP")) -}}
{{- $files := list
  (list "jwt-public-keys" "iam-jwt-public-keys" "/etc/service/jwt")
  (list "kafka-ca" $values.kafka.caConfigMap "/etc/service/kafka-ca")
  (list "valkey-ca" $values.valkey.caConfigMap "/etc/service/valkey-ca") -}}
{{- if $values.testTraffic.enabled -}}
{{- $files = append $files (list "test-traffic" "iam-test-traffic" "/etc/service/test-traffic") -}}
{{- end -}}
{{- include "api-gateway.rollout" (dict "ctx" . "args" (list "gateway") "env" (include "api-gateway.podEnv" .) "ports" $ports "files" $files) -}}
{{- end -}}

{{/* The files that iam-control and the bootstrap Job mount. */}}
{{- define "api-gateway.controlFiles" -}}
{{- $values := .root.Values -}}
{{- toYaml (list
  (list "jwt-public-keys" "iam-jwt-public-keys" "/etc/service/jwt")
  (list "kafka-ca" $values.kafka.caConfigMap "/etc/service/kafka-ca")
  (list "database-ca" $values.database.caConfigMap "/etc/service/database-ca")) -}}
{{- end -}}

{{/* DATABASE_LISTEN_URL stays unset: the service then uses DATABASE_URL, the same instance. */}}
{{- define "api-gateway.controlRollout" -}}
{{- include "api-gateway.rollout" (dict "ctx" . "args" (list "serve") "env" (include "api-gateway.podEnv" .) "files" (include "api-gateway.controlFiles" . | fromYamlArray) "ways" (list "logs")) -}}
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
