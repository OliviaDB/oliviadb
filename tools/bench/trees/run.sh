#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Tree workloads against PostgreSQL's tree patterns (docs/benchmarks-trees.md). One command:
#
#   tools/bench/trees/run.sh            # three rounds, waits for a quiet machine (load below 12)
#   OLIVIADB_IMAGE=oliviadb:other tools/bench/trees/run.sh
#
# Starts both servers from empty volumes (compose.yml), loads the same trees, runs the
# operations, checks that every pattern and OliviaDB return the same subtrees before and after the
# writes, writes results/<date>.json and <date>.env, and removes the containers and volumes.
set -eu
cd "$(dirname "$0")"
PY=${PYTHON:-python3}
$PY -c 'import psycopg' 2>/dev/null || { echo 'needs: pip install "psycopg[binary]"' >&2; exit 1; }
IMG=${OLIVIADB_IMAGE:-oliviadb:trees}
export OLIVIADB_IMAGE=$IMG
if [ -z "${OLIVIADB_IMAGE_SET:-}" ] && ! docker image inspect "$IMG" >/dev/null 2>&1; then
  (cd ../../.. && docker build -f docker/Dockerfile -t "$IMG" --build-arg OLIVIADB_REVISION="$(git rev-parse HEAD)" .)
fi
OUT=results/$(date +%Y%m%d-%H%M%S)
mkdir -p results
docker compose down -v >/dev/null 2>&1 || true
docker compose up -d --wait
{
  echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "host: $(uname -srm); $(sysctl -n machdep.cpu.brand_string 2>/dev/null || grep -m1 'model name' /proc/cpuinfo); $(sysctl -n hw.memsize 2>/dev/null)"
  echo "docker: $(docker version --format '{{.Server.Version}}'), VM CPUs $(docker info --format '{{.NCPU}}'), VM memory $(docker info --format '{{.MemTotal}}')"
  echo "postgres: $(docker exec oliviadb-trees-pg psql -U bench -tAc 'select version()'); ltree $(docker exec oliviadb-trees-pg psql -U bench -tAc "select default_version from pg_available_extensions where name='ltree'")"
  echo "oliviadb: image $IMG ($(docker image inspect --format '{{.Id}}' "$IMG" | cut -c8-19)), checkout $(git rev-parse --short HEAD)"
  echo "python: $($PY --version), psycopg $($PY -c 'import psycopg;print(psycopg.__version__)')"
  echo "limits: 4 CPUs, 2 GiB each; one client connection each, TLS on both"
} > "$OUT.env"
cat "$OUT.env"
status=0
$PY bench_trees.py --out "$OUT.json" "$@" || status=$?
docker compose down -v >/dev/null 2>&1 || true
exit $status
