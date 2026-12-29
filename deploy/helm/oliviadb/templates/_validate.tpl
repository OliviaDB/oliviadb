{{/*
What the image refuses at its start (docker/entrypoint.sh) and the chart's values can ask for,
refused when the chart is rendered instead of by a pod that restarts for ever. Not used with
config.existingConfigMap: the server then starts on your server.json and no variable is read.
*/}}
{{- define "oliviadb.validate" -}}
{{- $env := .Values.env | default dict -}}
{{- $audit := .Values.audit | default dict -}}
{{- /* A variable of `env` comes after the chart's own of the same name, so it wins. */ -}}
{{- $log := get $env "OLIVIADB_AUDIT_LOG" | default $audit.log | default "" -}}
{{- $fail := get $env "OLIVIADB_AUDIT_FAIL" | default $audit.fail | default "" -}}
{{- if and (eq $fail "closed") (not $log) -}}
{{- fail "audit.fail=closed needs audit.log (stdout or a file)" -}}
{{- end -}}
{{- $words := dict
  "OLIVIADB_NATIVE" (list "1" "0")
  "OLIVIADB_AUDIT_FAIL" (list "open" "closed")
  "OLIVIADB_AUTH" (list "generated" "external")
  "OLIVIADB_DEMO" (list "1" "0")
  "OLIVIADB_UPGRADE_FORMAT" (list "1" "0")
  "OLIVIADB_DLI_RUNTIME" (list "ebcdic" "ascii-be" "ascii-le")
  "OLIVIADB_MODELS_EMBEDDER" (list "bge-small-en-v1.5" "all-MiniLM-L6-v2" "lexical")
  "OLIVIADB_MODELS_RERANKER" (list "1" "0")
  "OLIVIADB_MODELS_GUARD" (list "1" "0")
  "OLIVIADB_MODELS_MASKER" (list "1" "0")
  "OLIVIADB_SQL" (list "1" "0")
  "OLIVIADB_SQL_WRITES" (list "1" "0")
  "OLIVIADB_CROSS_TXN" (list "1" "0")
  "OLIVIADB_MCP_DATA" (list "1" "0")
-}}
{{- range $name, $allowed := $words -}}
{{- $v := get $env $name -}}
{{- if and $v (not (has $v $allowed)) -}}
{{- fail (printf "env.%s: expected %s, not %q" $name (join " or " $allowed) $v) -}}
{{- end -}}
{{- end -}}
{{- $http := get $env "OLIVIADB_HTTP_LIMITS" -}}
{{- if and $http (not (regexMatch "^([Oo][Ff][Ff]|0|1)$" $http)) -}}
{{- fail (printf "env.OLIVIADB_HTTP_LIMITS: expected off or 0 or 1, not %q" $http) -}}
{{- end -}}
{{- /* name: smallest, largest */ -}}
{{- $numbers := dict
  "OLIVIADB_CACHE_MB" (list 1 1048576)
  "OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS" (list 0 4294967295)
  "OLIVIADB_MEMTABLE_MB" (list 1 1048576)
  "OLIVIADB_RECALL_INDEX_MB" (list 1 1048576)
  "OLIVIADB_CHANGE_INTERVAL_MS" (list 10 60000)
  "OLIVIADB_TXN_DEFAULT_RECORDS" (list 1 4294967295)
  "OLIVIADB_TXN_MAX_RECORDS" (list 1 4294967295)
  "OLIVIADB_TXN_MAX_BYTES" (list 1 999999999999999999)
  "OLIVIADB_DEMO_CUSTOMERS" (list 1 100000)
  "OLIVIADB_DEMO_DAYS" (list 1 364)
  "OLIVIADB_DEMO_SEED" (list 0 999999999999999999)
-}}
{{- range $name, $range := $numbers -}}
{{- $v := get $env $name -}}
{{- if $v -}}
{{- $lo := index $range 0 | int64 -}}
{{- $hi := index $range 1 | int64 -}}
{{- $form := "^[0-9]{1,18}$" -}}
{{- if or (hasPrefix "OLIVIADB_TXN_" $name) (eq $name "OLIVIADB_CHANGE_INTERVAL_MS") -}}
{{- $form = "^[1-9][0-9]{0,17}$" -}}
{{- end -}}
{{- if or (not (regexMatch $form $v)) (lt (atoi $v | int64) $lo) (gt (atoi $v | int64) $hi) -}}
{{- fail (printf "env.%s: a whole number, %d to %d, not %q" $name $lo $hi $v) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if gt (get $env "OLIVIADB_TXN_DEFAULT_RECORDS" | default "0" | atoi) (get $env "OLIVIADB_TXN_MAX_RECORDS" | default "256" | atoi) -}}
{{- fail "env.OLIVIADB_TXN_DEFAULT_RECORDS must be at most env.OLIVIADB_TXN_MAX_RECORDS (256 when not set)" -}}
{{- end -}}
{{- $wait := get $env "OLIVIADB_DLI_LOCK_TIMEOUT" -}}
{{- if and $wait (not (and (regexMatch "^[0-9]+(\\.[0-9]+)?$" $wait) (regexMatch "[1-9]" $wait))) -}}
{{- fail (printf "env.OLIVIADB_DLI_LOCK_TIMEOUT: a number of seconds above 0, not %q" $wait) -}}
{{- end -}}
{{- /* Written into server.json between quotes. */ -}}
{{- range $name := list "OLIVIADB_TENANT" "OLIVIADB_PRINCIPAL" "OLIVIADB_ADMIN_PRINCIPAL" "OLIVIADB_SCHEMA" "OLIVIADB_SQL_USER" "OLIVIADB_REPLICA" "OLIVIADB_LIBRARY" "OLIVIADB_AGENT_PSB" "OLIVIADB_DLI_STORE" "OLIVIADB_DLI_LIBRARY" "OLIVIADB_DLI_PSB" "OLIVIADB_DLI_PROGRAMS" "OLIVIADB_DLI_TENANT" "OLIVIADB_DLI_SOCKET" "OLIVIADB_DLI_DATABASES" "OLIVIADB_DLI_RANDOMIZERS" "OLIVIADB_MODELS" "OLIVIADB_AUDIT_LOG" -}}
{{- if regexMatch "[\"\\\\]|[[:cntrl:]]" (get $env $name | default "") -}}
{{- fail (printf "env.%s: a quote, a backslash and control characters are not accepted" $name) -}}
{{- end -}}
{{- end -}}
{{- if regexMatch "[\"\\\\]|[[:cntrl:]]" ($audit.log | default "") -}}
{{- fail "audit.log: a quote, a backslash and control characters are not accepted" -}}
{{- end -}}
{{- /* The chart runs the image with OLIVIADB_AUTH=external: no demo, and SQL needs a verifier file. */ -}}
{{- $auth := get $env "OLIVIADB_AUTH" | default "external" -}}
{{- if eq $auth "external" -}}
{{- if eq (get $env "OLIVIADB_DEMO" | default "0") "1" -}}
{{- fail "env.OLIVIADB_DEMO=1 needs generated credentials, which the chart does not use" -}}
{{- end -}}
{{- $sql := get $env "OLIVIADB_SQL" | default "" -}}
{{- $asked := or (eq $sql "1") (eq (get $env "OLIVIADB_SQL_WRITES" | default "0") "1") (get $env "OLIVIADB_REPLICA") (get $env "OLIVIADB_LIBRARY") (get $env "OLIVIADB_AGENT_PSB") -}}
{{- if and (ne $sql "0") $asked -}}
{{- fail "the chart does not configure the SQL projection (the image needs a verifier file for it): leave env.OLIVIADB_SQL, OLIVIADB_SQL_WRITES, OLIVIADB_REPLICA, OLIVIADB_LIBRARY and OLIVIADB_AGENT_PSB out, or set OLIVIADB_SQL=0" -}}
{{- end -}}
{{- end -}}
{{- if get $env "OLIVIADB_DLI_STORE" -}}
{{- if not (get $env "OLIVIADB_DLI_LIBRARY") -}}
{{- fail "env.OLIVIADB_DLI_STORE needs env.OLIVIADB_DLI_LIBRARY" -}}
{{- end -}}
{{- if not (or (get $env "OLIVIADB_DLI_PSB") (get $env "OLIVIADB_DLI_PROGRAMS")) -}}
{{- fail "env.OLIVIADB_DLI_STORE needs env.OLIVIADB_DLI_PSB, env.OLIVIADB_DLI_PROGRAMS, or both" -}}
{{- end -}}
{{- $tenant := get $env "OLIVIADB_DLI_TENANT" | default "" -}}
{{- if and $tenant (regexMatch "^[, ]+$" $tenant) -}}
{{- fail (printf "env.OLIVIADB_DLI_TENANT: no tenant in %q" $tenant) -}}
{{- end -}}
{{- range $entry := regexSplit "[, ]+" (get $env "OLIVIADB_DLI_RANDOMIZERS" | default "") -1 -}}
{{- if and $entry (not (regexMatch "^.+=.+$" $entry)) -}}
{{- fail (printf "env.OLIVIADB_DLI_RANDOMIZERS: %q is not MODULE=OLVHASH1 or MODULE=/path/lib.so" $entry) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if and (get $env "OLIVIADB_MODELS_BLOCK") (get $env "OLIVIADB_MODELS") -}}
{{- fail "env.OLIVIADB_MODELS_BLOCK and env.OLIVIADB_MODELS: give one" -}}
{{- end -}}
{{- $mcpTools := get $env "OLIVIADB_MCP_TOOLS" | default "" -}}
{{- if $mcpTools -}}
{{- if regexMatch "[\"\\\\]|[[:cntrl:]]" $mcpTools -}}
{{- fail "env.OLIVIADB_MCP_TOOLS: a quote, a backslash and control characters are not accepted" -}}
{{- end -}}
{{- range $raw := splitList "," $mcpTools -}}
{{- $g := trim $raw -}}
{{- if not (has $g (list "memory" "memory-core" "state" "swarm")) -}}
{{- fail (printf "env.OLIVIADB_MCP_TOOLS: unknown tool group %q; expected memory, memory-core, state or swarm" $g) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- end -}}
