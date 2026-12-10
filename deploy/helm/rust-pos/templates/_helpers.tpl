{{- define "rust-pos.fullname" -}}
{{- printf "%s-%s" .Release.Name "rust-pos" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "rust-pos.edge.fullname" -}}
{{- printf "%s-edge" (include "rust-pos.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "rust-pos.api.fullname" -}}
{{- printf "%s-api" (include "rust-pos.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "rust-pos.postgres.fullname" -}}
{{- printf "%s-postgres" (include "rust-pos.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "rust-pos.labels" -}}
app.kubernetes.io/name: rust-pos
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end -}}

{{- define "rust-pos.edge.dataDir" -}}/data{{- end -}}
