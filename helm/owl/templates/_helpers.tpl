{{/*
Shared labels and the Postgres URL, so a change lands everywhere at once.
*/}}

{{- define "owl.labels" -}}
app.kubernetes.io/part-of: abds-owl
app.kubernetes.io/managed-by: {{ .Release.Service }}
helm.sh/chart: {{ .Chart.Name }}-{{ .Chart.Version }}
{{- end }}

{{- define "owl.image" -}}
{{- printf "%s/%s/%s:%s" .Values.image.registry .Values.image.repository .binary | replace "//" "/" -}}
{{- end }}

{{/*
Demo-only: the password is a plain value, not a Secret reference. Anything
real takes it from a Secret; values.yaml says so.
*/}}
{{- define "owl.databaseUrl" -}}
{{- printf "postgres://%s:%s@owl-postgres:5432/%s" .Values.postgres.user .Values.postgres.password .Values.postgres.database -}}
{{- end }}
