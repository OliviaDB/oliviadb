#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Write-time deduplication of agent memory on the labelled set (docs/benchmarks-dedup.md):
#   tools/bench/dedup/run.sh            # builds the example, runs the 920 pairs, prints the tables
#   REGEN=1 tools/bench/dedup/run.sh    # also rebuilds bench/dedup/pairs.json from make_set.py first
set -eu
cd "$(dirname "$0")/../../.."
[ -z "${REGEN:-}" ] || python3 tools/bench/dedup/make_set.py > bench/dedup/pairs.json
cargo run -q --release -p oliviadb-memory --example dedup_bench -- bench/dedup/pairs.json > "${TMPDIR:-/tmp}/dedup-decisions.jsonl"
python3 tools/bench/dedup/score.py bench/dedup/pairs.json "${TMPDIR:-/tmp}/dedup-decisions.jsonl"
