#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Checks, on any host (no macOS tool), what the Linux cross build of the macOS archive made
# (OliviaDB/oliviadb#372): every Mach-O file of DIR is of the architecture TARGET names, the
# dylibs have @rpath install names, the executables link no library but the system's
# (libSystem, libc++/libiconv and Apple frameworks), and with SIGNED=1 every Mach-O carries a
# code signature that rcodesign verifies, with the hardened runtime flag.
# usage: check-macho.sh TARGET DIR     (TARGET aarch64-apple-darwin or x86_64-apple-darwin)
set -eu
TARGET=${1:?usage: check-macho.sh TARGET DIR}
DIR=${2:?usage: check-macho.sh TARGET DIR}
case "$TARGET" in
  aarch64-apple-darwin) want=arm64 ;;
  x86_64-apple-darwin) want=x86_64 ;;
  *) echo "check-macho: unknown target $TARGET" >&2; exit 1 ;;
esac
OTOOL=$(command -v llvm-otool || command -v llvm-otool-18 || command -v llvm-otool-19 || command -v llvm-otool-20 || true)
[ -n "$OTOOL" ] || { echo "check-macho: llvm-otool not found (apt install llvm)" >&2; exit 1; }
n=0
for f in "$DIR"/*; do
  [ -f "$f" ] || continue
  d=$(file -b "$f")
  case "$d" in *Mach-O*) ;; *) continue;; esac
  n=$((n + 1))
  case "$d" in *"$want"*) ;; *) echo "check-macho: $f is not $want: $d" >&2; exit 1;; esac
  case "$f" in
    *.dylib)
      case "$d" in *dynamically*linked*shared*library*) ;; *) echo "check-macho: $f is not a dylib: $d" >&2; exit 1;; esac
      id=$("$OTOOL" -D "$f" | tail -1)
      [ "$id" = "@rpath/$(basename "$f")" ] || { echo "check-macho: $f has install name $id" >&2; exit 1; };;
  esac
  # A dylib exports its C interface, not the Rust symbols of its dependencies, and is no bigger than
  # the Linux library (5-6 MB; the Zig-linked build without an export list was 17 MB, #274).
  case "$f" in
    *.dylib)
      NM=$(command -v llvm-nm || command -v llvm-nm-18 || command -v llvm-nm-19 || command -v llvm-nm-20 || true)
      [ -n "$NM" ] || { echo "check-macho: llvm-nm not found (apt install llvm)" >&2; exit 1; }
      extra=$("$NM" -gU "$f" | awk '{print $3}' | grep -v '^_oliviadb_\|^_\(AIBTDLI\|ASMTDLI\|CBLTDLI\|CEETDLI\|PLITDLI\|aibtdli\|asmtdli\|cbltdli\|ceetdli\|plitdli\)$\|^_Java_\|^_JNI_On\|^_napi_register_module_v1$\|^_node_api_module_get_api_version_v1$\|^__mh_dylib_header$\|^___dso_handle$\|^___is\(OS\|Platform\)VersionAtLeast$\|^_rust_eh_personality$' || true)
      [ -z "$extra" ] || { echo "check-macho: $f exports symbols that are not its C interface (no export list in effect?):" >&2; printf '%s\n' "$extra" | sed -n '1,5p' >&2; exit 1; }
      # The limit catches accidents (a build without its export list or not stripped), not growth.
      # The embedded libraries carry the whole server. Since every route is in them: ffi 20.7, jni
      # 20.9 and node 17.0 MB for x86_64 (arm64 18.0, 18.2 and 15.1), so theirs is the x86_64
      # size plus about 15 per cent.
      case "${f##*/}" in
        liboliviadb_embedded_ffi.dylib|liboliviadb_embedded_jni.dylib) max=24100000 ;;
        liboliviadb_embedded_node.dylib) max=19600000 ;;
        *) max=12582912 ;;
      esac
      size=$(wc -c < "$f")
      [ "$size" -le "$max" ] || { echo "check-macho: $f is $((size)) bytes, over its limit of $max" >&2; exit 1; };;
  esac
  # Dependencies: only the system's.
  bad=$("$OTOOL" -L "$f" | tail -n +2 | awk '{print $1}' | grep -v '^/usr/lib/\|^/System/Library/\|^@rpath/' || true)
  [ -z "$bad" ] || { echo "check-macho: $f links $bad" >&2; exit 1; }
  if [ "${SIGNED:-}" = "1" ]; then
    rcodesign verify "$f" >/dev/null 2>&1 || { echo "check-macho: $f has no valid code signature" >&2; rcodesign verify "$f" >&2 || true; exit 1; }
    rcodesign print-signature-info "$f" | grep -qi 'runtime' || { echo "check-macho: $f is not signed with the hardened runtime" >&2; exit 1; }
  fi
  echo "check-macho: ok $(basename "$f") ($want${SIGNED:+, signed})"
done
[ "$n" -gt 0 ] || { echo "check-macho: no Mach-O file in $DIR" >&2; exit 1; }
if [ "${SIGNED:-}" = "1" ]; then sh "$(dirname "$0")/check-entitlements.sh" "$DIR"; fi
