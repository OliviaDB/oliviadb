{{- define "oliviadb.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/* At most 52 characters: a StatefulSet's pods carry the label controller-revision-hash=<name>-<hash of
up to 10 characters>, and a label value has at most 63; a longer name creates no pod. */}}
{{- define "oliviadb.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 52 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 52 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 52 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "oliviadb.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{ include "oliviadb.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "oliviadb.selectorLabels" -}}
app.kubernetes.io/name: {{ include "oliviadb.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{- define "oliviadb.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "oliviadb.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{/* The image reference: the only place the values of the image block are joined. */}}
{{- define "oliviadb.image" -}}
{{- $reg := .Values.image.registry -}}
{{- $repo := default (index .Values.image.variants .Values.image.variant) .Values.image.repository -}}
{{- if not $repo -}}{{- fail (printf "image.variant %q is not in image.variants and image.repository is empty" .Values.image.variant) -}}{{- end -}}
{{- $base := ternary $repo (printf "%s/%s" $reg $repo) (empty $reg) -}}
{{- if .Values.image.digest -}}
{{- printf "%s@%s" $base .Values.image.digest -}}
{{- else -}}
{{- printf "%s:%s" $base (default .Chart.AppVersion .Values.image.tag) -}}
{{- end -}}
{{- end -}}

{{/* Name of the Secret or ConfigMap that holds auth.json; empty when none is given. */}}
{{- define "oliviadb.authSource" -}}
{{- if and .Values.auth.existingSecret .Values.oidc.issuer -}}
{{- fail "give auth.existingSecret or oidc.issuer, not both" -}}
{{- end -}}
{{- if and .Values.oidc.caSecret .Values.oidc.caConfigMap -}}
{{- fail "give oidc.caSecret or oidc.caConfigMap, not both" -}}
{{- end -}}
{{- if and (or .Values.oidc.caSecret .Values.oidc.caConfigMap) (not .Values.oidc.issuer) -}}
{{- fail "oidc.caSecret and oidc.caConfigMap go with oidc.issuer; with auth.existingSecret set jwt.jwks_ca_file in your file" -}}
{{- end -}}
{{- if .Values.auth.existingSecret -}}secret{{- else if .Values.oidc.issuer -}}configmap{{- else -}}none{{- end -}}
{{- end -}}
