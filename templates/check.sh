#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Build every starter template on the released image and released client libraries, run its
# tests, and check that its generated client is what `oliviadb codegen` of that release writes.
# Needs Docker with compose. Usage: templates/check.sh [TEMPLATE...]
set -euo pipefail
cd "$(dirname "$0")"
templates=("${@:-fastapi nextjs spring-boot}")
read -ra templates <<<"${templates[*]}"
image=ghcr.io/oliviadb/oliviadb:0.7.1
OLIVIADB_API_KEY="$(openssl rand -hex 24)"
export OLIVIADB_API_KEY
export APP_PORT="${APP_PORT:-18080}"
project=
out=
cleanup() {
  [ -z "$project" ] || docker compose -p "$project" --profile test down -v >/dev/null 2>&1 || true
  [ -z "$out" ] || rm -rf "$out"
}
trap cleanup EXIT

for t in "${templates[@]}"; do
  echo "== $t"
  case "$t" in
    fastapi) lang=python generated=shop_app_v2.py at=. api=2 ;;
    nextjs) lang=ts generated=lib/shop_app_v2.ts at=lib api=2 ;;
    # The starter's @Transactional, AggregateTemplate and start-up schema check take the API 1 classes.
    spring-boot) lang=java generated=src/main/java/com/oliviadb/gen at=src/main/java api=1 ;;
    *) echo "unknown template $t" >&2; exit 2 ;;
  esac
  grep -rq "oliviadb:${image##*:}" "$t/compose.yaml" || { echo "$t: compose.yaml is not on $image" >&2; exit 1; }
  out="$(mktemp -d)"
  chmod 777 "$out"
  # As this user: on Linux the image's own user would leave directories nobody else can remove.
  docker run --rm --user "$(id -u):$(id -g)" -v "$PWD/$t/schema.olv:/schema.olv:ro" -v "$PWD/$t/schema.lock:/schema.lock:ro" -v "$out:/out" --entrypoint oliviadb "$image" \
    codegen /schema.olv --lang "$lang" --profile app --api "$api" --out "/out/$at" >/dev/null
  diff -r -x __pycache__ "$t/$generated" "$out/$generated" ||
    { echo "$t: the generated client is out of date (run oliviadb codegen, see README.md)" >&2; exit 1; }
  rm -rf "$out"
  out=
  project="oliviadb-template-$t-$$"
  (
    cd "$t"
    docker compose -p "$project" up -d --build --wait || { docker compose -p "$project" logs; exit 1; }
    docker compose -p "$project" --profile test run --rm --build test || { docker compose -p "$project" logs; exit 1; }
  )
  docker compose -p "$project" -f "$t/compose.yaml" --profile test down -v >/dev/null 2>&1
  project=
done
echo "templates: ok"
