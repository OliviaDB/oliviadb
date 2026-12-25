#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Builds the macOS binaries and libraries of a release on a Linux host (OliviaDB/oliviadb#372):
# cargo-zigbuild with zig as the C compiler and linker (zig's own libSystem stubs, no Apple SDK),
# (zig 0.15.2's Mach-O linker crashed on these programs, 0.16.0's does not; cross-tools.sh pins it)
# for TARGET, and copies them into target/release as the other platforms' builds leave them.
# usage: cross-build.sh TARGET     (aarch64-apple-darwin or x86_64-apple-darwin)
# Needs the tools of cross-tools.sh on PATH, the Rust target installed and python3.
set -eu
TARGET=${1:?usage: cross-build.sh TARGET}
HERE=$(cd "$(dirname "$0")" && pwd)
case "$TARGET" in aarch64-apple-darwin|x86_64-apple-darwin) ;; *) echo "cross-build: unknown target $TARGET" >&2; exit 1;; esac
t=$(echo "$TARGET" | tr - _)
T=$(echo "$t" | tr a-z A-Z)
# mimalloc's CommonCrypto header (see shim/CommonCrypto/CommonCryptoError.h).
# -fvisibility=hidden: the C code linked in (aws-lc, mimalloc) exports nothing of its own. Zig's linker
# ignores `-exported_symbols_list`, so every global symbol is an export and a root for -dead_strip: with
# default visibility the three libraries that carry aws-lc exported 12,000 symbols and were 18-30 MB.
eval "export CFLAGS_$t=\"-I$HERE/shim -fvisibility=hidden\""
# -headerpad: room in the Mach-O header for the code signature load command (rcodesign
# fails with "insufficient room" on x86_64 programs linked without it).
# Link stubs of the Security and CoreFoundation frameworks (see framework-stubs.sh).
STUBS=$(mktemp -d)
trap 'rm -rf "$STUBS"' EXIT
sh "$HERE/framework-stubs.sh" "$STUBS"
# -Zdefault-visibility=hidden (RUSTC_BOOTSTRAP: the toolchain is pinned, rust-toolchain.toml): the Rust
# symbols are not external either, so -dead_strip drops what the libraries do not reach, as it does
# with Apple's linker and the export list (dli_jni 7.5 MB and embedded 8.6 MB, not 18 and 30 MB).
# The `#[no_mangle]` interface stays exported.
export RUSTC_BOOTSTRAP=1
eval "export CARGO_TARGET_${T}_RUSTFLAGS=\"-C link-arg=-F$STUBS -C link-arg=-L$STUBS -C link-arg=-Wl,-headerpad,0x1000 -C link-arg=-Wl,-dead_strip -Zdefault-visibility=hidden\""
cargo zigbuild --release --locked --target "$TARGET" -p oliviadb-ops -p oliviadb-server -p oliviadb-sql -p oliviadb-lsp -p oliviadb-mcp -p oliviadb-dlipp -p oliviadb-dlirun -p oliviadb-dli-lib -p oliviadb-dli-region -p oliviadb-dli-jni -p oliviadb-embedded-ffi -p oliviadb-embedded-jni -p oliviadb-embedded-node -p oliviadb-dli-node
OUT=${CARGO_TARGET_DIR:-target}
mkdir -p target/release
for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-lsp oliviadb-mcp oliviadb-dlipp oliviadb-cobc oliviadb-dlirun liboliviadb_dli.dylib liboliviadb_dli_region.a liboliviadb_dli_jni.dylib \
         liboliviadb_embedded_ffi.dylib liboliviadb_embedded_jni.dylib liboliviadb_embedded_node.dylib liboliviadb_dli_node.dylib; do
  cp "$OUT/$TARGET/release/$f" target/release/
done
tool() { for n in "$1" "$1"-20 "$1"-19 "$1"-18 "$1"-17 "$1"-16 "$1"-15 "$1"-14; do if command -v "$n" >/dev/null 2>&1; then echo "$n"; return; fi; done; echo "cross-build: $1 not found" >&2; exit 1; }
# Export only the C interface (OliviaDB/oliviadb#274). Zig 0.16 accepts `-Wl,-exported_symbols_list`
# (each library's build.rs passes one, which Apple's linker honours) and ignores it, so the Rust symbols
# that survive -dead_strip (generic instantiations of core, alloc, hashbrown, rustls, tokio) would stay
# exported. hide-exports.py applies the same list to the finished file: it rewrites the export trie
# and makes the other external symbols local. The list is the one the library's build.rs wrote.
hide() { # LIBRARY CRATE
  if [ -f "$2" ]; then list=$2; else list=$(ls -t "$OUT/$TARGET/release/build/$2"/*/out/exported_symbols.txt "$OUT/$TARGET/release/build/$2"-*/out/exported_symbols.txt 2>/dev/null | head -1); fi
  [ -n "$list" ] || { echo "cross-build: no export list of $2 under $OUT/$TARGET/release/build" >&2; exit 1; }
  python3 -I "$HERE/hide-exports.py" "$list" "target/release/$1"
}
hide liboliviadb_dli.dylib oliviadb-dli-lib
hide liboliviadb_dli_jni.dylib oliviadb-dli-jni
# oliviadb-embedded-ffi has no build.rs: cargo passes a build script's cdylib link arguments on to the
# cdylibs that depend on the crate (the JNI library got the ffi library's install name).
printf '_oliviadb_embedded_*\n' > "$STUBS/embedded-ffi.exports"
hide liboliviadb_embedded_ffi.dylib "$STUBS/embedded-ffi.exports"
hide liboliviadb_embedded_jni.dylib oliviadb-embedded-jni
hide liboliviadb_embedded_node.dylib oliviadb-embedded-node
hide liboliviadb_dli_node.dylib oliviadb-dli-node
"$(tool llvm-install-name-tool)" -id @rpath/liboliviadb_embedded_ffi.dylib target/release/liboliviadb_embedded_ffi.dylib
# Strip debug info after the link (OliviaDB/oliviadb#274): zig's Mach-O linker does not apply
# cargo's `strip = "debuginfo"`, so the DWARF of the standard library and dependencies stays in
# the output and made the macOS JNI libraries about 3x the size of the Linux ones. Global
# symbol names stay (panic backtraces); signing happens later, on the stripped files.
# The build fails if a file still has a __debug_* section. llvm comes from the workflow's
# `apt-get install llvm` (llvm-strip, llvm-objdump; versioned names are tried too).
STRIP=$(tool llvm-strip)
OBJDUMP=$(tool llvm-objdump)
for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-lsp oliviadb-mcp oliviadb-dlipp oliviadb-cobc oliviadb-dlirun liboliviadb_dli.dylib liboliviadb_dli_region.a liboliviadb_dli_jni.dylib \
         liboliviadb_embedded_ffi.dylib liboliviadb_embedded_jni.dylib liboliviadb_embedded_node.dylib liboliviadb_dli_node.dylib; do
  "$STRIP" --strip-debug "target/release/$f"
  if "$OBJDUMP" --section-headers "target/release/$f" | grep -q '__debug_'; then echo "cross-build: $f still has debug sections" >&2; exit 1; fi
done
if [ -f "$OUT/$TARGET/release/liboliviadb_dli.a" ]; then cp "$OUT/$TARGET/release/liboliviadb_dli.a" target/release/; fi
