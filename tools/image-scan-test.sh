#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# tools/image-scan.sh passes --platform to the image scans; this checks the platform it derives from
# the architecture (no Docker needed): x86_64 and amd64 are linux/amd64, aarch64 and arm64 are
# linux/arm64, anything else is refused.
set -eu
cd "$(dirname "$0")"
for pair in x86_64:linux/amd64 amd64:linux/amd64 aarch64:linux/arm64 arm64:linux/arm64; do
  arch=${pair%%:*}; want=${pair#*:}
  got=$(OLIVIADB_SCAN_ARCH=$arch OLIVIADB_SCAN_PRINT_PLATFORM=1 sh image-scan.sh any:image)
  [ "$got" = "$want" ] || { echo "image-scan: $arch gives $got, expected $want" >&2; exit 1; }
done
if OLIVIADB_SCAN_ARCH=riscv64 OLIVIADB_SCAN_PRINT_PLATFORM=1 sh image-scan.sh any:image >/dev/null 2>&1; then
  echo "image-scan: riscv64 was accepted" >&2; exit 1
fi
grep -q -- '--platform \$PLATFORM' image-scan.sh || { echo "image-scan: the scans no longer pass --platform" >&2; exit 1; }
echo "image-scan platform: ok"
