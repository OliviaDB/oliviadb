#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Release smoke test: the published artifacts of release VERSION, installed only from the
# public registries and run as a user runs them. See README.md here.
#
# usage: smoke.sh VERSION WORKDIR [STEP...]
#   steps (default all, in this order): release dli image clients adapters sql getstarted spring skills site
# Prints "ok"/"FAIL" lines; exit status 1 when anything failed.
set -uo pipefail
VERSION=$1
WORK=$2
shift 2
STEPS=${*:-release dli image clients adapters sql getstarted spring skills site}
HERE=$(cd "$(dirname "$0")" && pwd)
P=$HERE/programs
DOCS=${OLIVIADB_DOCS:-https://docs.olivia-db.com/latest}
GH=https://github.com/OliviaDB/oliviadb/releases/download/v$VERSION
IMAGE_TAG=${VERSION}
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) TARGET=aarch64-apple-darwin ;;
  Darwin-x86_64) TARGET=x86_64-apple-darwin ;;
  Linux-x86_64) TARGET=x86_64-unknown-linux-gnu ;;
  Linux-aarch64) TARGET=aarch64-unknown-linux-gnu ;;
  *) echo "unknown host" >&2; exit 2 ;;
esac
mkdir -p "$WORK"
WORK=$(cd "$WORK" && pwd)
REL=$WORK/release/oliviadb-v$VERSION-$TARGET
rm -f "$WORK/.failed"
ok() { echo "ok   $*"; }
fail() { echo "FAIL $*"; touch "$WORK/.failed"; }
run() { # name, command...: ok/FAIL by exit status, output in $WORK/logs/<name>.log
  local n=$1 log
  shift
  mkdir -p "$WORK/logs"
  log=$WORK/logs/$(printf '%s' "$n" | tr -c 'A-Za-z0-9._-' '_').log
  if "$@" > "$log" 2>&1; then ok "$n"; else tail -12 "$log"; fail "$n ($log)"; fi
}
# The TypeScript toolchain comes from toolchain/package-lock.json (npm ci: every package
# pinned with its integrity hash, no install scripts). A package under test is fetched as the
# registry's tarball (npm pack checks it against the registry's integrity) and unpacked into
# node_modules: the release is what is being tested, so it cannot be in a lockfile beforehand.
js_toolchain() { # dir
  cp "$HERE/toolchain/package.json" "$HERE/toolchain/package-lock.json" "$1/" &&
    (cd "$1" && npm ci --ignore-scripts --silent)
}
js_unpack() { # dir, package (without version): $VERSION of it, from the registry
  local f
  f=$(cd "$1" && npm pack --silent "$2@$VERSION") &&
    mkdir -p "$1/node_modules/$2" && tar -xzf "$1/$f" --strip-components=1 -C "$1/node_modules/$2" && rm "$1/$f"
}
wait_healthy() { # container
  for _ in $(seq 120); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$1" 2>/dev/null)" = healthy ] && return 0
    [ "$(docker inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ] || return 1
    sleep 1
  done
  return 1
}

# --- release: the GitHub Release archive for this host, its checksums and signature ---------
step_release() {
  local d=$WORK/release
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  run release-download curl -fsSLO "$GH/oliviadb-v$VERSION-$TARGET.tar.gz" -O "$GH/SHA256SUMS" -O "$GH/SHA256SUMS.sigstore.json"
  if command -v sha256sum >/dev/null; then run release-sha256 sha256sum --ignore-missing -c SHA256SUMS
  else run release-sha256 shasum -a 256 --ignore-missing -c SHA256SUMS; fi
  # The signature: cosign as docs/run.md says (COSIGN=path, else cosign on PATH).
  if command -v "${COSIGN:-cosign}" >/dev/null; then
    run release-signature "${COSIGN:-cosign}" verify-blob --bundle SHA256SUMS.sigstore.json \
      --certificate-identity "https://github.com/OliviaDB/oliviadb/.github/workflows/release.yml@refs/tags/v$VERSION" \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS
  else fail "release-signature: no cosign (set COSIGN)"; fi
  if command -v gh >/dev/null; then run release-attestation gh attestation verify "oliviadb-v$VERSION-$TARGET.tar.gz" --repo OliviaDB/oliviadb; fi
  tar -xzf "oliviadb-v$VERSION-$TARGET.tar.gz" || { fail "release-extract"; return; }
  run release-lsp-version sh -c "'$REL/oliviadb-lsp' --version | grep -qx 'oliviadb-lsp $VERSION'"
  run release-hash-key "$REL/oliviadb-server" --hash-key smoke
  run release-scram sh -c "echo smoke | '$REL/oliviadb-sql-server' --scram | grep -q '^SCRAM-SHA-256'"
  run release-schema-check "$REL/oliviadb" schema check "$HERE/bank.olv"
  run release-lsp python3 -I "$P/lsp_check.py" "$REL/oliviadb-lsp" "$HERE/bank.olv" "$VERSION"
  if [ "$(uname -s)" = Darwin ]; then
    run release-dylib-relocatable sh -c "otool -D '$REL/liboliviadb_dli.dylib' | tail -1 | grep -qx '@rpath/liboliviadb_dli.dylib'"
  fi
}

# --- dli: C against liboliviadb_dli + oliviadb_dli.h, in process and through a server ------
step_dli() {
  local d=$WORK/dli
  rm -rf "$d" && mkdir -p "$d/lib" && cd "$d" || return
  local U=$DOCS/dli-quickstart/
  python3 -I "$HERE/blocks.py" "$U" --has "DBD   NAME=PARTDB" > lib/PARTDB.dbd
  python3 -I "$HERE/blocks.py" "$U" --has "PSBGEN LANG=COBOL,PSBNAME=PARTPSB" > lib/PARTPSB.psb
  run dli-c-build cc -Wall -o dli_smoke "$P/c/dli_smoke.c" -I "$REL" -L "$REL" -loliviadb_dli -Wl,-rpath,"$REL"
  run dli-c-local ./dli_smoke store lib LP
  # Through oliviadb-server (C ABI 14 client mode), on ports of its own.
  # The server's own certificate as docs/run.md makes it: an end-entity certificate (CA:FALSE).
  # openssl req -x509 alone makes a CA certificate, which TLS clients rightly refuse as a
  # server's certificate (rustls: CaUsedAsEndEntity; RFC 5280 4.2.1.9).
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
    -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
  (umask 077; openssl rand -hex 24 > api-key)
  cat > srv.json <<EOF
{"listen": "127.0.0.1:18443", "native_listen": "127.0.0.1:17655", "dir": "srv/data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$("$REL/oliviadb-server" --hash-key "$(cat api-key)")", "tenant": "acme", "principal": "batch", "profiles": ["read"]}],
 "dli": {"store": "srv/dli", "library": "lib", "runtime": "ascii-le", "programs": {"grants": {"batch": ["PARTPSB"]}}}}
EOF
  "$REL/oliviadb-server" --config srv.json > srv.log 2>&1 &
  local pid=$!
  for _ in $(seq 150); do curl -fsS --cacert server.pem https://localhost:18443/readyz >/dev/null 2>&1 && break; kill -0 $pid 2>/dev/null || break; sleep 0.2; done
  run dli-c-server env OLIVIADB_DLI_SERVER=localhost:17655 OLIVIADB_DLI_KEY_FILE="$d/api-key" OLIVIADB_DLI_CA_FILE="$d/server.pem" ./dli_smoke unused lib SV
  echo wrong > bad-key
  run dli-c-server-refuses-bad-key sh -c "! OLIVIADB_DLI_SERVER=localhost:17655 OLIVIADB_DLI_KEY_FILE='$d/bad-key' OLIVIADB_DLI_CA_FILE='$d/server.pem' ./dli_smoke unused lib XX"
  kill $pid; wait $pid 2>/dev/null
  # The bindings' examples of the DL/I quickstart, each on its registry package, against the
  # output the page prints for the C example.
  python3 -I "$HERE/blocks.py" "$U" --has "ISRT   " 1 | sed 's/ *$//' > expected.out
  python3 -I "$HERE/blocks.py" "$U" --has "from oliviadb_dli import" > main.py
  python3 -m venv venv && venv/bin/pip -q --no-cache-dir install "oliviadb-dli==$VERSION" >/dev/null 2>&1
  run dli-python sh -c "venv/bin/python -I main.py pydb lib | sed 's/ *\$//' | diff expected.out -"
  mkdir -p rs/src && python3 -I "$HERE/blocks.py" "$U" --has "use oliviadb_dli::" > rs/src/main.rs
  printf '[package]\nname = "dli"\nversion = "0.0.0"\nedition = "2021"\n[dependencies]\noliviadb-dli = "=%s"\n' "$VERSION" > rs/Cargo.toml
  run dli-rust sh -c "cd rs && cargo build -q && OLIVIADB_DLI_LIB='$REL/liboliviadb_dli.$([ "$(uname -s)" = Darwin ] && echo dylib || echo so)' ./target/debug/dli ../rsdb ../lib | sed 's/ *\$//' | diff ../expected.out -"
  python3 -I "$HERE/blocks.py" "$U" --has "import com.oliviadb.dli." > Main.java
  mkdir -p jv && sed "s/<smoke.version>.*<\/smoke.version>/<smoke.version>$VERSION<\/smoke.version>/" "$P/java/pom.xml" > jv/pom.xml
  run dli-java sh -c "cd jv && mvn -q -Dmaven.repo.local='$WORK/m2' dependency:build-classpath -Dmdep.outputFile=cp.txt && cd .. && java -cp \"\$(cat jv/cp.txt)\" Main.java jdb lib | sed 's/ *\$//' | diff expected.out -"
}

# --- image: both registries, both platforms, the README's quick start ----------------------
step_image() {
  for r in ghcr.io/oliviadb/oliviadb docker.io/oliviadb/oliviadb; do
    run "image-platforms-$r" sh -c "docker buildx imagetools inspect $r:$IMAGE_TAG | grep -q linux/amd64 && docker buildx imagetools inspect $r:$IMAGE_TAG | grep -q linux/arm64"
  done
  # The quick start uses the container name oliviadb and the volume oliviadb-data: never
  # touch a user's own.
  if docker inspect oliviadb >/dev/null 2>&1 || docker volume inspect oliviadb-data >/dev/null 2>&1; then
    fail "image: a container oliviadb or a volume oliviadb-data exists already; remove them or run elsewhere"; return
  fi
  local d=$WORK/image
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  for r in ghcr.io/oliviadb/oliviadb docker.io/oliviadb/oliviadb; do
    docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 -p 5432:5432 \
      -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
      -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$HERE/bank.olv:/etc/oliviadb/bank.olv:ro" \
      -v oliviadb-data:/data "$r:$IMAGE_TAG" >/dev/null
    if wait_healthy oliviadb; then ok "image-start $r"; else docker logs oliviadb | tail; fail "image-start $r"; fi
    docker exec oliviadb cat /data/api-key > api-key; docker cp oliviadb:/data/tls/server.pem server.pem
    run "image-tls-health $r" curl -fsS --cacert server.pem https://localhost:8443/healthz
    run "image-401 $r" sh -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' --cacert server.pem -H 'Authorization: Token wrong' https://localhost:8443/v1/aggregates/Customer)\" = 401"
    run "image-schema $r" sh -c "docker logs oliviadb 2>&1 | grep -q 'native aggregates: Customer'"
    [ "$r" = docker.io/oliviadb/oliviadb ] && break
    docker rm -f oliviadb >/dev/null
  done
  # Left running (docker.io's) for the client steps; cleaned up at the end.
  cat > "$WORK/server.env" <<EOF
export OLIVIADB_URL=https://localhost:8443
export OLIVIADB_KEY=$(cat api-key)
export OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT=7655
export OLIVIADB_CA_FILE=$d/server.pem
export SSL_CERT_FILE=$d/server.pem NODE_EXTRA_CA_CERTS=$d/server.pem
EOF
  touch "$WORK/.image"
}

with_server() { [ -f "$WORK/server.env" ] || { fail "$1: no server (run the image step)"; return 1; }; }

# --- clients: crates.io, PyPI, npm, Maven Central -----------------------------------------
step_clients() {
  with_server clients || return
  local id
  id=S$(date +%s)
  local d=$WORK/clients
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  # Installs first, without the server's CA in SSL_CERT_FILE (it would replace the system's).
  python3 -m venv py && py/bin/pip -q --no-cache-dir install "oliviadb==$VERSION" > py.log 2>&1
  mkdir js && (js_toolchain js && js_unpack js @olivia-db/client && cp "$P/js/aggregates.ts" "$P/js/tsconfig.json" js/) > js.log 2>&1
  mkdir -p rs/src && cp "$P/rust/src/main.rs" rs/src/ &&
    printf '[package]\nname = "smoke"\nversion = "0.0.0"\nedition = "2021"\n[dependencies]\noliviadb = "=%s"\nserde_json = "1"\n' "$VERSION" > rs/Cargo.toml
  mkdir jv && cp -r "$P/java/src" jv/ && sed "s/<smoke.version>.*<\/smoke.version>/<smoke.version>$VERSION<\/smoke.version>/" "$P/java/pom.xml" > jv/pom.xml
  (cd rs && cargo build -q) > rs.log 2>&1
  (cd jv && mvn -q -Dmaven.repo.local="$WORK/m2" compile dependency:build-classpath -Dmdep.outputFile=cp.txt) > jv.log 2>&1
  . "$WORK/server.env"
  keytool -importcert -noprompt -alias oliviadb -file "$OLIVIADB_CA_FILE" -keystore jv/oliviadb.jks -storepass changeit >/dev/null 2>&1
  run client-python env SMOKE_ID="$id" py/bin/python -I "$P/python/aggregates.py"
  run client-js-tsc-strict sh -c "cd js && npx tsc -p ."
  run client-js env SMOKE_ID="$id" node js/out/aggregates.js
  run client-rust env SMOKE_ID="$id" rs/target/debug/smoke
  run client-java sh -c "cd jv && SMOKE_ID=$id java -Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit -cp target/classes:\$(cat cp.txt) Smoke"
}

# --- adapters: the agent framework packages on PyPI and npm, without an LLM ----------------
step_adapters() {
  with_server adapters || return
  local d=$WORK/adapters
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  # The adapters depend on their frameworks (ai, @mastra/*) at the exact versions each release
  # names, which no lockfile here can know beforehand: npm resolves them as for a user, with
  # exact versions and without install scripts. The toolchain still comes from the lockfile.
  mkdir js && (js_toolchain js && cd js &&
    npm install --ignore-scripts --no-save --silent "@olivia-db/client@$VERSION" "@olivia-db/ai-sdk@$VERSION" "@olivia-db/mastra@$VERSION" &&
    cp "$P/js/adapters.ts" "$P/js/tsconfig.json" .) > js.log 2>&1
  # CrewAI supports Python 3.10 to 3.13: each adapter in its own 3.13 environment (uv).
  for a in langgraph llamaindex agent-framework crewai; do
    uv venv -q --python 3.13 "venv-$a" && uv pip install -q --no-cache --python "venv-$a/bin/python" "oliviadb-$a==$VERSION" > "$a.log" 2>&1
  done
  . "$WORK/server.env"
  run adapters-js-tsc-strict sh -c "cd js && npx tsc -p ."
  run adapters-js node js/out/adapters.js
  for a in langgraph llamaindex agent-framework crewai; do
    run "adapter-$a" "venv-$a/bin/python" -I "$P/python/adapter_${a//-/_}.py"
  done
}

# --- sql: the image's SQL projection with psql (the official postgres image's) -------------
step_sql() {
  with_server sql || return
  local pw
  pw=$(docker exec oliviadb cat /data/sql-password)
  run sql-psql-select sh -c "docker run --rm --network container:oliviadb -e PGPASSWORD='$pw' postgres:17-alpine \
    psql 'host=localhost user=oliviadb dbname=oliviadb sslmode=require' -Atc 'SELECT count(*) FROM bankdb.cust' | grep -qx 200"
  run sql-psql-read-only sh -c "docker run --rm --network container:oliviadb -e PGPASSWORD='$pw' postgres:17-alpine \
    psql 'host=localhost user=oliviadb dbname=oliviadb sslmode=require' -c 'DELETE FROM bankdb.cust' 2>&1 | grep -q 'read-only'"
  run sql-psql-bad-password sh -c "docker run --rm --network container:oliviadb -e PGPASSWORD=wrong postgres:17-alpine \
    psql 'host=127.0.0.1 user=oliviadb dbname=oliviadb sslmode=require' -c 'SELECT 1' 2>&1 | grep -q 'password authentication failed'"
}

cleanup_image() {
  if [ -f "$WORK/.image" ]; then
    docker rm -f oliviadb >/dev/null 2>&1; docker volume rm oliviadb-data >/dev/null 2>&1; rm -f "$WORK/server.env" "$WORK/.image"
  fi
}

# --- getstarted: the docs' Get started path, as printed -----------------------------------
step_getstarted() {
  cleanup_image
  "$HERE/getstarted.sh" "$VERSION" "$WORK/getstarted" "$DOCS" || touch "$WORK/.failed"
}

# --- spring: the Spring Boot page's application, its artifacts from Maven Central ------------
# The page's blocks as a reader copies them, built with the release's Spring artifacts resolved
# from Maven Central into an empty local repository (MAVEN_ARGS), run with the release archive's
# oliviadb and oliviadb-server (the release step) and the DL/I library the oliviadb-dli jar
# carries for this platform. Each script's output is compared with the page's.
step_spring() {
  cleanup_image
  [ -x "$REL/oliviadb-server" ] || { fail "spring: no release archive (run the release step)"; return; }
  local d=$WORK/spring U=$DOCS/spring/ J=src/main/java/com/example/shop
  rm -rf "$d" && mkdir -p "$d/$J" "$d/src/main/resources/dli" && cd "$d" || return
  b() { python3 -I "$HERE/blocks.py" "$U" --has "$1" > "$2" || fail "spring: no block with $1 on $U"; }
  b "schema shop version 1" shop.olv
  b '"schema": "shop.olv"' 01-server.sh
  b "oliviadb codegen shop.olv" 02-codegen.sh
  b "<artifactId>shop</artifactId>" pom.xml
  b "oliviadb.client.db-class=" src/main/resources/application.properties
  b "DBD   NAME=PARTDB" src/main/resources/dli/PARTDB.dbd
  b "public class Customers" $J/Customers.java
  b "public class Accounts" $J/Accounts.java
  b "public interface Parts" $J/Parts.java
  b "public class Inventory" $J/Inventory.java
  b "public class ShopApp" $J/ShopApp.java
  b "mvn -B -q package" 03-run.sh
  b "committed: SP1 present true" 03-run.out
  b "--switches" 04-switches.sh
  b "health {oliviaDbHealthIndicator=UP}" 04-switches.out
  b "oliviadb layouts list --store" 05-layouts.sh
  b "dli-store-2:" 05-layouts.out
  local e="PATH=$REL:$PATH OLIVIADB_VERSION=$VERSION MAVEN_ARGS=-Dmaven.repo.local=$WORK/m2"
  run spring-server env $e sh -eu 01-server.sh
  run spring-codegen env $e sh -eu 02-codegen.sh
  for s in 03-run 04-switches 05-layouts; do
    run "spring-$s" sh -c "env $e sh -eu $s.sh | sed 's/ *\$//' | diff $s.out -"
  done
  [ -f oliviadb.pid ] && kill "$(cat oliviadb.pid)"
}

# --- skills: the README's install command, into a scratch HOME -----------------------------
step_skills() {
  local d=$WORK/skills cmd
  rm -rf "$d" && mkdir -p "$d/home" && cd "$d" || return
  cmd=$(curl -fsSL https://raw.githubusercontent.com/OliviaDB/oliviadb/main/README.md | grep -o 'mkdir -p ~/.claude/skills && curl[^`]*' | head -1)
  [ -n "$cmd" ] || { fail "skills: no install command in the README"; return; }
  run skills-install env HOME="$d/home" bash -euo pipefail -c "$cmd"
  run skills-present sh -c "test -f '$d/home/.claude/skills/oliviadb-develop/SKILL.md' && test -f '$d/home/.claude/skills/oliviadb-migrate/SKILL.md' && test -f '$d/home/.claude/skills/oliviadb-operate/SKILL.md'"
}

# --- site: olivia-db.com, its links and the image its install command names -----------------
step_site() {
  run site python3 -I "$HERE/site.py" --version "$VERSION"
}

trap cleanup_image EXIT
for s in $STEPS; do
  echo "== $s"
  # A subshell per step: a step's cd and environment (the server's CA) stay in it.
  ( "step_$s" )
done
cleanup_image
if [ -f "$WORK/.failed" ]; then exit 1; fi
