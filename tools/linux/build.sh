#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Builds the Linux glibc binaries and libraries of a release against glibc FLOOR (OliviaDB/oliviadb#943):
# cargo-zigbuild with zig as the C compiler and linker, so neither the Rust nor the C code takes a
# symbol of the runner's newer glibc, and copies them into target/release as the other platforms'
# builds leave them.
# usage: build.sh TARGET     (x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu)
# Needs zig and cargo-zigbuild on PATH (tools/macos/cross-tools.sh pins them).
set -eu
TARGET=${1:?usage: build.sh TARGET}
HERE=$(cd "$(dirname "$0")" && pwd)
FLOOR=$(cat "$HERE/glibc-floor")
case "$TARGET" in x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu) ;; *) echo "build: unknown target $TARGET" >&2; exit 1;; esac
cargo zigbuild --release --locked --target "$TARGET.$FLOOR" -p oliviadb-ops -p oliviadb-server -p oliviadb-sql -p oliviadb-lsp -p oliviadb-mcp -p oliviadb-dlipp -p oliviadb-dlirun -p oliviadb-dli-lib -p oliviadb-dli-region -p oliviadb-dli-jni -p oliviadb-embedded-ffi -p oliviadb-embedded-jni -p oliviadb-embedded-node
OUT=${CARGO_TARGET_DIR:-target}
mkdir -p target/release
for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-lsp oliviadb-mcp oliviadb-dlipp oliviadb-cobc oliviadb-dlirun liboliviadb_dli.so liboliviadb_dli.a liboliviadb_dli_region.a liboliviadb_dli_jni.so \
         liboliviadb_embedded_ffi.so liboliviadb_embedded_jni.so liboliviadb_embedded_node.so; do
  cp "$OUT/$TARGET/release/$f" target/release/
done
