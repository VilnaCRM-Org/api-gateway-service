{{/*
Argo CD Sync hooks: `iam-migrate`, then `iam-bootstrap`, and then the workloads in wave 0. Each has an
account of its own, which may read its own Secrets only. The accounts and the ConfigMap with the public
keys must exist before the Jobs, so they are in an earlier wave, and the Jobs are no PreSync hooks,
which would run before any wave. The settings are literal, because the ConfigMaps come with wave 0.
*/}}
{{- define "api-gateway.jobs" -}}
{{- $values := .root.Values -}}
{{- $docs := list -}}
{{- if $values.jwt.publicKeys -}}
{{- $docs = append $docs (include "api-gateway.early" (dict "ctx" . "kind" "ConfigMap" "name" "iam-jwt-public-keys" "fields" (dict "data" (dict "jwt-public-keys.pem" $values.jwt.publicKeys)))) -}}
{{- end -}}
{{- /* The gateway reads the file again when it changes, so nothing here restarts a pod. */ -}}
{{- with $values.testTraffic -}}
{{- if .enabled -}}
{{- $rules := dict "tokens" (.tokens | default dict) "syntheticAccounts" (.syntheticAccounts | default dict) | toJson -}}
{{- $docs = append $docs (include "api-gateway.early" (dict "ctx" $ "kind" "ConfigMap" "name" "iam-test-traffic" "fields" (dict "data" (dict "rules.json" $rules)))) -}}
{{- end -}}
{{- end -}}
{{- if $values.migrate.enabled -}}
{{- $database := list (list "database-ca" $values.database.caConfigMap "/etc/service/database-ca") -}}
{{- $secrets := include "api-gateway.secretConfig" (dict "root" .root "entries" (list (printf "DATABASE_PASSWORD=%s/password" $values.database.owner.secret))) | fromYaml -}}
{{- /* The network of a new pod can come some seconds after its container. */ -}}
{{- $config := merge (dict "APP_ENV" "prod" "DEPLOYMENT_ENVIRONMENT" $values.deploymentEnvironment "RES_OPTIONS" (include "api-gateway.resolverOptions" .root) "DATABASE_WAIT_TIMEOUT" "60s" "DATABASE_RUNTIME_ROLE" $values.database.runtime.user "DATABASE_URL" (include "api-gateway.databaseUrl" (dict "root" .root "login" $values.database.owner))) $secrets -}}
{{- $docs = append $docs (include "api-gateway.job" (dict "ctx" . "name" "iam-migrate" "wave" "-2" "args" (list "migrate") "config" $config "files" $database)) -}}
{{- end -}}
{{- if $values.bootstrap.enabled -}}
{{- $args := list "iam-bootstrap" -}}
{{- if $values.bootstrap.adminUserId -}}
{{- $args = concat $args (list "--admin-user" $values.bootstrap.adminUserId) -}}
{{- else -}}
{{- $args = append $args "--without-admin" -}}
{{- end -}}
{{- with $values.bootstrap.iamHost -}}
{{- $args = concat $args (list "--iam-host" .) -}}
{{- end -}}
{{- if $values.serviceAccounts.enabled -}}
{{- range $name, $principal := $values.serviceAccounts.principals -}}
{{- $args = concat $args (list "--principal" (include "api-gateway.principal" (dict "name" $name "principal" $principal)) "--role" (printf "%s=%s" $name $principal.role)) -}}
{{- end -}}
{{- end -}}
{{- /* The command writes to PostgreSQL only. The Kafka, log store and fence settings are checked at
the start and never dialled, so the Job has no egress to them. */ -}}
{{- $config := include "api-gateway.controlCommon" .root | fromYaml -}}
{{- $config = merge $config (include "api-gateway.secretConfig" (dict "root" .root "entries" (include "api-gateway.controlSecrets" .root | fromYamlArray)) | fromYaml) -}}
{{- $_ := set $config "DATABASE_WAIT_TIMEOUT" "60s" -}}
{{- $_ := set $config "SYNC_FENCE_POD_DISCOVERY" "static" -}}
{{- $_ := set $config "SYNC_FENCE_STATIC_PODS" "iam-gateway=iam-gateway-internal:9090" -}}
{{- $docs = append $docs (include "api-gateway.job" (dict "ctx" . "name" "iam-bootstrap" "wave" "-1" "args" $args "config" $config "files" (include "api-gateway.controlFiles" . | fromYamlArray))) -}}
{{- end -}}
{{- join "\n---\n" $docs -}}
{{- end -}}

{{/* An object that a Job needs. Args: dict "ctx" "kind" "name" "fields". */}}
{{- define "api-gateway.early" -}}
{{- $metadata := dict "name" .name "namespace" .ctx.root.Release.Namespace
  "labels" (include "api-gateway.jobLabels" . | fromYaml)
  "annotations" (dict "argocd.argoproj.io/sync-wave" "-3") -}}
{{- toYaml (merge (dict "apiVersion" "v1" "kind" .kind "metadata" $metadata) .fields) -}}
{{- end -}}

{{- define "api-gateway.jobLabels" -}}
app.kubernetes.io/name: {{ .name }}
app.kubernetes.io/instance: {{ .ctx.root.Release.Name }}
app.kubernetes.io/managed-by: {{ .ctx.root.Release.Service }}
app.kubernetes.io/part-of: vilnacrm
{{- end -}}

{{/*
The Job has a new name in each release (`vilna-service.hookname`). Argo CD finds a hook by its name in a
cache that is a little late, so with a fixed name it can take the result of an earlier Job for this one, or hang.
*/}}
{{- define "api-gateway.job" -}}
{{- $spec := include "api-gateway.jobSpec" . -}}
{{ include "api-gateway.early" (dict "ctx" .ctx "kind" "ServiceAccount" "name" .name "fields" (dict "automountServiceAccountToken" false)) }}
---
apiVersion: batch/v1
kind: Job
metadata:
  name: {{ include "vilna-service.hookname" (dict "root" .ctx.root "name" .name "spec" $spec) | quote }}
  namespace: {{ .ctx.root.Release.Namespace | quote }}
  labels:
    {{- include "api-gateway.jobLabels" . | nindent 4 }}
  annotations:
    argocd.argoproj.io/hook: Sync
    argocd.argoproj.io/hook-delete-policy: HookSucceeded,BeforeHookCreation
    argocd.argoproj.io/sync-wave: {{ .wave | quote }}
{{ $spec }}
{{- end -}}

{{/* Apart from the rest, because the name of the Job has a hash of it. */}}
{{- define "api-gateway.jobSpec" -}}
{{- $v := .ctx.v -}}
spec:
  backoffLimit: 2
  activeDeadlineSeconds: 600
  ttlSecondsAfterFinished: 86400
  template:
    metadata:
      labels:
        {{- include "api-gateway.jobLabels" . | nindent 8 }}
        vilna.io/egress-api-server: "true"
        vilna.io/egress-databases: "true"
    spec:
      restartPolicy: Never
      priorityClassName: {{ $v.priorityClassName | quote }}
      serviceAccountName: {{ .name }}
      automountServiceAccountToken: true
      enableServiceLinks: false
      securityContext:
        runAsNonRoot: true
        seccompProfile:
          type: RuntimeDefault
      containers:
        - name: {{ .name }}
          image: {{ printf "%s@%s" $v.image.repository $v.image.digest | quote }}
          imagePullPolicy: IfNotPresent
          args:
            {{- toYaml .args | nindent 12 }}
          env:
            {{- range $key, $value := .config }}
            - name: {{ $key }}
              value: {{ $value | quote }}
            {{- end }}
          resources:
            requests:
              cpu: 50m
              memory: 64Mi
            limits:
              memory: 64Mi
          securityContext:
            {{- include "vilna-service.containerSecurityContext" .ctx | nindent 12 }}
          volumeMounts:
            {{- include "api-gateway.fileMounts" .files | nindent 12 }}
      volumes:
        {{- include "api-gateway.fileVolumes" .files | nindent 8 }}
{{- end -}}
