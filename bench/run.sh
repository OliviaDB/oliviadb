#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Every number of docs/benchmarks.md "OliviaDB and PostgreSQL": start both containers from
# empty volumes, load the same data, run each workload closed-loop at fixed concurrency and
# the open-loop sweep (highest rate with p99 within 10 ms and 50 ms), on each target.
#
#   bench/run.sh                 # everything (about an hour)
#   WORKLOADS="payment lookup" SECONDS_EACH=10 bench/run.sh
#   OLIVIADB_IMAGE=oliviadb:other TARGETS=olivia bench/run.sh   # an image built elsewhere (no build)
#   ORDER=alt bench/run.sh       # a second round in the other order (OliviaDB first, workloads
#                                # reversed; recall still before remember)
#
#   TARGETS="pg olivia olivia-native" bench/run.sh   # OliviaDB also over its native protocol (port 57655)
#
# Results: bench/results/<date>.jsonl (one JSON object per run), the environment in
# bench/results/<date>.env, and the host's load before each measured run (uptime, and the
# summed CPU % of every process outside the benchmark's containers, 100 = one core) in
# bench/results/<date>.load.jsonl. No process names are recorded.
set -eu
cd "$(dirname "$0")"
OUT=${OUT:-results/$(date +%Y%m%d-%H%M%S)}
mkdir -p results
CONC=${CONCURRENCY:-16}
SECS=${SECONDS_EACH:-20}
# recall before remember: remember adds episodes, and recall's cost grows with them.
WORKLOADS=${WORKLOADS:-"dossier payment page lookup range counter recall remember"}
TARGETS=${TARGETS:-"pg olivia"}
if [ "${ORDER:-}" = alt ]; then
  WORKLOADS=${WORKLOADS_ALT:-"counter range lookup page payment dossier recall remember"}
  TARGETS=$(echo $TARGETS | awk '{for (i = NF; i > 0; i--) printf "%s%s", $i, (i > 1 ? " " : "")}')
fi
SIZE=${SIZE:-"--customers 10000 --accounts 2 --txns 100 --episodes 20000"}
BIN=${BENCH_BIN:-../target/release/oliviadb-bench}
[ -x "$BIN" ] || (cd .. && cargo build --release -p oliviadb-bench)

docker compose down -v >/dev/null 2>&1 || true
if [ -n "${OLIVIADB_IMAGE:-}" ]; then docker compose up -d --no-build --wait; else docker compose up -d --build --wait; fi
{
  echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "host: $(uname -srm); $(sysctl -n machdep.cpu.brand_string 2>/dev/null || grep -m1 'model name' /proc/cpuinfo)"
  echo "docker: $(docker version --format '{{.Server.Version}}'), VM CPUs $(docker info --format '{{.NCPU}}'), VM memory $(docker info --format '{{.MemTotal}}')"
  echo "postgres: $(docker exec oliviadb-bench-pg psql -U bench -tAc 'select version()')"
  echo "oliviadb: image ${OLIVIADB_IMAGE:-oliviadb:bench} ($(docker image inspect --format '{{.Id}}' "${OLIVIADB_IMAGE:-oliviadb:bench}" | cut -c8-19)), checkout $(git -C .. rev-parse --short HEAD)${OLIVIADB_IMAGE_COMMIT:+, image built from $OLIVIADB_IMAGE_COMMIT}"
  echo "order: targets $(echo $TARGETS); workloads $(echo $WORKLOADS)"
  echo "host load before the runs: $(uptime | sed 's/.*load average[s]*: //')"
  echo "sync writes on the data volumes (fsync-probe.sh): postgres $(sh fsync-probe.sh oliviadb-bench-pg /var/lib/postgresql/data); oliviadb $(sh fsync-probe.sh oliviadb-bench-db /data)"
  echo "limits: 4 CPUs, 2 GiB each; concurrency $CONC; $SECS s per run; size $SIZE"
} > "$OUT.env"
cat "$OUT.env"
B() { "$BIN" "$@" --out "$OUT.jsonl"; }
# olivia-native reads the data olivia loads (one server, two front ends).
for t in $TARGETS; do [ "$t" = olivia-native ] || B load --target $t $SIZE; done
c() { [ "$1" = pg ] && echo oliviadb-bench-pg || echo oliviadb-bench-db; }
# Workloads the native protocol does not carry (agent memory and state are HTTP APIs).
native_has() { case "$1" in counter|recall|remember|dossier-calls|payment-cas) return 1 ;; esac; }
# The host's load right before a measured run: other work on the machine shows in the numbers.
hostload() {
  q=$(./quiet.sh)   # waits for a quiet machine (another job's build would be in the numbers)
  l=$(uptime | sed 's/.*load average[s]*: //')
  # Only an aggregate: the CPU % of all processes except the container runtime, the two
  # databases (the Docker VM on macOS, the container processes on Linux) and this harness with
  # its load generator (by process id, this script and its children, and by the generator's
  # name). Measured before each run, while no load generator runs; ps's CPU % is an average
  # over the last seconds, so a generator that just ended would still show without this.
  mine=$(printf '%s\n' $$ $(pgrep -P $$ 2>/dev/null) | paste -sd'|' -)
  gen=$(basename "$BIN")
  other=$(ps -Ao pid=,pcpu=,comm= | awk -v mine="^($mine)$" -v gen="$gen" '{pid=$1; p=$2; $1=""; $2=""; if (pid ~ mine || index($0, gen) || $0 ~ /Virtualization|docker|containerd|vpnkit|qemu|postgres|oliviadb/) next; s+=p} END {printf "%.1f", s}')
  printf '{"workload":"%s","target":"%s","at":"%s","host_load":"%s","other_cpu_pct":%s,"quiet":"%s"}\n' "$1" "$2" "$(date -u +%H:%M:%S)" "$l" "$other" "$q" >> "$OUT.load.jsonl"
}
for w in $WORKLOADS; do
  for t in $TARGETS; do
    [ "$t" = olivia-native ] && ! native_has "$w" && continue
    hostload "$w" "$t"
    B sweep --target $t --workload $w --concurrency "$CONC" --seconds "$SECS" --container "$(c $t)" $SIZE
  done
done
# The change stream: drain what the runs above wrote (payments, inserts), one consumer.
for t in $TARGETS; do hostload cdc "$t"; B run --target $t --workload cdc --seconds "$SECS" --container "$(c $t)" $SIZE; done
echo "results: $OUT.jsonl"
