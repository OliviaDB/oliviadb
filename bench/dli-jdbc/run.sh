#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# DL/I programs on OliviaDB (in process and through its DL/I server) and on a DL/I-to-JDBC
# adapter over PostgreSQL: the same Java program, the same data and calls, two rounds in
# alternated order. See README.md.
#   bench/dli-jdbc/run.sh                       # both rounds (about 30 minutes)
#   TARGETS="olivia-server" BENCH_WORKLOADS="gu gnp-dossier" bench/dli-jdbc/run.sh   # one target, some workloads
#   BENCH_CUSTOMERS=400 BENCH_OPS=800 BENCH_PROGRAMS="1 4" bench/dli-jdbc/run.sh   # a short trial
# Needs: Docker, a JDK 17+ ($JAVA or java), Maven, and OLIVIADB_JNI_LIB naming the
# liboliviadb_dli_jni of the build under test (else the library the jar carries).
set -euo pipefail
cd "$(dirname "$0")"
OUT=${OUT:-results/$(date +%Y%m%d-%H%M%S)}
W=${WORK:-$(mktemp -d)}
JAVA=${JAVA:-java}
mkdir -p results
mvn -q -B package dependency:build-classpath -Dmdep.outputFile="$W/cp.txt" ${MAVEN_ARGS:-}
CP="${BENCH_DLI_CLASSPATH:+$BENCH_DLI_CLASSPATH:}target/dli-jdbc-0.jar:$(cat "$W/cp.txt")"
docker compose down -v >/dev/null 2>&1 || true
docker compose up -d --wait
if [ "${BENCH_RTT_MS:-0}" != 0 ]; then   # a network round trip between the program and each server (../latency.sh)
  for c in oliviadb-dlijdbc-pg oliviadb-dlijdbc-db; do sh ../latency.sh $c "$BENCH_RTT_MS"; done
fi
docker cp oliviadb-dlijdbc-db:/data/tls/server.pem "$W/server.pem"
echo bench-only-key-0123456789 > "$W/key"   # the key compose.yml gives the container (a benchmark-only value)
others() { # CPU % of the containers outside this benchmark, summed (no names recorded)
  docker stats --no-stream --format '{{.Name}} {{.CPUPerc}}' | awk '$1 !~ /^oliviadb-dlijdbc-/ {gsub("%","",$2); s+=$2; n++} END {printf "%d containers, %.1f %%", n, s}'
}
{
  echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "host: $(uname -srm); $(sysctl -n machdep.cpu.brand_string 2>/dev/null || grep -m1 'model name' /proc/cpuinfo)"
  echo "docker: VM CPUs $(docker info --format '{{.NCPU}}'), VM memory $(docker info --format '{{.MemTotal}}')"
  echo "oliviadb image: ${OLIVIADB_IMAGE:-oliviadb:bench}; checkout $(git rev-parse --short HEAD); jni: ${OLIVIADB_JNI_LIB:+given}"
  echo "added network delay on each server's replies: ${BENCH_RTT_MS:-0} ms"
  echo "call groups: ${BENCH_CALL_GROUPS:-0}; size: ${BENCH_CUSTOMERS:-50000} customers; programs ${BENCH_PROGRAMS:-1 16}; ops ${BENCH_OPS:-20000}"
  echo "load before: $(uptime | sed 's/.*load average[s]*: //'); other containers: $(others)"
  echo "sync writes on the data volumes (../fsync-probe.sh): postgres $(sh ../fsync-probe.sh oliviadb-dlijdbc-pg /var/lib/postgresql/data); oliviadb $(sh ../fsync-probe.sh oliviadb-dlijdbc-db /data)"
} > "$OUT.env"
go() { # target round [--load]
  local e=()
  [ "$1" = olivia-server ] && e=(OLIVIADB_DLI_SERVER=localhost:57656 OLIVIADB_DLI_KEY_FILE="$W/key" OLIVIADB_DLI_CA_FILE="$W/server.pem")
  q=$(../quiet.sh)   # waits for a quiet machine; recorded with the load
  echo "{\"round\":\"$2\",\"target\":\"$1\",\"host_load\":\"$(uptime | sed 's/.*load average[s]*: //')\",\"other_containers\":\"$(others)\",\"quiet\":\"$q\"}" >> "$OUT.load.jsonl"
  env ${e[@]+"${e[@]}"} BENCH_STORE="$W/store" "$JAVA" -cp "$CP" bench.DliJdbc "$@" >> "$OUT.jsonl"
}
TARGETS=${TARGETS:-pg olivia-server olivia-local}   # e.g. TARGETS=olivia-server for one target (compare.py then has nothing to compare)
for t in $TARGETS; do go $t 1 --load; done
for t in $(printf '%s\n' $TARGETS | sed '1!G;h;$!d'); do go $t 2; done
echo "load after: $(uptime | sed 's/.*load average[s]*: //'); other containers: $(others)" >> "$OUT.env"
python3 -I compare.py "$OUT.jsonl"
