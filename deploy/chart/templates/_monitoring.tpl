{{/* The library template with the metrics on a port of the Service. Args: dict "ctx" "port". */}}
{{- define "api-gateway.servicemonitor" -}}
{{- $v := deepCopy .ctx.v -}}
{{- $_ := set $v "metrics" (dict "name" .port "path" "/metrics" "serviceMonitor" (dict "enabled" true)) -}}
{{- include "vilna-service.servicemonitor" (dict "root" .ctx.root "v" $v) -}}
{{- end -}}

{{/*
A series of a pod, whichever way the platform labels it: a target in this namespace has `namespace`,
an exporter that reports on other namespaces has `exported_namespace`. Args: dict "metric",
"namespace", "match" (more matchers), "range".
*/}}
{{- define "api-gateway.podSeries" -}}
{{- $match := .match -}}
{{- $range := .range | default "" -}}
{{- $one := printf "%s{namespace=\"%s\",%s}%s" .metric .namespace $match $range -}}
{{- $two := printf "%s{exported_namespace=\"%s\",%s}%s" .metric .namespace (replace "pod=" "exported_pod=" $match | replace "container=" "exported_container=") $range -}}
{{- if .rate -}}
{{- printf "(rate(%s) or rate(%s))" $one $two -}}
{{- else -}}
{{- printf "(%s or %s)" $one $two -}}
{{- end -}}
{{- end -}}

{{/* The alerts of docs/alerts.md. Every one names its heading there. */}}
{{- define "api-gateway.rules" -}}
{{- $values := .root.Values -}}
{{- $ns := .root.Release.Namespace -}}
{{- $a := $values.alerts.availability -}}
{{- $bound := trimSuffix "s" $values.freshnessHardBound | int -}}
{{- $gateway := printf "namespace=\"%s\",job=~\"iam-gateway(-canary)?\"" $ns -}}
{{- $control := printf "namespace=\"%s\",job=\"iam-control\"" $ns -}}
{{- $rules := list -}}

{{- range $name, $replicas := dict "iam-gateway" (int .v.replicas) "iam-control" (int $values.control.replicas) -}}
{{- if gt $replicas 1 -}}
{{- /* Without the readiness of the pods the scraped pods are counted, and without any the count is 0. */ -}}
{{- $ready := printf "sum(kube_pod_status_ready{exported_namespace=\"%s\",exported_pod=~\"%s-[0-9a-z]+-[0-9a-z]+\",condition=\"true\"})" $ns $name -}}
{{- $up := printf "count(max by (pod) (up{namespace=\"%s\",job=~\"%s(-canary)?\"}) == 1)" $ns $name -}}
{{- $rules = append $rules (dict "alert" "IamGatewayReplicasNotReady" "service" $name "severity" "critical" "for" $a.notReadyMinutes
  "expr" (printf "(%s or %s or vector(0)) < %d" $ready $up $replicas)
  "summary" (printf "%s has fewer than %d ready pods." $name $replicas)) -}}
{{- end -}}
{{- end -}}

{{- $resources := .v.resources -}}
{{- $cpu := include "api-gateway.podSeries" (dict "metric" "container_cpu_usage_seconds_total" "namespace" $ns "match" "pod=~\"iam-gateway-.+\",container=\"iam-gateway\"" "range" "[5m]" "rate" true) -}}
{{- $cpuLimit := mulf (trimSuffix "m" $resources.requests.cpu | float64) 0.001 $a.cpuOfRequest -}}
{{- $rules = append $rules (dict "alert" "IamGatewaySaturation" "service" "iam-gateway" "resource" "cpu" "severity" "warning" "for" $a.saturationMinutes
  "expr" (printf "max(%s) > %.4f" $cpu $cpuLimit)
  "summary" (printf "A pod of iam-gateway uses more than %.0f %% of its CPU request." (mulf $a.cpuOfRequest 100))) -}}
{{- $memory := include "api-gateway.podSeries" (dict "metric" "container_memory_working_set_bytes" "namespace" $ns "match" "pod=~\"iam-gateway-.+\",container=\"iam-gateway\"") -}}
{{- $memoryLimit := mulf (trimSuffix "Mi" $resources.limits.memory | float64) 1048576 $a.memoryOfLimit -}}
{{- $rules = append $rules (dict "alert" "IamGatewaySaturation" "service" "iam-gateway" "resource" "memory" "severity" "warning" "for" $a.saturationMinutes
  "expr" (printf "max(%s) > %.0f" $memory $memoryLimit)
  "summary" (printf "A pod of iam-gateway uses more than %.0f %% of its memory limit." (mulf $a.memoryOfLimit 100))) -}}

{{- $p95 := printf "histogram_quantile(0.95, sum by (le) (rate(gateway_residence_seconds_bucket{%s}[5m])))" $gateway -}}
{{- $rules = append $rules (dict "alert" "IamGatewaySaturation" "service" "iam-gateway" "resource" "latency" "severity" "warning" "for" $a.saturationMinutes
  "expr" (printf "%s > %.6f" $p95 (mulf $values.alerts.p95BudgetSeconds $a.p95OfBudget))
  "summary" (printf "The p95 residence time of iam-gateway is above %.0f %% of its budget." (mulf $a.p95OfBudget 100))) -}}
{{- $rules = append $rules (dict "alert" "IamGatewayLatencyOverBudget" "service" "iam-gateway" "severity" "critical" "for" $a.saturationMinutes
  "expr" (printf "%s > %.6f" $p95 (float64 $values.alerts.p95BudgetSeconds))
  "summary" "The p95 residence time of iam-gateway is above its budget.") -}}

{{- $rules = append $rules (dict "alert" "IamPolicyStateStale" "service" "iam-gateway" "source" "freshness" "severity" "critical" "for" $a.staleMinutes
  "expr" (printf "min by (pod) (policy_fresh{%s}) == 0" $gateway)
  "summary" "A pod of iam-gateway has a stale policy state and refuses requests.") -}}
{{- $rules = append $rules (dict "alert" "IamPolicyStateStale" "service" "iam-gateway" "source" "proof-age" "severity" "critical" "for" $a.staleMinutes
  "expr" (printf "max by (pod) (policy_proof_age_seconds{%s}) > %.2f" $gateway (mulf $bound $a.proofAgeOfBound))
  "summary" (printf "The freshness proof of a pod of iam-gateway is older than %.0f %% of FRESHNESS_HARD_BOUND." (mulf $a.proofAgeOfBound 100))) -}}
{{- $rules = append $rules (dict "alert" "IamPolicyStateStale" "service" "iam-control" "source" "outbox" "severity" "critical" "for" $a.staleMinutes
  "expr" (printf "max(outbox_oldest_unpublished_seconds{%s}) > %d" $control (int $a.outboxAgeSeconds))
  "summary" (printf "A policy change has waited more than %d seconds to be published." (int $a.outboxAgeSeconds))) -}}

{{- $rules = append $rules (dict "alert" "IamAuditLaneClosed" "service" "iam-gateway" "severity" "critical" "for" 2
  "expr" (printf "sum by (pod) (increase(access_log_dropped_total{%s,lane=\"audit\"}[5m])) > 0" $gateway)
  "summary" "iam-gateway cannot store audit records and refuses the requests that need one.") -}}
{{- $rules = append $rules (dict "alert" "IamRevocationSlow" "service" "iam-control" "severity" "critical" "for" 5
  "expr" (printf "histogram_quantile(0.99, sum by (le) (rate(revocation_propagation_seconds_bucket{%s}[10m]))) > 1" $control)
  "summary" "The p99 time until a revocation reaches every gateway is above 1 second.") -}}
{{- $rules = append $rules (dict "alert" "IamRateLimitStoreDegraded" "service" "iam-gateway" "severity" "warning" "for" 5
  "expr" (printf "sum(rate(rate_limit_store_degraded{%s}[5m])) > 0" $gateway)
  "summary" "iam-gateway limits requests per pod, because the shared store does not answer.") -}}
{{- $rules = append $rules (dict "alert" "IamCertificateReloadFailed" "service" "iam-gateway" "severity" "warning" "for" 0
  "expr" (printf "sum(increase(tls_reload_failures_total{%s}[24h])) > 0" $gateway)
  "summary" "iam-gateway refused a new certificate and still serves the old one, which will expire.") -}}
{{- $rules = append $rules (dict "alert" "IamClientAddressRefused" "service" "iam-gateway" "severity" "warning" "for" 5
  "expr" (printf "sum(rate(proxy_header_refused_total{%s}[5m])) > 0" $gateway)
  "summary" "iam-gateway cannot read the client address that the edge passes on.") -}}

{{- $rendered := list -}}
{{- range $rule := $rules -}}
{{- $labels := pick $rule "severity" "service" "resource" "source" -}}
{{- $runbook := printf "https://github.com/VilnaCRM-Org/api-gateway-service/blob/main/docs/alerts.md#%s" (lower $rule.alert) -}}
{{- $rendered = append $rendered (dict "alert" $rule.alert "expr" $rule.expr "for" (printf "%dm" (int (index $rule "for"))) "labels" $labels "annotations" (dict "summary" $rule.summary "runbook_url" $runbook)) -}}
{{- end -}}
{{- $v := deepCopy .v -}}
{{- $_ := set $v "prometheusRule" (dict "enabled" true "rules" $rendered) -}}
{{- include "vilna-service.prometheusrule" (dict "root" .root "v" $v) -}}
{{- end -}}
