#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# LongMemEval-V2, the part that needs no language model (docs/benchmarks-longmemeval-v2.md):
#   tools/bench/lme2/run.sh [DATA_DIR]     # downloads 1.2 GB on first use, waits for a quiet machine
set -eu
cd "$(dirname "$0")/../../.."
D=${1:-${TMPDIR:-/tmp}/longmemeval-v2}
H=https://huggingface.co/datasets/xiaowu0162/longmemeval-v2/resolve/main
mkdir -p "$D/haystacks"
for f in questions.jsonl haystacks/lme_v2_small.json trajectories.jsonl checksums.sha256; do
  [ -s "$D/$f" ] || curl -fsSL "$H/$f" -o "$D/$f"
done
(cd "$D" && for f in questions.jsonl haystacks/lme_v2_small.json trajectories.jsonl; do
  want=$(grep " $f\$" checksums.sha256 | cut -d' ' -f1); got=$(shasum -a 256 "$f" | cut -d' ' -f1)
  [ "$want" = "$got" ] || { echo "checksum of $f differs" >&2; exit 1; }
done)
cargo build -q --release -p oliviadb-memory --example lme2_probe
while :; do
  l=$(sysctl -n vm.loadavg 2>/dev/null | awk '{print $2}' || cut -d' ' -f1 /proc/loadavg)
  [ "${l%%.*}" -lt "${MAX_LOAD:-12}" ] && break
  echo "load $l: waiting" >&2; sleep 30
done
echo "load before: $l"
"${CARGO_TARGET_DIR:-target}/release/examples/lme2_probe" "$D"
echo "load after: $(sysctl -n vm.loadavg 2>/dev/null || cat /proc/loadavg)"
