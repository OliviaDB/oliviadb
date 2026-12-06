# SPDX-License-Identifier: Apache-2.0
# Sourced by smoke.sh and selftest.sh: finding a JDK of a given feature version.
# jdk_home N prints the home of a JDK N: JAVA_HOME when it is one, else a `java` on PATH that
# is one, else on macOS /usr/libexec/java_home -v N and Homebrew's openjdk@N, else on Linux
# /usr/lib/jvm/*-N-*; exit status 1 and no output when there is none.
jdk_spec() { # JAVA_HOME: its java.specification.version
  "$1/bin/java" -XshowSettings:properties -version 2>&1 | sed -n 's/^ *java\.specification\.version = //p'
}
jdk_home() {
  local n=$1 h c
  if [ -n "${JAVA_HOME:-}" ] && [ -x "$JAVA_HOME/bin/java" ] && [ "$(jdk_spec "$JAVA_HOME")" = "$n" ]; then echo "$JAVA_HOME"; return 0; fi
  if command -v java >/dev/null 2>&1; then
    c=$(command -v java)
    h=$(cd "$(dirname "$c")/.." 2>/dev/null && pwd -P)
    [ -x "$h/bin/java" ] && [ "$(jdk_spec "$h")" = "$n" ] && { echo "$h"; return 0; }
  fi
  for h in "$(/usr/libexec/java_home -v "$n" 2>/dev/null)" \
           "$(brew --prefix "openjdk@$n" 2>/dev/null)/libexec/openjdk.jdk/Contents/Home" \
           /usr/lib/jvm/*-"$n"-* /usr/lib/jvm/*"$n"*; do
    [ -n "$h" ] && [ -x "$h/bin/java" ] && [ "$(jdk_spec "$h")" = "$n" ] && { echo "$h"; return 0; }
  done
  return 1
}
