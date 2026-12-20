#!/bin/sh
# SPDX-License-Identifier: MIT
# Builds STOCKDEM three ways and runs each on a new store; each run must print expected/out.txt.
#   OLIVIADB_HOME  directory with liboliviadb_dli (.so or .dylib); the default is the directory
#                  of the library in a release archive
#   COBC           the GnuCOBOL compiler command (default cobc)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
home=${OLIVIADB_HOME:?set OLIVIADB_HOME to the directory that holds liboliviadb_dli}
cobc=${COBC:-cobc}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/lib"
cp "$here"/dbd/*.dbd "$here"/psb/*.psb "$work/lib/"
cd "$work"

check() { # name
    sed 's/ *$//' run.out > run.trim
    if cmp -s run.trim "$here/expected/out.txt"; then
        echo "$1: ok"
    else
        echo "$1: output differs from expected/out.txt" >&2
        diff "$here/expected/out.txt" run.trim >&2 || true
        exit 1
    fi
}

# 1. Dynamic CALLs, the library preloaded by the run time configuration.
"$cobc" -x -o stockdem_pre "$here/cbl/STOCKDEM.cbl"
rm -rf store
COB_RUNTIME_CONFIG="$here/runtime.cfg" COB_LIBRARY_PATH="$home" ./stockdem_pre > run.out
check "pre_load (runtime.cfg)"

# 2. The same with the environment variable instead of the file.
rm -rf store
COB_PRE_LOAD=liboliviadb_dli COB_LIBRARY_PATH="$home" ./stockdem_pre > run.out
check "COB_PRE_LOAD"

# 3. Static CALLs: -K makes the compiler call the entry points directly, -l links the library.
"$cobc" -x -o stockdem_static "$here/cbl/STOCKDEM.cbl" \
    -K CBLTDLI -K oliviadb_open -K oliviadb_load_library -K oliviadb_schedule \
    -K oliviadb_set_current -K oliviadb_pcb_address -K oliviadb_terminate -K oliviadb_close \
    -L "$home" -loliviadb_dli -Q "-Wl,-rpath,$home"
rm -rf store
./stockdem_static > run.out
check "static CALL (-K, -l)"
