#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Builds the macOS binaries and libraries of a release on a Linux host (OliviaDB/oliviadb#372):
# cargo-zigbuild with zig as the C compiler and linker (zig's own libSystem stubs, no Apple SDK),
# (zig 0.15.2's Mach-O linker crashed on these programs, 0.16.0's does not; cross-tools.sh pins it)
# for TARGET, and copies them into target/release as the other platforms' builds leave them.
# usage: cross-build.sh TARGET     (aarch64-apple-darwin or x86_64-apple-darwin)
# Needs the tools of cross-tools.sh on PATH and the Rust target installed.
set -eu
TARGET=${1:?usage: cross-build.sh TARGET}
HERE=$(cd "$(dirname "$0")" && pwd)
case "$TARGET" in aarch64-apple-darwin|x86_64-apple-darwin) ;; *) echo "cross-build: unknown target $TARGET" >&2; exit 1;; esac
t=$(echo "$TARGET" | tr - _)
T=$(echo "$t" | tr a-z A-Z)
# mimalloc's CommonCrypto header (see shim/CommonCrypto/CommonCryptoError.h).
eval "export CFLAGS_$t=\"-I$HERE/shim\""
# -headerpad: room in the Mach-O header for the code signature load command (rcodesign
# fails with "insufficient room" on x86_64 programs linked without it).
# Link stubs of the Security and CoreFoundation frameworks (see framework-stubs.sh).
STUBS=$(mktemp -d)
trap 'rm -rf "$STUBS"' EXIT
sh "$HERE/framework-stubs.sh" "$STUBS"
eval "export CARGO_TARGET_${T}_RUSTFLAGS=\"-C link-arg=-F$STUBS -C link-arg=-L$STUBS -C link-arg=-Wl,-headerpad,0x1000 -C link-arg=-Wl,-dead_strip\""
cargo zigbuild --release --locked --target "$TARGET" -p oliviadb-ops -p oliviadb-server -p oliviadb-sql -p oliviadb-lsp -p oliviadb-mcp -p oliviadb-dli-lib -p oliviadb-dli-jni -p oliviadb-embedded-ffi -p oliviadb-embedded-jni -p oliviadb-embedded-node
OUT=${CARGO_TARGET_DIR:-target}
mkdir -p target/release
for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-lsp oliviadb-mcp liboliviadb_dli.dylib liboliviadb_dli_jni.dylib \
         liboliviadb_embedded_ffi.dylib liboliviadb_embedded_jni.dylib liboliviadb_embedded_node.dylib; do
  cp "$OUT/$TARGET/release/$f" target/release/
done
# Strip debug info after the link (OliviaDB/oliviadb#274): zig's Mach-O linker does not apply
# cargo's `strip = "debuginfo"`, so the DWARF of the standard library and dependencies stays in
# the output and made the macOS JNI libraries about 3x the size of the Linux ones. Global
# symbol names stay (panic backtraces); signing happens later, on the stripped files.
# The build fails if a file still has a __debug_* section. llvm comes from the workflow's
# `apt-get install llvm` (llvm-strip, llvm-objdump; versioned names are tried too).
tool() { for n in "$1" "$1"-20 "$1"-19 "$1"-18 "$1"-17 "$1"-16 "$1"-15 "$1"-14; do if command -v "$n" >/dev/null 2>&1; then echo "$n"; return; fi; done; echo "cross-build: $1 not found" >&2; exit 1; }
STRIP=$(tool llvm-strip)
OBJDUMP=$(tool llvm-objdump)
for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-lsp oliviadb-mcp liboliviadb_dli.dylib liboliviadb_dli_jni.dylib \
         liboliviadb_embedded_ffi.dylib liboliviadb_embedded_jni.dylib liboliviadb_embedded_node.dylib; do
  "$STRIP" --strip-debug "target/release/$f"
  if "$OBJDUMP" --section-headers "target/release/$f" | grep -q '__debug_'; then echo "cross-build: $f still has debug sections" >&2; exit 1; fi
done
if [ -f "$OUT/$TARGET/release/liboliviadb_dli.a" ]; then cp "$OUT/$TARGET/release/liboliviadb_dli.a" target/release/; fi
