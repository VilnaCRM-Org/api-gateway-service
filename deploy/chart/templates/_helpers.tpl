{{/*
Two workloads from one library chart (docs/helm-chart.md). `iam-gateway` is the `vilna-service:`
subtree. `iam-control` is the same subtree with the keys of "api-gateway.controlValues" replaced.
The library renders each component; the local templates patch only what it cannot express.

Helpers receive a dict with "root" (the top-level context) and "v" (the values of one workload), as
those of the library do.
*/}}

{{/* The values of iam-gateway with its generated settings. */}}
{{- define "api-gateway.gateway" -}}
{{- $v := deepCopy (index .Values "vilna-service") -}}
{{- $_ := set $v "config" (include "api-gateway.gatewayConfig" . | fromYaml) -}}
{{- toYaml $v -}}
{{- end -}}

{{/* Every key here replaces the whole key of the gateway, so nothing of its value is left over. */}}
{{- define "api-gateway.controlValues" -}}
name: iam-control
replicas: {{ int .Values.control.replicas }}
resources: {{ toJson .Values.control.resources }}
ports:
  - name: http
    port: 8081
    containerPort: 8081
    protocol: TCP
probes:
  startup: { path: /api/health, port: http, periodSeconds: 2, timeoutSeconds: 4, failureThreshold: 60 }
  readiness: { path: /api/health, port: http, periodSeconds: 5, timeoutSeconds: 4, failureThreshold: 2 }
  liveness: { path: /ping, port: http, periodSeconds: 10, timeoutSeconds: 2, failureThreshold: 3 }
lifecycle: { preStop: { seconds: 10 } }
drainSeconds: 10
terminationGracePeriodSeconds: 60
egress:
  classes: [databases, kafka]
  external: false
autoscaling:
  enabled: false
  maxReplicas: {{ int .Values.control.replicas }}
  targetCPUUtilizationPercentage: 70
{{- /* No route of the edge names iam-control, so a step is a share of the pods. */}}
httpRoute: { enabled: false, parentRefs: [], hostnames: [], rules: [] }
canary:
  maxSurge: 1
  fastRollbackMinutes: 0
  trafficRouting: { enabled: false }
  shadow: { enabled: false }
  steps:
    - setWeight: 50
    - pause: { duration: 60s }
{{- end -}}

{{- define "api-gateway.control" -}}
{{- $v := deepCopy (index .Values "vilna-service") -}}
{{- range $key, $value := include "api-gateway.controlValues" . | fromYaml -}}
{{- $_ := set $v $key $value -}}
{{- end -}}
{{- $_ := set $v.analysis "enabled" false -}}
{{- $_ := set $v.syntheticLoad "enabled" false -}}
{{- $_ := set $v "config" (include "api-gateway.controlConfig" . | fromYaml) -}}
{{- toYaml $v -}}
{{- end -}}

{{/* The rules between values that the schema cannot express. */}}
{{- define "api-gateway.validate" -}}
{{- $gateway := index .Values "vilna-service" -}}
{{- $needed := add (int $gateway.lifecycle.preStop.seconds) (int $gateway.drainSeconds) 35 -}}
{{- if lt (int $gateway.terminationGracePeriodSeconds) $needed -}}
{{- fail (printf "api-gateway: terminationGracePeriodSeconds (%d) must be at least %d: the drain, the grace of the gateway, 5 s of jitter and 30 s for the edge" (int $gateway.terminationGracePeriodSeconds) $needed) -}}
{{- end -}}
{{- range $name, $resources := dict "iam-gateway" $gateway.resources "iam-control" .Values.control.resources -}}
{{- if ne $resources.requests.memory $resources.limits.memory -}}
{{- fail (printf "api-gateway: the memory request (%s) and limit (%s) of %s must be equal" $resources.requests.memory $resources.limits.memory $name) -}}
{{- end -}}
{{- end -}}
{{- if .Values.serviceAccounts.enabled -}}
{{- range $name, $principal := .Values.serviceAccounts.principals -}}
{{- $sites := list -}}
{{- range $host := dig "routes" "hosts" list $principal -}}
{{- if not (has $host $gateway.httpRoute.hostnames) -}}
{{- fail (printf "api-gateway: the reviewed host %s of %s is no host of this release (vilna-service.httpRoute.hostnames)" $host $name) -}}
{{- end -}}
{{- $sites = append $sites (regexReplaceAll "^[^.]+\\." $host "") -}}
{{- if eq $host $.Values.bootstrap.iamHost -}}
{{- fail (printf "api-gateway: bootstrap.iamHost takes every route of %s, so %s cannot have routes there" $host $name) -}}
{{- end -}}
{{- end -}}
{{- $origins := dig "routes" "origins" list $principal -}}
{{- range $more := dig "routes" "operationOrigins" dict $principal -}}
{{- $origins = concat $origins $more -}}
{{- end -}}
{{- range $origin := $origins -}}
{{- $own := false -}}
{{- range $site := $sites -}}
{{- if or (eq $origin (printf "https://%s" $site)) (hasSuffix (printf ".%s" $site) $origin) -}}
{{- $own = true -}}
{{- end -}}
{{- end -}}
{{- if not $own -}}
{{- fail (printf "api-gateway: the origin %s of %s is not on the site of its hosts (%s)" $origin $name (join ", " $sites)) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- /* With traffic routing the canary grows to the size of the running version before that one goes;
without it a canary adds maxSurge pods. The synthetic load adds one pod. */ -}}
{{- $pods := int $gateway.replicas -}}
{{- if $gateway.autoscaling.enabled -}}
{{- $pods = int $gateway.autoscaling.maxReplicas -}}
{{- end -}}
{{- $surge := ternary $pods (int $gateway.canary.maxSurge) $gateway.canary.trafficRouting.enabled -}}
{{- $parts := list
  (dict "pods" (add $pods $surge) "requests" $gateway.resources.requests)
  (dict "pods" (add (int .Values.control.replicas) 1) "requests" .Values.control.resources.requests) -}}
{{- if $gateway.syntheticLoad.enabled -}}
{{- $parts = append $parts (dict "pods" 1 "requests" $gateway.syntheticLoad.resources.requests) -}}
{{- end -}}
{{- $memory := 0 -}}
{{- $cpu := 0 -}}
{{- range $parts -}}
{{- $memory = add $memory (mul .pods (trimSuffix "Mi" .requests.memory | int)) -}}
{{- $cpu = add $cpu (mul .pods (trimSuffix "m" .requests.cpu | int)) -}}
{{- end -}}
{{- if gt (int $memory) (int .Values.capacity.memoryRequestsMi) -}}
{{- fail (printf "api-gateway: a rollout requests up to %d Mi of memory, above capacity.memoryRequestsMi (%d)" (int $memory) (int .Values.capacity.memoryRequestsMi)) -}}
{{- end -}}
{{- if gt (int $cpu) (int .Values.capacity.cpuRequestsMilli) -}}
{{- fail (printf "api-gateway: a rollout requests up to %dm of CPU, above capacity.cpuRequestsMilli (%d)" (int $cpu) (int .Values.capacity.cpuRequestsMilli)) -}}
{{- end -}}
{{- end -}}

{{/*
Everything of the release in the namespace of Kafka: the declaration, the sealed passwords and the Job that applies
them. The platform knows the service there under its repository name.
*/}}
{{- define "api-gateway.kafkaObjects" -}}
{{- $v := deepCopy (index .Values "vilna-service") -}}
{{- $_ := set $v "name" "api-gateway-service" -}}
{{- $ctx := dict "root" . "v" $v -}}
{{- include "vilna-service.validate" $ctx -}}
{{- include "vilna-service.kafkaall" $ctx -}}
{{- end -}}

{{/* Every object of both workloads, or those of Kafka in its namespace. */}}
{{- define "api-gateway.objects" -}}
{{- if not (hasKey .Subcharts "vilna-service") -}}
{{- fail "api-gateway: the dependency vilna-service must not use an alias or a rename" -}}
{{- end -}}
{{- if include "vilna-service.inkafka" (dict "root" .) -}}
{{- include "api-gateway.kafkaObjects" . -}}
{{- else -}}
{{- include "api-gateway.workloads" . -}}
{{- end -}}
{{- end -}}

{{/*
iam-control with the settings that a pod of a release from before "Settings of a revision" (docs/helm-chart.md) can
read. Such a pod reads the ConfigMap when it starts, also after this release aborted, and stops at a field that it
does not know. So the reviewed routes here have only the fields of the first release. Args: the context of iam-control.
*/}}
{{- define "api-gateway.controlBefore" -}}
{{- $v := deepCopy .v -}}
{{- with $v.config.SERVICE_ACCOUNT_ROUTES -}}
{{- $routes := dict -}}
{{- range $name, $reviewed := fromJson . -}}
{{- $_ := set $routes $name (pick $reviewed "hosts" "pathPrefixes" "anonymous" "origins" "upstream") -}}
{{- end -}}
{{- $_ := set $v.config "SERVICE_ACCOUNT_ROUTES" (toJson $routes) -}}
{{- end -}}
{{- toYaml (dict "v" $v) -}}
{{- end -}}

{{- define "api-gateway.workloads" -}}
{{- include "api-gateway.validate" . -}}
{{- $gateway := dict "root" . "v" (include "api-gateway.gateway" . | fromYaml) -}}
{{- $control := dict "root" . "v" (include "api-gateway.control" . | fromYaml) -}}
{{- include "vilna-service.validate" $gateway -}}
{{- include "vilna-service.validate" $control -}}
{{- $docs := list -}}
{{- range $component := list "vilna-service.serviceaccount" "vilna-service.configmap" "vilna-service.service" "vilna-service.canaryservice" "api-gateway.services" "vilna-service.httproute" "vilna-service.loadroute" "api-gateway.endpointslices" "vilna-service.analysistemplates" "vilna-service.loadscript" "vilna-service.loadtemplate" "vilna-service.loadcronjob" "api-gateway.gatewayRollout" "vilna-service.hpa" "vilna-service.pdb" -}}
{{- $docs = append $docs (include $component $gateway | trim) -}}
{{- end -}}
{{- $docs = append $docs (include "vilna-service.configmap" (include "api-gateway.controlBefore" $control | fromYaml | merge (dict "root" .)) | trim) -}}
{{- range $component := list "vilna-service.serviceaccount" "vilna-service.service" "api-gateway.controlRollout" "vilna-service.pdb" -}}
{{- $docs = append $docs (include $component $control | trim) -}}
{{- end -}}
{{- $docs = append $docs (include "api-gateway.jobs" $control | trim) -}}
{{- /* The PostSync check through iam-gateway, only where values-test.yaml enables it. */ -}}
{{- $docs = append $docs (include "vilna-service.gatewaycheck" $gateway | trim) -}}
{{- if .Values.platformGrants.monitoring -}}
{{- $docs = append $docs (include "api-gateway.servicemonitor" (dict "ctx" $gateway "port" "probe") | trim) -}}
{{- $docs = append $docs (include "api-gateway.servicemonitor" (dict "ctx" $control "port" "http") | trim) -}}
{{- $docs = append $docs (include "api-gateway.rules" $gateway | trim) -}}
{{- end -}}
{{- join "\n---\n" (compact $docs) -}}
{{- end -}}
