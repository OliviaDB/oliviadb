#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Fails when a program of a release directory has no symbol table: backtraces and profiles of it
# would show no function names (OliviaDB/oliviadb#1066). Libraries are not looked at: their exports
# are what counts. NM names the tool for Mach-O files (llvm-nm on Linux).
# usage: check-symbols.sh DIR
set -eu
DIR=${1:?usage: check-symbols.sh DIR}
NM=${NM:-nm}
seen=0
bad=0
for f in "$DIR"/*; do
  [ -f "$f" ] || continue
  case "$f" in *.so|*.dylib|*.a) continue ;; esac
  kind=$(file -b "$f")
  case "$kind" in
    ELF*) case "$kind" in *"not stripped"*) ;; *) echo "::error::$f has no symbol table (.symtab)"; bad=1 ;; esac ;;
    Mach-O*executable*) "$NM" --defined-only "$f" | grep -q ' t ' || { echo "::error::$f has no local symbols"; bad=1; } ;;
    *) continue ;;
  esac
  seen=$((seen + 1))
done
[ "$seen" -gt 0 ] || { echo "::error::no program found in $DIR"; exit 1; }
[ "$bad" = 0 ] && echo "symbol tables present: $seen programs"
exit "$bad"
