#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Every check of the core repository, as CI and the acceptance of a branch run them:
# build, the workspace's tests, rustfmt, clippy, third-party licences, the DL/I citation
# lint, the pinned spec/ copy, and that no open crate depends on anything outside open/.
#
#   ./check.sh               # all of it
#   ./check.sh --docker      # also build the core and native images and test them
#                            # (tools/docker-test.sh, tools/native-test.sh)
set -eu
cd "$(dirname "$0")"
step() { printf '\n== %s\n' "$*"; }
step rustfmt
cargo fmt --all --check
step build
cargo build --release --workspace --locked
step tests
cargo test --release --workspace --locked --no-fail-fast
step clippy
cargo clippy --release --workspace --all-targets --locked -- -D warnings
cargo clippy --release -p oliviadb-mcp --features models --all-targets --locked -- -D warnings
step licences
python3 tools/licenses.py --check
step "elle workload"
python3 tools/elle/workload_test.py
step "citation lint"
python3 tools/dli-citations.py --stale
step "spec pin"
sh tools/check-spec-pin.sh
step "release smoke scripts"
bash tools/release-smoke/selftest.sh
step "open dependencies"
sh tools/check-open-deps.sh
if [ "${1:-}" = "--docker" ]; then
  step "core and native images"
  sh tools/docker-test.sh
  sh tools/native-test.sh
fi
echo
echo "check.sh: all checks passed"
