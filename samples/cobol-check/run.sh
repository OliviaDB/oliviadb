#!/bin/sh
# SPDX-License-Identifier: MIT
# Runs the COBOL Check test suite of STOCKSVC against a real DL/I database.
#   COBOL_CHECK_JAR  cobol-check-0.2.19.jar (COBOL Check 0.2.19, unchanged)
#   OLIVIADB_HOME    the directory with liboliviadb_dli
#   COBC, JAVA       the GnuCOBOL compiler command (default cobc), java (default java)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
jar=${COBOL_CHECK_JAR:?set COBOL_CHECK_JAR to cobol-check-0.2.19.jar}
export OLIVIADB_HOME=${OLIVIADB_HOME:?set OLIVIADB_HOME to the directory that holds liboliviadb_dli}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$here/src" "$here/scripts" "$here/config.properties" "$work/"
mkdir "$work/lib"
cp "$here"/../gnucobol-dli/dbd/*.dbd "$here"/../gnucobol-dli/psb/*.psb "$work/lib/"
cd "$work"
status=0
"${JAVA:-java}" -jar "$jar" -p STOCKSVC > run.log 2>&1 || status=$?
cat run.log
[ "$status" -eq 0 ] || { echo "cobol-check: exit status $status" >&2; exit 1; }
# All five expectations must have passed: a CALL that did not run, or a reset that did not undo
# the insert of an earlier test case, fails one of them.
grep -q "^ *5 PASSED" run.log && grep -q "^ *0 FAILED" run.log || { echo "cobol-check: unexpected result" >&2; exit 1; }
echo "cobol-check: ok"
