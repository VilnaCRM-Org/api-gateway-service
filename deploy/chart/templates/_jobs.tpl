{{/*
Argo CD PreSync hooks: `migrate`, then `iam-bootstrap`. On a first install they run before any other
object exists, so they use the default ServiceAccount without a token, and literal settings.
*/}}
{{- define "api-gateway.jobs" -}}
{{- $values := .root.Values -}}
{{- $docs := list -}}
{{- if $values.migrate.enabled -}}
{{- $database := list (list "database-ca" "configMap" $values.database.caConfigMap "/etc/service/database-ca") -}}
{{- $env := include "api-gateway.databaseEnv" (dict "root" .root "login" $values.database.owner) -}}
{{- $docs = append $docs (include "api-gateway.job" (dict "ctx" . "name" "iam-migrate" "wave" "0" "args" (list "migrate") "config" (dict "APP_ENV" "prod") "env" $env "files" $database "egress" (list "databases"))) -}}
{{- end -}}
{{- if $values.bootstrap.enabled -}}
{{- $args := list "iam-bootstrap" "--admin-user" $values.bootstrap.adminUserId "--iam-host" $values.bootstrap.iamHost -}}
{{- if $values.serviceAccounts.enabled -}}
{{- range $values.serviceAccounts.principals -}}
{{- $args = concat $args (list "--principal" (include "api-gateway.principal" .) "--role" (printf "%s=%s" .name .role)) -}}
{{- end -}}
{{- end -}}
{{- /* The command writes to PostgreSQL only. The Kafka, log store and fence settings are checked at
the start and never dialled, so the Job has no egress to them. */ -}}
{{- $config := include "api-gateway.controlCommon" .root | fromYaml -}}
{{- $_ := set $config "SYNC_FENCE_POD_DISCOVERY" "static" -}}
{{- $_ := set $config "SYNC_FENCE_STATIC_PODS" "iam-gateway=iam-gateway-internal:9090" -}}
{{- $env := printf "%s\n%s\n%s"
  (include "api-gateway.databaseEnv" (dict "root" .root "login" $values.database.runtime))
  (include "api-gateway.secretEnv" (list "KAFKA_SASL_PASSWORD" "iam-control" "password"))
  (include "api-gateway.secretEnv" (list "ACCESS_LOG_CURSOR_KEY" "iam-control-access-log" "cursor-key")) -}}
{{- $docs = append $docs (include "api-gateway.job" (dict "ctx" . "name" "iam-bootstrap" "wave" "1" "args" $args "config" $config "env" $env "files" (include "api-gateway.controlFiles" . | fromYamlArray) "egress" (list "databases"))) -}}
{{- end -}}
{{- join "\n---\n" $docs -}}
{{- end -}}

{{- define "api-gateway.job" -}}
{{- $v := .ctx.v -}}
{{- $labels := dict
  "app.kubernetes.io/name" .name
  "app.kubernetes.io/instance" .ctx.root.Release.Name
  "app.kubernetes.io/managed-by" .ctx.root.Release.Service
  "app.kubernetes.io/part-of" "vilnacrm" -}}
apiVersion: batch/v1
kind: Job
metadata:
  name: {{ .name }}
  namespace: {{ .ctx.root.Release.Namespace | quote }}
  labels:
    {{- toYaml $labels | nindent 4 }}
  annotations:
    argocd.argoproj.io/hook: PreSync
    argocd.argoproj.io/hook-delete-policy: BeforeHookCreation
    argocd.argoproj.io/sync-wave: {{ .wave | quote }}
spec:
  backoffLimit: 2
  activeDeadlineSeconds: 600
  template:
    metadata:
      labels:
        {{- toYaml $labels | nindent 8 }}
        {{- range .egress }}
        vilna.io/egress-{{ . }}: "true"
        {{- end }}
    spec:
      restartPolicy: Never
      priorityClassName: {{ $v.priorityClassName | quote }}
      automountServiceAccountToken: false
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
            {{- .env | nindent 12 }}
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
