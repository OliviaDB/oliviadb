#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The Get started path of the published docs, copied and run as a reader runs it: every
# command block of run (release binaries), connect, databases and schemas in one shell, then
# step 5's program in each language on the clients from the registries.
#
# usage: getstarted.sh VERSION WORKDIR [DOCS_URL]
#   DOCS_URL: default https://docs.olivia-db.com/latest
# OLIVIADB_SMOKE_LOCAL=STAGE (smoke.sh --local): the artifacts come from that directory, as
# local-stage.sh stages them, instead of the registries: the release archive by a file:// URL in
# the page's curl line, the Rust crate by `cargo add --path`, the npm package by its tarball,
# Maven from a copy of the staged repository; PyPI's wheel is found through PIP_FIND_LINKS.
# Needs ports 8443 and 7655 free (the pages' configuration). The only change made to a block
# is the release archive's target triple, for this host (the page shows Linux x86_64).
set -euo pipefail
VERSION=$1
WORK=$2
DOCS=${3:-https://docs.olivia-db.com/latest}
HERE=$(cd "$(dirname "$0")" && pwd)
B() { python3 -I "$HERE/blocks.py" "$DOCS/$1/" --has "$2" "${3:-0}"; }
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) TARGET=aarch64-apple-darwin ;;
  Darwin-x86_64) TARGET=x86_64-apple-darwin ;;
  Linux-x86_64) TARGET=x86_64-unknown-linux-gnu ;;
  Linux-aarch64) TARGET=aarch64-unknown-linux-gnu ;;
  *) echo "unknown host" >&2; exit 2 ;;
esac
for p in 8443 7655; do
  if (exec 3<>/dev/tcp/127.0.0.1/$p) 2>/dev/null; then echo "port $p is in use: the pages' server needs it" >&2; exit 2; fi
done
rm -rf "$WORK" && mkdir -p "$WORK" && cd "$WORK"

# Steps 1 to 4, as scripts in the order of the pages.
B run "releases/download" | sed "s/x86_64-unknown-linux-gnu/$TARGET/g" > 01-install.sh
LOCAL=${OLIVIADB_SMOKE_LOCAL:-}
if [ -n "$LOCAL" ]; then
  sed -i.bak "s|https://github.com/OliviaDB/oliviadb/releases/download/v$VERSION|file://$LOCAL/release|g" 01-install.sh && rm 01-install.sh.bak
  grep -q "file://$LOCAL/release" 01-install.sh || { echo "FAIL docs: the run page's download line is not the release URL of v$VERSION"; exit 1; }
  [ -d "$LOCAL/m2" ] && cp -R "$LOCAL/m2" "$WORK/m2"
else
  grep -q "v$VERSION" 01-install.sh || { echo "FAIL docs: the run page does not install v$VERSION"; exit 1; }
fi
B run "openssl req -x509" > 02-start.sh
B connect "cat > oliviadb.env" > 03-env.sh
B connect "/healthz" > 04-connect.sh
B databases "api-key-globex" > 05-tenant.sh
B schemas "schema bank version 1" > bank.olv
B schemas "oliviadb schema check" > 06-deploy.sh
B schemas "Customer/C1?tree=true" > 07-data.sh
B schemas "schema bank version 2" > bank-v2.olv
B schemas "oliviadb schema plan" > 08-evolve.sh
stop() { if [ -f "$WORK/oliviadb.pid" ]; then kill "$(cat "$WORK/oliviadb.pid")" 2>/dev/null || true; fi; }
trap stop EXIT
# One shell, as a reader's terminal: PATH and variables carry from block to block.
if bash -euo pipefail -c 'for f in 0*.sh; do echo "== $f"; . "./$f"; done' > steps.log 2>&1; then
  echo "ok   docs: steps 1-4 (run, connect, databases, schemas) as printed"
else
  tail -20 steps.log; echo "FAIL docs: Get started steps 1-4 ($WORK/steps.log)"; exit 1
fi
export PATH="$WORK/oliviadb-v$VERSION-$TARGET:$PATH"

# Step 5, and the typed clients page: each client installed as step 5 says, the code
# generated as the page prints it, the program as printed, run with the settings of step 2
# (. ./oliviadb.env) against the server steps 1-4 left running (schema version 2).
fail=0
B applications "cargo add oliviadb" > rust-install.sh
B applications "<artifactId>oliviadb-client</artifactId>" > java-dep.xml
B applications "npm install @olivia-db/client" > js-install.sh
B applications "pip install oliviadb" > py-install.sh
if [ -n "$LOCAL" ]; then
  # The page's commands name the package; the version is on no registry before the release.
  grep -q "^cargo add oliviadb\$" rust-install.sh || { echo "FAIL docs: the Rust install line is not 'cargo add oliviadb'"; exit 1; }
  sed -i.bak "s|^cargo add oliviadb\$|cargo add oliviadb --path $LOCAL/crates/oliviadb-$VERSION|" rust-install.sh
  grep -q "^npm install @olivia-db/client\$" js-install.sh || { echo "FAIL docs: the npm install line is not 'npm install @olivia-db/client'"; exit 1; }
  sed -i.bak "s|^npm install @olivia-db/client\$|npm install $LOCAL/npm/olivia-db-client-$VERSION.tgz|" js-install.sh
  rm -f ./*.bak
fi
try() { # label, dir, script run in dir
  if (cd "$2" && . "$WORK/oliviadb.env" && eval "$3") > "$2.log" 2>&1; then echo "ok   docs: $1"
  else tail -15 "$2.log"; echo "FAIL docs: $1 ($2.log)"; fail=1; fi
}
page() { # page; runs its programs in $WORK/<page>/<lang>
  local pg=$1 d=$WORK/$1 typed=0
  mkdir -p "$d" && cp bank.olv bank.lock "$d/"
  if ! B "$pg" "fn main" > "$d/main.rs" 2>/dev/null; then
    if [ "$pg" = applications ]; then echo "FAIL docs: $pg has no Rust program"; fail=1; else echo "--   docs: $pg has no programs"; fi
    return
  fi
  grep -q "bank_app" "$d/main.rs" && typed=1
  B "$pg" "public class Main" > "$d/Main.java"
  # Java's HTTP client trusts the server through a trust store: the page's run block when it
  # has one (keytool and the java line), else java alone.
  B "$pg" "javax.net.ssl.trustStore=" 2>/dev/null | grep -E "^(keytool|java) " > "$d/java-run.sh" || true
  if [ $typed = 1 ]; then
    B "$pg" 'from "./bank_app.ts"' > "$d/main.ts"
    B "$pg" "from bank_app import" > "$d/main.py"
    # The page's generate commands, in the page's directory.
    for l in rust java ts python; do B "$pg" "--lang $l" 2>/dev/null | grep -- "--lang $l" ; done | sort -u > "$d/gen.sh"
    try "$pg: code generated as printed" "$d" 'sh -e gen.sh'
  else
    B "$pg" "OLIVIADB_NATIVE_HOST" 2 > "$d/main.ts"
    B "$pg" "OLIVIADB_NATIVE_HOST" 3 > "$d/main.py"
  fi
  local gen=""
  [ $typed = 1 ] && gen=1
  mkdir -p "$d/rust" "$d/java" "$d/js" "$d/python"
  try "$pg: rust" "$d/rust" "cargo init -q --name app && sh -e '$WORK/rust-install.sh' && ${gen:+cargo add -q --path ../bank-app &&} cp ../main.rs src/main.rs && cargo run -q"
  try "$pg: java" "$d/java" 'printf "%s\n" "<project xmlns=\"http://maven.apache.org/POM/4.0.0\"><modelVersion>4.0.0</modelVersion>" \
    "<groupId>app</groupId><artifactId>app</artifactId><version>1</version><dependencies>" > pom.xml &&
    cat "$WORK/java-dep.xml" >> pom.xml && echo "</dependencies></project>" >> pom.xml &&
    mvn -q -Dmaven.repo.local="$WORK/m2" dependency:build-classpath -Dmdep.outputFile=cp.txt &&
    mkdir -p out && javac -d out -cp "$(cat cp.txt)" ../Main.java $(find ../src -name "*.java" 2>/dev/null) &&
    if [ -s ../java-run.sh ]; then cp "$OLIVIADB_CA_FILE" server.pem && sed "s/classes:/out:/" ../java-run.sh > run.sh &&
      CLASSPATH="$(cat cp.txt)" sh -eu run.sh; else java -cp "out:$(cat cp.txt)" Main; fi'
  # TypeScript: run by Node (type stripping) and checked by tsc --strict, as the pages say.
  try "$pg: typescript" "$d/js" "npm init -y >/dev/null && npm pkg set type=module && sh -e '$WORK/js-install.sh' &&
    npm install --silent --ignore-scripts --save-exact typescript@5.9.3 @types/node@26.6.11 && cp ../main.ts . ${gen:+&& cp ../bank_app.ts .} &&
    npx tsc --strict --noEmit --allowImportingTsExtensions --target es2022 --module nodenext --moduleResolution nodenext --types node main.ts &&
    node main.ts"
  try "$pg: python" "$d/python" "python3 -m venv venv && . venv/bin/activate && sh -e '$WORK/py-install.sh' && cp ../main.py . &&
    ${gen:+cp -r ../bank_app . && pip -q install --require-hashes -r '$HERE/toolchain/requirements.txt' && mypy --strict main.py &&} python3 main.py"
}
page applications
if curl -fsS -o /dev/null "$DOCS/typed-clients/"; then page typed-clients; fi
exit $fail
