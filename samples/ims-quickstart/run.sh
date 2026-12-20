#!/bin/sh
# SPDX-License-Identifier: MIT
# Loads the ORDERS database from data/orders.dat with ORDLOAD, prints the report with ORDRPT and
# compares both outputs with expected/. Needs GnuCOBOL (cobc) and a release archive's directory:
#   OLIVIADB_HOME  the directory with oliviadb-dlirun and liboliviadb_dli
#   COBC           the compiler command (default cobc)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
home=${OLIVIADB_HOME:?set OLIVIADB_HOME to the directory that holds oliviadb-dlirun}
cobc=${COBC:-cobc}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/lib" "$work/mod"
cp "$here"/dbd/*.dbd "$here"/psb/*.psb "$work/lib/"
cd "$work"
ext=$("$cobc" --info | sed -n 's/^COB_MODULE_EXT *: *//p')
for p in ORDLOAD ORDRPT; do "$cobc" -m -o "mod/$p.$ext" "$here/cbl/$p.cbl"; done
run() { OLIVIADB_HOME="$home" \
        DD_INFILE="$here/data/orders.dat" \
        "$home/oliviadb-dlirun" --store store --lib lib --module mod "DLI,$1,ORDERPSB"; }
run ORDLOAD | sed 's/ *$//' > load.out
run ORDRPT | sed 's/ *$//' > report.out
cmp load.out "$here/expected/load.txt" || { diff "$here/expected/load.txt" load.out >&2; exit 1; }
cmp report.out "$here/expected/report.txt" || { diff "$here/expected/report.txt" report.out >&2; exit 1; }
echo "ims-quickstart: ok"
