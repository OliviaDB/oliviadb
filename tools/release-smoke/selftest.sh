#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Self-check of the release smoke's scripts, with no network, Docker or build: they parse, the
# registry mode and `--local` resolve the same steps in the same order (native-protocol clients
# first, then DL/I, then SQL and HTTP, then the rest), every step is a function, and README.md
# names every step. Run by check.sh.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
bad=0
fail() { echo "FAIL selftest: $*"; bad=1; }
for f in smoke.sh getstarted.sh local-stage.sh selftest.sh jdk.sh; do bash -n "$HERE/$f" || fail "$f does not parse"; done
for f in site.py packages.py programs/aggregates/main.py; do python3 -I -c "import ast,sys; ast.parse(open(sys.argv[1]).read())" "$HERE/$f" || fail "$f does not parse"; done
reg=$("$HERE/smoke.sh" --list-steps)
loc=$("$HERE/smoke.sh" --local /nonexistent --list-steps)
[ "$reg" = "$loc" ] || fail "registry and --local resolve different steps: [$(echo $reg)] vs [$(echo $loc)]"
want="release packages image clients dli dlirun features sql adapters getstarted spring layouts bulk codefirst codegen aggregates migrate springdata upgrade notarize skills site notes"
[ "$(echo $reg)" = "$want" ] || fail "default steps are [$(echo $reg)], expected [$want]"
# Named steps resolve the same way in both modes, aliases included.
a=$("$HERE/smoke.sh" --list-steps call-layouts dli)
b=$("$HERE/smoke.sh" --local /nonexistent --list-steps call-layouts dli)
[ "$a" = "$b" ] && [ "$(echo $a)" = "layouts dli" ] || fail "named steps: [$(echo $a)] vs [$(echo $b)]"
for s in $reg; do
  grep -q "^step_$s()" "$HERE/smoke.sh" || fail "no function step_$s in smoke.sh"
  grep -q "^| \`$s\` |" "$HERE/README.md" || fail "README.md has no row for step $s"
done
# jdk_home picks a JDK by its feature version, not the first java: the Spring page needs a 21 and
# a shell whose first java is a 17 ran its application on the wrong one (UnsupportedClassVersionError).
. "$HERE/jdk.sh"
t=$(mktemp -d)
for v in 17 21; do
  mkdir -p "$t/jdk$v/bin"
  printf '#!/bin/sh\necho "    java.specification.version = %s" >&2\n' "$v" > "$t/jdk$v/bin/java"
  chmod +x "$t/jdk$v/bin/java"
done
got=$(JAVA_HOME="$t/jdk17" PATH="$t/jdk17/bin:/usr/bin:/bin" jdk_home 17); [ "$got" = "$t/jdk17" ] || fail "jdk_home 17 with JAVA_HOME a 17: [$got]"
got=$(JAVA_HOME="$t/jdk17" PATH="$t/jdk21/bin:/usr/bin:/bin" jdk_home 21); [ "$got" = "$(cd "$t/jdk21" && pwd -P)" ] || fail "jdk_home 21 with a 21 first on PATH after a 17 JAVA_HOME: [$got]"
JAVA_HOME="$t/jdk17" PATH="$t/jdk17/bin:/usr/bin:/bin" jdk_home 99 >/dev/null && fail "jdk_home 99 found a JDK"
rm -rf "$t"
[ $bad = 0 ] && echo "ok   release-smoke selftest"
exit $bad
