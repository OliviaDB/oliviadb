#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Release smoke test: the published artifacts of release VERSION, installed only from the
# public registries and run as a user runs them. See README.md here.
#
# Isolation: a run owns one temp directory (ISO) holding its CARGO_HOME, npm cache, pip and uv
# caches and Maven repository, and its containers have unique names and are removed by the id
# this run started, so it never uses or removes anything of another run or user.
#
# usage: smoke.sh [--local STAGE] VERSION WORKDIR [STEP...]
#        smoke.sh [--local STAGE] --list-steps [STEP...]
#   steps (default all, in this order; the native-protocol clients run first, then DL/I, then
#   the 0.4.0 features, then SQL and HTTP, then the rest): release packages image clients dli dlirun features sql
#   adapters getstarted spring layouts bulk codefirst codegen aggregates migrate springdata upgrade notarize
#   skills site notes. `call-layouts` is another name of `layouts`.
#   --local STAGE: every artifact from local builds (tools/release-smoke/local-stage.sh) instead of
#   the public registries, before a release is tagged; README.md here says what each step then
#   takes from where. The steps and their checks are the same.
# Prints "ok"/"FAIL" lines; exit status 1 when anything failed.
set -uo pipefail
LOCAL=
LIST=
while [ $# -gt 0 ]; do
  case $1 in
    --local) LOCAL=${2:?--local needs the stage directory}; shift 2 ;;
    --list-steps) LIST=1; shift ;;
    *) break ;;
  esac
done
DEFAULT_STEPS="release packages image clients dli dlirun features sql adapters getstarted spring layouts bulk codefirst codegen aggregates migrate springdata upgrade notarize skills site notes"
resolve_steps() { # STEP... (or none: all): one step name per line, aliases resolved
  local s
  for s in ${*:-$DEFAULT_STEPS}; do
    case $s in call-layouts) s=layouts ;; esac
    echo "$s"
  done
}
if [ -n "$LIST" ]; then resolve_steps "$@"; exit 0; fi
VERSION=$1
WORK=$2
shift 2
STEPS=$(resolve_steps "$@")
HERE=$(cd "$(dirname "$0")" && pwd)
. "$HERE/jdk.sh"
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
# One private temp directory: package caches and the Maven repository (removed on exit), and the
# names of this run's Docker objects.
ISO=$(mktemp -d "${TMPDIR:-/tmp}/oliviadb-smoke.XXXXXX") || { echo "smoke: no temp directory" >&2; exit 2; }
RUN_ID=$(basename "$ISO" | sed 's/^oliviadb-smoke\.//' | tr 'A-Z' 'a-z')-$$
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_HOME=$ISO/cargo npm_config_cache=$ISO/npm PIP_CACHE_DIR=$ISO/pip UV_CACHE_DIR=$ISO/uv
M2=$ISO/m2
mkdir -p "$CARGO_HOME" "$M2"
if [ -n "$LOCAL" ]; then
  [ -d "$LOCAL" ] || { echo "smoke: --local: $LOCAL is not a directory (build it with local-stage.sh)" >&2; exit 2; }
  STAGE=$(cd "$LOCAL" && pwd)
  IMAGE_LOCAL=${OLIVIADB_LOCAL_IMAGE:-oliviadb:local-$VERSION}
  # Python: wheels found next to the registry's packages (the release's version is on no
  # registry yet); Rust: crates.io patched to the packaged crates; npm: the tarballs.
  export PIP_FIND_LINKS=$STAGE/pypi UV_FIND_LINKS=$STAGE/pypi
  mkdir -p "$WORK/.cargo"
  printf '[patch.crates-io]\noliviadb = { path = "%s" }\noliviadb-dli = { path = "%s" }\n' \
    "$STAGE/crates/oliviadb-$VERSION" "$STAGE/crates/oliviadb-dli-$VERSION" > "$WORK/.cargo/config.toml"
  # oliviadb-derive exists from 0.5.0 (oliviadb's default feature `derive` depends on it).
  [ -d "$STAGE/crates/oliviadb-derive-$VERSION" ] &&
    printf 'oliviadb-derive = { path = "%s" }\n' "$STAGE/crates/oliviadb-derive-$VERSION" >> "$WORK/.cargo/config.toml"
  # Maven: the staged repository, copied (steps write into theirs), then used as the registry's
  # artifacts are.
  [ -d "$STAGE/m2" ] && cp -R "$STAGE/m2/." "$M2/"
  export OLIVIADB_SMOKE_LOCAL=$STAGE
  # The docs: the local mkdocs build, served on a free port, unless OLIVIADB_DOCS says otherwise.
  if [ -z "${OLIVIADB_DOCS:-}" ]; then
    DOCS_PORT=$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
    python3 -I -m http.server "$DOCS_PORT" --bind 127.0.0.1 --directory "$STAGE/docs-site" > "$WORK/docs-server.log" 2>&1 &
    DOCS_PID=$!
    DOCS=http://127.0.0.1:$DOCS_PORT
    for _ in $(seq 50); do curl -fsS -o /dev/null "$DOCS/" 2>/dev/null && break; sleep 0.1; done
    export OLIVIADB_DOCS=$DOCS
  fi
fi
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
js_tarball() { # package: the staged tarball of $VERSION (npm pack's name: scope and name joined by -)
  local n=${1#@}
  echo "$STAGE/npm/${n//\//-}-$VERSION.tgz"
}
js_unpack() { # dir, package (without version): $VERSION of it, from the registry
  local f
  if [ -n "$LOCAL" ]; then f=$(js_tarball "$2") && cp "$f" "$1/" && f=$(basename "$f")
  else f=$(cd "$1" && npm pack --silent "$2@$VERSION"); fi &&
    mkdir -p "$1/node_modules/$2" && tar -xzf "$1/$f" --strip-components=1 -C "$1/node_modules/$2" && rm "$1/$f"
}
free_port() {
  python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'
}
ensure_rel_bins() { # unpacks the host release archive into $REL when step_release has not run
  [ -x "$REL/oliviadb" ] && [ -x "$REL/oliviadb-server" ] && return 0
  local d=$WORK/release
  mkdir -p "$d" || return 1
  if [ -n "$LOCAL" ]; then
    cp "$STAGE/release/oliviadb-v$VERSION-$TARGET.tar.gz" "$d/" || return 1
  else
    curl -fsSL -o "$d/oliviadb-v$VERSION-$TARGET.tar.gz" "$GH/oliviadb-v$VERSION-$TARGET.tar.gz" || return 1
  fi
  tar -xzf "$d/oliviadb-v$VERSION-$TARGET.tar.gz" -C "$d"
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
  if [ -n "$LOCAL" ]; then run release-download cp "$STAGE/release/oliviadb-v$VERSION-$TARGET.tar.gz" "$STAGE/release/SHA256SUMS" .
  else run release-download curl -fsSLO "$GH/oliviadb-v$VERSION-$TARGET.tar.gz" -O "$GH/SHA256SUMS" -O "$GH/SHA256SUMS.sigstore.json"; fi
  if command -v sha256sum >/dev/null; then run release-sha256 sha256sum --ignore-missing -c SHA256SUMS
  else run release-sha256 shasum -a 256 --ignore-missing -c SHA256SUMS; fi
  # The signature: cosign as docs/run.md says (COSIGN=path, else cosign on PATH).
  if [ -n "$LOCAL" ]; then echo "skip release-signature, release-attestation (local): the release job signs SHA256SUMS and attests the archives"
  elif command -v "${COSIGN:-cosign}" >/dev/null; then
    run release-signature "${COSIGN:-cosign}" verify-blob --bundle SHA256SUMS.sigstore.json \
      --certificate-identity "https://github.com/OliviaDB/oliviadb/.github/workflows/release.yml@refs/tags/v$VERSION" \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS
  else fail "release-signature: no cosign (set COSIGN)"; fi
  if [ -z "$LOCAL" ] && command -v gh >/dev/null; then run release-attestation gh attestation verify "oliviadb-v$VERSION-$TARGET.tar.gz" --repo OliviaDB/oliviadb; fi
  tar -xzf "oliviadb-v$VERSION-$TARGET.tar.gz" || { fail "release-extract"; return; }
  run release-lsp-version sh -c "'$REL/oliviadb-lsp' --version | grep -Eqx 'oliviadb-lsp $VERSION( \(.*\))?'"
  # The DL/I program tools (docs/dli-run.md); dlirun is not in the musl archives.
  run release-dlipp sh -c "'$REL/oliviadb-dlipp' 2>&1 | grep -q '^usage: oliviadb-dlipp'; test -x '$REL/oliviadb-dlipp'"
  run release-cobc sh -c "'$REL/oliviadb-cobc' 2>&1 | grep -q '^usage: oliviadb-cobc'; test -x '$REL/oliviadb-cobc'"
  case "$TARGET" in *musl*) ;; *) run release-dlirun sh -c "'$REL/oliviadb-dlirun' 2>&1 | grep -q '^usage: oliviadb-dlirun'; test -x '$REL/oliviadb-dlirun'" ;; esac
  run release-hash-key "$REL/oliviadb-server" --hash-key smoke
  run release-scram sh -c "echo smoke | '$REL/oliviadb-sql-server' --scram | grep -q '^SCRAM-SHA-256'"
  run release-schema-check "$REL/oliviadb" schema check "$HERE/bank.olv"
  run release-lsp python3 -I "$P/lsp_check.py" "$REL/oliviadb-lsp" "$HERE/bank.olv" "$VERSION"
  # The stdio MCP server docs/mcp.md tells Claude Desktop and Cursor users to run.
  run release-mcp python3 -I "$P/mcp_check.py" "$REL/oliviadb-mcp" "$WORK/mcp-memory"
  if [ "$(uname -s)" = Darwin ]; then
    run release-dylib-relocatable sh -c "otool -D '$REL/liboliviadb_dli.dylib' | tail -1 | grep -qx '@rpath/liboliviadb_dli.dylib'"
  fi
}

# --- notes: the GitHub release body says what CHANGELOG.md's section of VERSION says -----------
# The documentation's release notes are made from CHANGELOG.md, so a body edited after the release
# has to be edited there too (OliviaDB/oliviadb#933). Blank lines and trailing blanks are ignored.
step_notes() {
  if [ -n "$LOCAL" ]; then echo "skip notes (local): there is no GitHub release yet"; return; fi
  local d=$WORK/notes
  rm -rf "$d" && mkdir -p "$d" || return
  run notes-changelog curl -fsSL -o "$d/CHANGELOG.md" https://raw.githubusercontent.com/OliviaDB/oliviadb/main/CHANGELOG.md
  run notes-release curl -fsSL -o "$d/release.json" "https://api.github.com/repos/OliviaDB/oliviadb/releases/tags/v$VERSION"
  run notes-equal python3 -I -c '
import difflib, json, runpy, sys
version, log, release, tool = sys.argv[1:]
def lines(text):
    return [l.rstrip() for l in text.replace("\r", "").split("\n") if l.strip()]
section = lines(runpy.run_path(tool)["body"](open(log, encoding="utf-8").read(), version))
body = lines(json.load(open(release, encoding="utf-8"))["body"])
if section != body:
    sys.exit("\n".join(difflib.unified_diff(section, body, "CHANGELOG.md", "release body", lineterm="")))
' "$VERSION" "$d/CHANGELOG.md" "$d/release.json" "$HERE/../release-notes.py"
}

# --- dlirun: a COBOL module compiled here, run by the release's oliviadb-dlirun --------------
# dlopens the module and libcob, which on macOS the hardened runtime refuses without the
# library-validation entitlement (OliviaDB/oliviadb#869). Needs GnuCOBOL: without it the step
# says NOT RUN, which is not a pass.
step_dlirun() {
  case "$TARGET" in *musl*) echo "skip dlirun-cobol: the musl archives have no oliviadb-dlirun"; return 0 ;; esac
  command -v cobc >/dev/null || { echo "skip dlirun-cobol: NOT RUN, GnuCOBOL (cobc) is not installed"; return 0; }
  ensure_rel_bins || { fail "dlirun: could not obtain release binaries"; return; }
  local d=$WORK/dlirun S=$P/dlirun
  rm -rf "$d" && mkdir -p "$d/lib" "$d/mod" && cd "$d" || return
  cp "$S/SMOKEDB.dbd" "$S/SMOKEPSB.psb" lib/
  run dlirun-cobc cobc -free -m -o mod/SMOKE.so "$S/SMOKE.cbl"
  run dlirun-cobol sh -c "'$REL/oliviadb-dlirun' --store store --lib lib --module mod DLI,SMOKE,SMOKEPSB > out.txt &&
    cat out.txt && grep -qx 'ISRT \[  \]' out.txt && grep -qx 'GU \[  \] C00001ALPHA' out.txt"
}

# --- packages: every published package the docs name resolves at this version ---------------
# The lists come from the client repositories' manifests and release workflows (packages.py);
# OLIVIADB_REPOS is the directory of the clones, OLIVIADB_SMOKE_WAIT_MIN how long a package that
# is not there yet is waited for (default 60: Maven Central syncs late).
step_packages() {
  if [ -n "$LOCAL" ]; then echo "skip packages (local): the release is on no registry yet"; return; fi
  mkdir -p "$WORK/logs"
  # Output goes to the terminal too, so the exact missing coordinates are in the report.
  if python3 -I "$HERE/packages.py" "$VERSION" > "$WORK/logs/packages.log" 2>&1; then
    ok "packages $(grep -c '^ok ' "$WORK/logs/packages.log") resolve at $VERSION"; grep '^skip' "$WORK/logs/packages.log"
  else
    grep -v '^ok ' "$WORK/logs/packages.log"; fail "packages ($WORK/logs/packages.log)"
  fi
}

# --- dli: C against liboliviadb_dli + oliviadb_dli.h, in process and through a server ------
layout_registered() { # store directory: a layout of PART whose source is the copybook PARTREC
  "$REL/oliviadb" layouts list --store "$1" --lib lib --json | python3 -I -c '
import json, sys
l = json.load(sys.stdin)
sys.exit(0 if any(e["node_type"] == "PART" and any(s["kind"] == "copybook" and s["name"] == "PARTREC" for s in e["sources"]) for e in l) else 1)'
}
step_dli() {
  local d=$WORK/dli
  rm -rf "$d" && mkdir -p "$d/lib" && cd "$d" || return
  local U=$DOCS/dli-quickstart/
  python3 -I "$HERE/blocks.py" "$U" --has "DBD   NAME=PARTDB" > lib/PARTDB.dbd
  python3 -I "$HERE/blocks.py" "$U" --has "PSBGEN LANG=COBOL,PSBNAME=PARTPSB" > lib/PARTPSB.psb
  # The same database through two database PCBs, for C ABI 19 (independent reads in one request).
  cat > lib/PARTPSB2.psb <<'EOF2'
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB2,CMPAT=YES
         END
EOF2
  run dli-c-build cc -Wall -o dli_smoke "$P/c/dli_smoke.c" -I "$REL" -L "$REL" -loliviadb_dli -Wl,-rpath,"$REL"
  run dli-c-local ./dli_smoke store lib LP
  # A call site's layout (C ABI 16), when the release's header has it: registered in the
  # registry of PARTDB, read back with oliviadb layouts list (docs/layouts.md).
  local layouts=
  if grep -q oliviadb_call_layout "$REL/oliviadb_dli.h"; then
    layouts=1
    run dli-c-layout-build cc -Wall -o layout_smoke "$P/c/layout_smoke.c" -I "$REL" -L "$REL" -loliviadb_dli -Wl,-rpath,"$REL"
    run dli-c-layout-local ./layout_smoke lstore lib LL
    run dli-c-layout-local-registry layout_registered lstore
  else
    echo "skip dli-c-layout: oliviadb_dli.h of $VERSION has no oliviadb_call_layout (C ABI 16)"
  fi
  # Through oliviadb-server (C ABI 14 client mode), on ports of its own.
  # The server's own certificate as docs/run.md makes it: an end-entity certificate (CA:FALSE).
  # openssl req -x509 alone makes a CA certificate, which TLS clients rightly refuse as a
  # server's certificate (rustls: CaUsedAsEndEntity; RFC 5280 4.2.1.9).
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
    -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
  (umask 077; openssl rand -hex 24 > api-key)
  cat > srv.json <<EOF
{"listen": "127.0.0.1:18443", "native_listen": "127.0.0.1:17655", "dir": "srv/data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$("$REL/oliviadb-server" --hash-key - < api-key)", "tenant": "acme", "principal": "batch", "profiles": ["read", "memory"]}],
 "dli": {"store": "srv/dli", "library": "lib", "runtime": "ascii-le", "programs": {"grants": {"batch": ["PARTPSB", "PARTPSB2"]}}}}
EOF
  "$REL/oliviadb-server" --config srv.json > srv.log 2>&1 &
  local pid=$!
  for _ in $(seq 150); do curl -fsS --cacert server.pem https://localhost:18443/readyz >/dev/null 2>&1 && break; kill -0 $pid 2>/dev/null || break; sleep 0.2; done
  run dli-c-server env OLIVIADB_DLI_SERVER=localhost:17655 OLIVIADB_DLI_KEY_FILE="$d/api-key" OLIVIADB_DLI_CA_FILE="$d/server.pem" ./dli_smoke unused lib SV
  echo wrong > bad-key
  run dli-c-server-refuses-bad-key sh -c "! OLIVIADB_DLI_SERVER=localhost:17655 OLIVIADB_DLI_KEY_FILE='$d/bad-key' OLIVIADB_DLI_CA_FILE='$d/server.pem' ./dli_smoke unused lib XX"
  [ -n "$layouts" ] && run dli-c-layout-server env OLIVIADB_DLI_SERVER=localhost:17655 OLIVIADB_DLI_KEY_FILE="$d/api-key" OLIVIADB_DLI_CA_FILE="$d/server.pem" ./layout_smoke unused lib SL
  # Group sync and independent reads (C ABI 18 and 19), when the release's header has them.
  if grep -q oliviadb_call_reads "$REL/oliviadb_dli.h"; then
    run dli-c-group-build cc -Wall -o group_smoke "$P/c/group_smoke.c" -I "$REL" -L "$REL" -loliviadb_dli -Wl,-rpath,"$REL"
    run dli-c-group-server env OLIVIADB_DLI_SERVER=localhost:17655 OLIVIADB_DLI_KEY_FILE="$d/api-key" OLIVIADB_DLI_CA_FILE="$d/server.pem" ./group_smoke ZG
  else
    echo "skip dli-c-group: oliviadb_dli.h of $VERSION has no oliviadb_call_reads (C ABI 18 and 19)"
  fi
  kill $pid; wait $pid 2>/dev/null
  # The server registered the layout in its DL/I store's registry.
  [ -n "$layouts" ] && run dli-c-layout-server-registry layout_registered srv/dli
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
  run dli-java sh -c "cd jv && mvn -q -Dmaven.repo.local='$M2' dependency:build-classpath -Dmdep.outputFile=cp.txt && cd .. && java -cp \"\$(cat jv/cp.txt)\" Main.java jdb lib | sed 's/ *\$//' | diff expected.out -"
}

# --- features: what 0.4.0 added, on a server of the release archive ----------------------------
# One server started with features.olv: the new MCP tool names and an old name as a deprecated
# alias, memory_search, team visibility with two keys of a team and an outsider, a proposal
# submitted and approved (and one made stale), vector search, native operator routes. The
# program is programs/python/features.py, on the PyPI client.
step_features() {
  [ -x "$REL/oliviadb-server" ] || { fail "features: no release archive (run the release step)"; return; }
  local d=$WORK/features
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  cp "$HERE/features.olv" .
  python3 -m venv venv && venv/bin/pip -q --no-cache-dir install "oliviadb==$VERSION" > pip.log 2>&1
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
    -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
  mkdir keys
  (umask 077; for k in planner scribe outsider loader catalog advisor reviewer admin; do openssl rand -hex 24 > "keys/$k.key"; done)
  key() { # NAME PRINCIPAL PROFILES [TEAMS]
    printf '{"sha256": "%s", "tenant": "acme", "principal": "%s", "profiles": %s%s}' \
      "$("$REL/oliviadb-server" --hash-key - < "keys/$1.key")" "$2" "$3" "${4:+, \"teams\": $4}"
  }
  cat > config.json <<EOF
{"listen": "127.0.0.1:28443", "native_listen": "127.0.0.1:27655", "dir": "store", "schema": "features.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
  $(key planner planner '["read","memory"]' '["support"]'),
  $(key scribe scribe '["read","memory"]' '["support"]'),
  $(key outsider outsider '["read","memory"]'),
  $(key loader loader '["read","memory"]'),
  $(key catalog catalog '["read","memory"]'),
  $(key advisor advisor '["read","memory"]'),
  $(key reviewer reviewer '["read","memory"]'),
  $(key admin ops '["admin"]')]}
EOF
  run features-schema-check "$REL/oliviadb" schema check features.olv
  "$REL/oliviadb-server" --config config.json > server.log 2>&1 &
  local pid=$!
  for _ in $(seq 150); do curl -fsS --cacert server.pem https://localhost:28443/readyz >/dev/null 2>&1 && break; kill -0 $pid 2>/dev/null || break; sleep 0.2; done
  run features env OLIVIADB_URL=https://localhost:28443 OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT=27655 \
    OLIVIADB_CA_FILE="$d/server.pem" KEYS="$d/keys" venv/bin/python -I "$P/python/features.py"
  kill $pid; wait $pid 2>/dev/null
}

# --- image: both registries, both platforms, the README's quick start ----------------------
image_ref() { # registry repository: the image to run (the local build in --local mode)
  if [ -n "$LOCAL" ]; then echo "$IMAGE_LOCAL"; else echo "$1:$IMAGE_TAG"; fi
}
step_image() {
  if [ -n "$LOCAL" ]; then
    docker image inspect "$IMAGE_LOCAL" >/dev/null 2>&1 || { fail "image: no local image $IMAGE_LOCAL (docker build -f docker/Dockerfile, or local-stage.sh)"; return; }
    echo "skip image-platforms (local): the registries' multi-arch manifests exist after the release job; $IMAGE_LOCAL is this host's build"
  else
    for r in ghcr.io/oliviadb/oliviadb docker.io/oliviadb/oliviadb; do
      run "image-platforms-$r" sh -c "docker buildx imagetools inspect $r:$IMAGE_TAG | grep -q linux/amd64 && docker buildx imagetools inspect $r:$IMAGE_TAG | grep -q linux/arm64"
    done
  fi
  # The quick start's container is oliviadb and its volume oliviadb-data; this run uses names of
  # its own and ports Docker picks, and removes only the container id it started (and its volume).
  local cid vol port nport
  vol=oliviadb-smoke-$RUN_ID
  local d=$WORK/image
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  for r in ghcr.io/oliviadb/oliviadb docker.io/oliviadb/oliviadb; do
    lbl=$r; [ -n "$LOCAL" ] && lbl=$IMAGE_LOCAL
    cid=$(docker run -d --name "oliviadb-smoke-$RUN_ID" -p 127.0.0.1:0:8443 -p 127.0.0.1:0:7655 -p 127.0.0.1:0:5432 \
      -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
      -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$HERE/bank.olv:/etc/oliviadb/bank.olv:ro" \
      -v "$vol:/data" "$(image_ref "$r")") || { fail "image-start $lbl: docker run"; return; }
    echo "$cid $vol" > "$WORK/.image"
    if wait_healthy "$cid"; then ok "image-start $lbl"; else docker logs "$cid" | tail; fail "image-start $lbl"; fi
    docker exec "$cid" cat /data/api-key > api-key; docker cp "$cid":/data/tls/server.pem server.pem
    port=$(docker port "$cid" 8443/tcp | head -1 | sed 's/.*://')
    nport=$(docker port "$cid" 7655/tcp | head -1 | sed 's/.*://')
    run "image-tls-health $lbl" curl -fsS --cacert server.pem "https://localhost:$port/healthz"
    run "image-401 $lbl" sh -c "test \"\$(curl -s -o /dev/null -w '%{http_code}' --cacert server.pem -H 'Authorization: Token wrong' https://localhost:$port/v1/aggregates/Customer)\" = 401"
    run "image-schema $lbl" sh -c "docker logs '$cid' 2>&1 | grep -q 'native aggregates: Customer'"
    # --local runs one image; the registries' two are both checked.
    { [ -n "$LOCAL" ] || [ "$r" = docker.io/oliviadb/oliviadb ]; } && break
    docker rm -f "$cid" >/dev/null; docker volume rm "$vol" >/dev/null 2>&1; rm -f "$WORK/.image"
  done
  # Left running (docker.io's) for the client steps; cleaned up at the end.
  cat > "$WORK/server.env" <<EOF
export OLIVIADB_URL=https://localhost:$port
export OLIVIADB_KEY=$(cat api-key)
export OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT=$nport
export OLIVIADB_CA_FILE=$d/server.pem
export SSL_CERT_FILE=$d/server.pem NODE_EXTRA_CA_CERTS=$d/server.pem
EOF
}

with_server() { [ -f "$WORK/server.env" ] || { fail "$1: no server (run the image step)"; return 1; }; }

# --- clients: crates.io, PyPI, npm, Maven Central -----------------------------------------
step_clients() {
  with_server clients || return
  local id
  # S + 8 digits + a 2-letter language suffix = 11 bytes, within the schema's string(12) key
  id=S$(( $(date +%s) % 100000000 ))
  local d=$WORK/clients
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  # Installs first, without the server's CA in SSL_CERT_FILE (it would replace the system's).
  python3 -m venv py && py/bin/pip -q --no-cache-dir install "oliviadb==$VERSION" > py.log 2>&1
  mkdir js && (js_toolchain js && js_unpack js @olivia-db/client && cp "$P/js/aggregates.ts" "$P/js/tsconfig.json" js/) > js.log 2>&1
  mkdir -p rs/src && cp "$P/rust/src/main.rs" rs/src/ &&
    printf '[package]\nname = "smoke"\nversion = "0.0.0"\nedition = "2021"\n[dependencies]\noliviadb = "=%s"\nserde_json = "1"\n' "$VERSION" > rs/Cargo.toml
  mkdir jv && cp -r "$P/java/src" jv/ && sed "s/<smoke.version>.*<\/smoke.version>/<smoke.version>$VERSION<\/smoke.version>/" "$P/java/pom.xml" > jv/pom.xml
  (cd rs && cargo build -q) > rs.log 2>&1
  (cd jv && mvn -q -Dmaven.repo.local="$M2" compile dependency:build-classpath -Dmdep.outputFile=cp.txt) > jv.log 2>&1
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
  # The frameworks the adapters depend on (ai, @mastra/*) are in toolchain/package-lock.json at
  # the exact versions the adapters' package.json names (an adapter release that moves them
  # moves them there too: npm ci pins every package with its integrity hash). The packages under
  # test are the registry's tarballs (npm pack), unpacked without install scripts.
  mkdir js && (js_toolchain js &&
    js_unpack js @olivia-db/client && js_unpack js @olivia-db/ai-sdk && js_unpack js @olivia-db/mastra &&
    cd js && cp "$P/js/adapters.ts" "$P/js/tsconfig.json" .) > js.log 2>&1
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

cleanup_reverse() {
  [ -f "$ISO/reverse.cid" ] && { docker rm -f "$(cat "$ISO/reverse.cid")" >/dev/null 2>&1; rm -f "$ISO/reverse.cid"; }
  return 0
}

# --- sql, native aggregates: the reverse cursor and its plan --------------------------------
step_sql_reverse() {
  local d=$ISO/sql-reverse img cname=oliviadb-smoke-plan-$RUN_ID i rcid
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  img=$(image_ref ghcr.io/oliviadb/oliviadb)
  cp "$HERE/bank.olv" .
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
    -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
  openssl rand -hex 24 > api-key; printf '%s\n' planpw > pw; chmod 644 server.key api-key
  docker run --rm -i --entrypoint oliviadb-sql-server "$img" --scram < pw > verifier
  docker run --rm -i --entrypoint oliviadb-server "$img" --hash-key - < api-key > digest
  cat > server.json <<EOF
{"listen": "0.0.0.0:8443", "dir": "/tmp/state", "schema": "/conf/bank.olv",
 "tls": {"cert": "/conf/server.pem", "key": "/conf/server.key"},
 "api_keys": [{"sha256": "$(cat digest)", "tenant": "acme", "principal": "app", "profiles": ["read", "memory"]}],
 "sql": {"listen": "0.0.0.0:5432", "users": [{"name": "plan", "password": "$(cat verifier)", "tenant": "acme", "principal": "app", "profile": true}]}}
EOF
  # No port is published (the checks join the container'"'"'s network namespace), so there is no host port
  # to collide; the id is recorded for the exit trap and only that id is removed.
  rcid=$(docker run -d --name $cname -v "$d:/conf:ro" --entrypoint tini "$img" -- oliviadb-server --config /conf/server.json) \
    || { fail "sql-psql-desc-limit: docker run"; return; }
  echo "$rcid" > "$ISO/reverse.cid"
  # The image's health check looks at the entrypoint's own state: wait for the listener instead.
  for _ in $(seq 60); do docker logs $rcid 2>&1 | grep -q 'listening on 0.0.0.0:8443' && break; sleep 1; done
  if ! docker logs $rcid 2>&1 | grep -q 'listening on 0.0.0.0:8443'; then docker logs $rcid | tail; fail "sql-psql-desc-limit: the server with its own configuration did not start"; cleanup_reverse; return; fi
  for i in 01 02 03 04 05 06; do
    docker run --rm --network container:$rcid -v "$d:/conf:ro" postgres:17-alpine sh -c "apk add -q curl >/dev/null 2>&1; \
      curl -fsS --cacert /conf/server.pem -H \"authorization: Token \$(cat /conf/api-key)\" -H 'content-type: application/json' \
      -X POST https://localhost:8443/v1/aggregates/Customer/K$i -d '{\"fields\": {\"name\": \"N$i\", \"branch\": \"B\"}}'" >/dev/null || fail "sql-psql-desc-limit: could not write customer K$i"
  done
  pq() { docker run --rm --network container:$rcid -e PGPASSWORD=planpw postgres:17-alpine \
    psql 'host=localhost user=plan dbname=oliviadb sslmode=require' -Atc "$1"; }
  # An error prints nothing on stdout: the result is compared with the expected keys, not with a second query.
  run sql-psql-desc-limit sh -c "$(declare -f pq); rcid=$rcid; [ \"\$(pq 'SELECT id FROM customer.customer ORDER BY id DESC LIMIT 3')\" = \"\$(printf 'K06\\nK05\\nK04')\" ]"
  run sql-psql-desc-limit-plan sh -c "$(declare -f pq); rcid=$rcid; pq 'EXPLAIN SELECT id FROM customer.customer ORDER BY id DESC LIMIT 3' | grep -q 'Key order: backwards'"
  cleanup_reverse
}

# --- sql: the image's SQL projection with psql (the official postgres image's) -------------
step_sql() {
  with_server sql || return
  local pw cid
  cid=$(cut -d' ' -f1 "$WORK/.image")
  pw=$(docker exec "$cid" cat /data/sql-password)
  run sql-psql-select sh -c "docker run --rm --network container:$cid -e PGPASSWORD='$pw' postgres:17-alpine \
    psql 'host=localhost user=oliviadb dbname=oliviadb sslmode=require' -Atc 'SELECT count(*) FROM bankdb.cust' | grep -qx 200"
  # The reverse cursor (0.5.0): ORDER BY key DESC LIMIT n is the last n keys, newest first, and the
  # plan says it reads backwards (a scan of all would not). It is a feature of the native aggregates'
  # projection (docs/sql.md), not of the image's demo bank (a DBD store: Seq Scan, no reverse
  # cursor), and EXPLAIN needs the operator's per-user grant "profile": true, which the image's
  # environment cannot give. So a second container runs oliviadb-server with a configuration of
  # its own: bank.olv, one SQL user with the grant, and a few customers written over HTTPS.
  case "$VERSION" in 0.[0-4].*) echo "skip sql-psql-desc-limit: the reverse cursor is in 0.5.0, not in $VERSION" ;; *) step_sql_reverse ;; esac
  run sql-psql-read-only sh -c "docker run --rm --network container:$cid -e PGPASSWORD='$pw' postgres:17-alpine \
    psql 'host=localhost user=oliviadb dbname=oliviadb sslmode=require' -c 'DELETE FROM bankdb.cust' 2>&1 | grep -q 'read-only'"
  run sql-psql-bad-password sh -c "docker run --rm --network container:$cid -e PGPASSWORD=wrong postgres:17-alpine \
    psql 'host=127.0.0.1 user=oliviadb dbname=oliviadb sslmode=require' -c 'SELECT 1' 2>&1 | grep -q 'password authentication failed'"
}

cleanup_image() {
  if [ -f "$WORK/.image" ]; then
    local cid vol
    read -r cid vol < "$WORK/.image"
    docker rm -f "$cid" >/dev/null 2>&1; docker volume rm "$vol" >/dev/null 2>&1; rm -f "$WORK/server.env" "$WORK/.image"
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
  # The page asks for a JDK 21 (its pom sets java.version 21): Maven and java both run on it,
  # whatever JDK the shell has first.
  local jh
  jh=$(jdk_home 21) || { fail "spring: the page needs a JDK 21 and none was found (set JAVA_HOME)"; return; }
  export JAVA_HOME=$jh PATH="$jh/bin:$PATH"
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
  local e="PATH=$REL:$PATH OLIVIADB_VERSION=$VERSION MAVEN_ARGS=-Dmaven.repo.local=$M2"
  run spring-server env $e sh -eu 01-server.sh
  run spring-codegen env $e sh -eu 02-codegen.sh
  for s in 03-run 04-switches 05-layouts; do
    run "spring-$s" sh -c "env $e sh -eu $s.sh | sed 's/ *\$//' | diff $s.out -"
  done
  [ -f oliviadb.pid ] && kill "$(cat oliviadb.pid)"
}

# --- layouts: the Layouts page's server example, every block as printed ----------------------
step_layouts() {
  cleanup_image
  [ -x "$REL/oliviadb-server" ] || { fail "layouts: no release archive (run the release step)"; return; }
  local d=$WORK/layouts U=$DOCS/layouts/
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  b() { python3 -I "$HERE/blocks.py" "$U" --has "$1" > "$2" || fail "layouts: no block with $1 on $U"; }
  b "schema shop version 1" 01-server.sh
  b "/v1/admin/layouts > layouts.json" 02-list.sh
  b "Customer 29 1" 02-list.out
  b "oliviadb layouts copybook --from" 03-copybook.sh
  b "01  CUSTOMER." 03-copybook.out
  run layouts-server env PATH="$REL:$PATH" sh -eu 01-server.sh
  for s in 02-list 03-copybook; do
    run "layouts-$s" sh -c "env PATH='$REL:$PATH' sh -eu $s.sh | sed 's/ *\$//' | diff $s.out -"
  done
  [ -f oliviadb.pid ] && kill "$(cat oliviadb.pid)"
}

since() { # VERSION_FLOOR STEP: a step for what a release added is skipped (said) for an older one
  if [ "$(printf '%s\n%s\n' "$1" "$VERSION" | sort -V | head -1)" != "$1" ]; then echo "skip $2: it checks what $1 added (this is $VERSION)"; return 1; fi
}

# --- bulk: the Operations page's bulk examples (0.5.0: oliviadb bulk, ims-unload), as printed ---
step_bulk() {
  since 0.5.0 bulk || return 0
  cleanup_image
  [ -x "$REL/oliviadb-server" ] || { fail "bulk: no release archive (run the release step)"; return; }
  local d=$WORK/bulk U=$DOCS/operations/
  rm -rf "$d" && mkdir -p "$d/lib" && cd "$d" || return
  b() { python3 -I "$HERE/blocks.py" "$U" --has "$1" > "$2" || fail "bulk: no block with $1 on $U"; }
  b "schema shelf version 1" shelf.olv
  b "dli-bulk.sock" 02-bulk-ims.sh
  b "bulk.sock" 01-bulk.sh
  b "DBD   NAME=PARTDB" lib/PARTDB.dbd
  b "PSBNAME=OPSVIEW" ops.psb
  # The two scripts start a server each and write oliviadb.pid; the aggregate one first.
  run bulk-aggregates env PATH="$REL:$PATH" sh -eu 01-bulk.sh
  # The server was started by the script's own shell, so it is not this shell's child: `wait`
  # returns at once. Poll until the process is gone (it drains for up to 30 s), else the next
  # server finds the store still open.
  if [ -f oliviadb.pid ]; then
    local sp i
    sp=$(cat oliviadb.pid); kill "$sp" 2>/dev/null
    for i in $(seq 200); do kill -0 "$sp" 2>/dev/null || break; sleep 0.2; done
    rm -f oliviadb.pid
  fi
  # The DL/I one: ims-unload export, convert, a load of the unload refused (the segments exist).
  run bulk-dli-ims-unload env PATH="$REL:$PATH" sh -eu 02-bulk-ims.sh
  [ -f oliviadb.pid ] && kill "$(cat oliviadb.pid)"
}

# --- codefirst: the model of programs/codefirst in every language emits the same .olv ------------
# docs/code-first.md: "the four languages emit the same text for the same model". Each client's
# own emitter, from its registry package (Python `python -m oliviadb.schema`, TypeScript
# `oliviadb-schema`, Rust `oliviadb::schema::cli`, Java the goal oliviadb:schema of
# oliviadb-maven-plugin), against model.olv, which the release's `oliviadb schema check` accepts;
# then the Liquibase extension and the Maven plugin are resolved from Maven Central.
step_codefirst() {
  since 0.5.0 codefirst || return 0
  [ -x "$REL/oliviadb" ] || { fail "codefirst: no release archive (run the release step)"; return; }
  local d=$WORK/codefirst C=$P/codefirst
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  run codefirst-model-check "$REL/oliviadb" schema check "$C/model.olv"
  # Python
  python3 -m venv py && py/bin/pip -q --no-cache-dir install "oliviadb==$VERSION" > py.log 2>&1
  mkdir pyapp && cp "$C/model.py" pyapp/
  run codefirst-python sh -c "cd pyapp && ../py/bin/python -m oliviadb.schema model:SCHEMA --out ../python.olv && diff '$C/model.olv' ../python.olv"
  # TypeScript
  mkdir js && (js_toolchain js && js_unpack js @olivia-db/client && cp "$C/model.ts" js/) > js.log 2>&1
  run codefirst-typescript sh -c "cd js && node node_modules/@olivia-db/client/dist/schema-cli.js model.ts --out ../ts.olv && diff '$C/model.olv' ../ts.olv"
  # Rust
  mkdir rs && cp -R "$C/rust/." rs/ && sed -i.bak "s/=VERSION/=$VERSION/" rs/Cargo.toml
  run codefirst-rust sh -c "cd rs && cargo run -q -- emit --out ../rust.olv && diff '$C/model.olv' ../rust.olv"
  # Java: the plugin and the client from Maven Central, the goal on the model's classes
  mkdir jv && cp -R "$C/java/." jv/ && sed "s#<smoke.version>.*</smoke.version>#<smoke.version>$VERSION</smoke.version>#" "$C/java/pom.xml" > jv/pom.xml
  run codefirst-java sh -c "cd jv && mvn -B -q -Dmaven.repo.local='$M2' compile com.olivia-db:oliviadb-maven-plugin:$VERSION:schema && diff '$C/model.olv' target/codefirst.olv"
  # A change the plan refuses, by the plugin: the deployed schema has a longer key.
  sed 's/key id: string(12)/key id: string(20)/' "$C/model.olv" > deployed.olv
  run codefirst-java-plan-refused sh -c "cd jv && ! OLIVIADB_CLI='$REL/oliviadb' mvn -B -q -Dmaven.repo.local='$M2' com.olivia-db:oliviadb-maven-plugin:$VERSION:schema -Doliviadb.schemaName=codefirst -Doliviadb.deployed='$d/deployed.olv'"
  # The Liquibase extension is on Central with its sources and javadoc.
  mkdir lq && sed "s#<smoke.version>.*</smoke.version>#<smoke.version>$VERSION</smoke.version>#" "$P/java/pom.xml" > lq/pom.xml
  run codefirst-liquibase-artifact sh -c "cd lq && mvn -B -q -Dmaven.repo.local='$M2' dependency:get -Dartifact=com.olivia-db:oliviadb-liquibase:$VERSION && mvn -B -q -Dmaven.repo.local='$M2' dependency:get -Dartifact=com.olivia-db:oliviadb-liquibase:$VERSION:jar:sources && mvn -B -q -Dmaven.repo.local='$M2' dependency:get -Dartifact=com.olivia-db:oliviadb-testcontainers:$VERSION"
}

# --- codegen: what `oliviadb codegen` of the release emits builds as emitted ----------------
# The generator writes the client dependency at its own version (no --sdk here), so every
# client of $VERSION must be on its registry: all four languages build from the registries.
step_codegen() {
  since 0.5.0 codegen || return 0
  ensure_rel_bins || { fail "codegen: could not obtain release binaries"; return; }
  local d=$WORK/codegen S=$P/aggregates/ledger.olv
  rm -rf "$d" && mkdir -p "$d/py" "$d/js" "$d/jv" && cd "$d" || return
  run codegen-rust sh -c "'$REL/oliviadb' codegen '$S' --lang rust --profile app --out rs && cd rs && cargo build -q"
  cp "$P/java/pom.xml" jv/pom.xml && sed -i.bak "s#<smoke.version>.*</smoke.version>#<smoke.version>$VERSION</smoke.version>#" jv/pom.xml
  run codegen-java sh -c "'$REL/oliviadb' codegen '$S' --lang java --profile app --out jv/src/main/java && cd jv && mvn -B -q -Dmaven.repo.local='$M2' compile"
  run codegen-typescript sh -c "'$REL/oliviadb' codegen '$S' --lang ts --profile app --out js"
  if (js_toolchain js && js_unpack js @olivia-db/client && cp "$P/js/tsconfig.json" js/) > js.log 2>&1; then
    run codegen-typescript-tsc sh -c "cd js && npx tsc -p ."
  else tail -12 js.log; fail "codegen-typescript-install ($d/js.log)"; fi
  run codegen-python sh -c "'$REL/oliviadb' codegen '$S' --lang python --profile app --out py && python3 -m venv venv &&
    venv/bin/pip -q --no-cache-dir install 'oliviadb==$VERSION' &&
    PYTHONPATH='$d/py' venv/bin/python -c 'import pathlib, importlib; [importlib.import_module(p.parent.name) for p in pathlib.Path(\"py\").glob(\"*/__init__.py\")]'"
}

# --- aggregates: typed sum/min/max in every client against the release image (0.5.0, #114) --
# Self-contained: starts a container of the release image with ledger.olv (which grants as_of
# and masks Ledger/Item.secret), generates typed code for all four clients, and verifies exact
# wide integer and decimal sums (including multi-page limit=1), min/max, empty listings (none,
# not zero), and that a hand-built handle for the masked field returns 403.
step_aggregates() {
  since 0.5.0 aggregates || return 0
  ensure_rel_bins || { fail "aggregates: could not obtain release binaries"; return; }
  local d=$WORK/aggregates A=$P/aggregates img cid hport nport id
  img=$(image_ref ghcr.io/oliviadb/oliviadb)
  if [ -n "$LOCAL" ]; then
    docker image inspect "$img" >/dev/null 2>&1 || { fail "aggregates: no local image $img (build with local-stage.sh)"; return; }
  fi
  rm -rf "$d" && mkdir -p "$d/py" "$d/js" "$d/rs" "$d/jv/src/main/java" && cd "$d" || return
  cid=oliviadb-smoke-aggr-$$
  trap "docker rm -f '$cid' >/dev/null 2>&1" EXIT
  docker run -d --name "$cid" -p 127.0.0.1:0:8443 -p 127.0.0.1:0:7655 \
    -e OLIVIADB_DEMO=0 -e OLIVIADB_SQL=0 -e OLIVIADB_NATIVE=1 \
    -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
    -e OLIVIADB_SCHEMA=/etc/oliviadb/ledger.olv \
    -v "$A/ledger.olv:/etc/oliviadb/ledger.olv:ro" "$img" >/dev/null
  if wait_healthy "$cid"; then ok "aggregates-server $img"; else docker logs "$cid" | tail; fail "aggregates-server $img"; return; fi
  hport=$(docker port "$cid" 8443/tcp | head -1 | sed 's/.*://')
  nport=$(docker port "$cid" 7655/tcp | head -1 | sed 's/.*://')
  (umask 077; docker exec "$cid" cat /data/api-key > api-key)
  docker cp "$cid":/data/tls/server.pem server.pem
  run aggregates-codegen-py "$REL/oliviadb" codegen "$A/ledger.olv" --lang python --profile app --out py
  run aggregates-codegen-ts "$REL/oliviadb" codegen "$A/ledger.olv" --lang ts --profile app --out js
  run aggregates-codegen-rs "$REL/oliviadb" codegen "$A/ledger.olv" --lang rust --profile app --sdk "version:=$VERSION" --out rs/ledger-app
  run aggregates-codegen-java "$REL/oliviadb" codegen "$A/ledger.olv" --lang java --profile app --out jv/src/main/java
  # Installs and builds first; each is a check, so a missing tool or package fails here by name.
  run aggregates-py-install sh -c "python3 -m venv pyvenv && pyvenv/bin/pip -q --no-cache-dir install 'oliviadb==$VERSION'"
  if (js_toolchain js && js_unpack js @olivia-db/client && cp "$A/main.ts" "$P/js/tsconfig.json" js/) > js.log 2>&1; then ok aggregates-js-install; else tail -12 js.log; fail "aggregates-js-install ($d/js.log)"; fi
  cp -R "$A/rust/." rs/ && sed -i.bak "s/=VERSION/=$VERSION/" rs/Cargo.toml && rm -f rs/Cargo.toml.bak
  run aggregates-rust-build sh -c "cd rs && cargo build -q"
  cp -R "$A/java/." jv/ && sed -i.bak "s#<smoke.version>.*</smoke.version>#<smoke.version>$VERSION</smoke.version>#" jv/pom.xml && rm -f jv/pom.xml.bak
  run aggregates-java-build sh -c "cd jv && mvn -B -q -Dmaven.repo.local='$M2' compile dependency:build-classpath -Dmdep.outputFile=cp.txt"
  id=A$(date +%s)
  export OLIVIADB_URL="https://localhost:$hport" OLIVIADB_KEY="$(cat api-key)"
  export OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT="$nport" OLIVIADB_CA_FILE="$d/server.pem"
  export SMOKE_ID="$id"
  run aggregates-python env PYTHONPATH="$d/py" pyvenv/bin/python "$A/main.py"
  run aggregates-js-tsc-strict sh -c "cd js && npx tsc -p ."
  run aggregates-js node js/out/main.js
  run aggregates-rust rs/target/debug/aggregates-smoke
  run aggregates-java sh -c "cd jv && java -cp target/classes:\$(cat cp.txt) AggregatesSmoke"
  docker rm -f "$cid" >/dev/null 2>&1
}

# --- migrate: oliviadb migrate with .olv schema steps and a resumable .step data step (0.5.0, #118) ---
step_migrate() {
  since 0.5.0 migrate || return 0
  ensure_rel_bins || { fail "migrate: could not obtain release binaries"; return; }
  local d=$WORK/migrate M=$P/migrate port pid=""
  rm -rf "$d" && mkdir -p "$d/migrations" && cd "$d" || return
  trap '[ -n "${pid:-}" ] && { kill "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; }' EXIT
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
    -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
    -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
  (umask 077; openssl rand -hex 24 > api-key)
  export OLIVIADB_KEY="$(cat api-key)"
  port=$(free_port)
  start_srv() { # schema file
    cat > config.json <<EOF
{"listen": "127.0.0.1:$port", "dir": "store", "schema": "$1",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$("$REL/oliviadb-server" --hash-key - < api-key)", "tenant": "shop", "principal": "svc", "profiles": ["read", "memory"]}]}
EOF
    "$REL/oliviadb-server" --config config.json >> server.log 2>&1 &
    pid=$!
    for _ in $(seq 150); do curl -fsS --cacert server.pem "https://localhost:$port/readyz" >/dev/null 2>&1 && return 0; kill -0 "$pid" 2>/dev/null || return 1; sleep 0.2; done
    return 1
  }
  stop_srv() {
    [ -n "${pid:-}" ] && { kill "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; }
    pid=""
  }
  # 1. Deploy v1 offline, start server, seed four accounts, stop server.
  cp "$M/V001_init.olv" migrations/
  run migrate-v1-offline sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store) && printf '%s\\n' \"\$out\" | grep -qx 'V001_init: applied (schema)'"
  start_srv migrations/V001_init.olv || { tail -12 server.log; fail "migrate-start-v1"; return; }
  run migrate-seed sh -c 'for i in 1 2 3 4; do
    curl -fsS --cacert server.pem -X POST "https://localhost:'"$port"'/v1/aggregates/Account/A00$i" \
      -H "Authorization: Token $OLIVIADB_KEY" -H "content-type: application/json" \
      -d "{\"fields\": {\"balance\": \"$i.50\"}}" > /dev/null || exit 1
  done'
  stop_srv
  # 2. Add v2 schema step, data backfill step, and v3 schema step; apply v2 offline (exits 4 at data step).
  cp "$M/V002_balance_v2.olv" "$M/V003_copy_balance.step" "$M/V004_note.olv" migrations/
  run migrate-v2-dry-run sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store --dry-run); rc=\$?; [ \$rc = 4 ] && printf '%s\n' \"\$out\" | grep -q 'V002_balance_v2: dry run:'"
  run migrate-v2-offline sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store); rc=\$?; [ \$rc = 4 ] && printf '%s\n' \"\$out\" | grep -qx 'V001_init: already applied (schema)' && printf '%s\n' \"\$out\" | grep -qx 'V002_balance_v2: applied (schema)'"
  # Crash/mirror recovery: removing migrations.json still resumes from the store's layout registry.
  rm -f store/migrations.json
  run migrate-schema-resume sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store); rc=\$?; [ \$rc = 4 ] && [ -f store/migrations.json ] && printf '%s\n' \"\$out\" | grep -qx 'V002_balance_v2: already applied (schema)'"
  # 3. Start v2 server; dry run writes nothing; resume data step from a running checkpoint at A002.
  start_srv migrations/V002_balance_v2.olv || { tail -12 server.log; fail "migrate-start-v2"; return; }
  run migrate-data-dry-run sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store --server 'https://localhost:$port' --ca server.pem --dry-run); rc=\$?; [ \$rc = 4 ] && printf '%s\n' \"\$out\" | grep -q 'V003_copy_balance: dry run' && curl -fsS --cacert server.pem 'https://localhost:$port/v1/aggregates/Account/A001' -H \"Authorization: Token \$OLIVIADB_KEY\" | grep -q '\"balance_v2\":\"0.0000\"'"
  # Simulate an interrupted run after page 1 (A001, A002 copied; checkpoint recorded as running at Account/A002).
  local step_hash
  step_hash=$(python3 -I -c 'import hashlib, pathlib; line = pathlib.Path("migrations/V003_copy_balance.step").read_text().strip(); print(hashlib.sha256(line.encode()).hexdigest())')
  for i in 1 2; do
    curl -fsS --cacert server.pem -X PATCH "https://localhost:$port/v1/aggregates/Account/A00$i" \
      -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' \
      -d "{\"fields\": {\"balance_v2\": \"$i.5000\"}}" > /dev/null
  done
  curl -fsS --cacert server.pem -X POST "https://localhost:$port/v1/state/put" \
    -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' \
    -d "{\"namespace\": [\"migrations\"], \"key\": \"V003_copy_balance\", \"value\": {\"status\": \"running\", \"hash\": \"$step_hash\", \"cursor\": \"Account/A002\", \"examined\": 2, \"copied\": 2, \"skipped\": 0}}" > /dev/null
  run migrate-data-resume sh -c "
    '$REL/oliviadb' migrate --dir migrations --store store --server 'https://localhost:$port' --ca server.pem --page 1 --json > res.json 2> res.err
    rc=\$?
    [ \$rc = 4 ] || { cat res.err; exit 1; }
    grep -q 'resuming after Account/A002' res.err || { cat res.err; exit 1; }
    python3 -I -c '
import json, sys
rows = {r[\"step\"]: r for r in json.load(open(\"res.json\"))}
r = rows.get(\"V003_copy_balance\", {})
sys.exit(0 if r.get(\"status\") == \"applied\" and r.get(\"examined\") == 2 and r.get(\"copied\") == 2 else 1)
'"
  run migrate-data-values sh -c 'for i in 1 2 3 4; do
    body=$(curl -fsS --cacert server.pem "https://localhost:'"$port"'/v1/aggregates/Account/A00$i" -H "Authorization: Token $OLIVIADB_KEY")
    printf "%s" "$body" | grep -q "\"balance_v2\":\"$i.5000\"" || { echo "A00$i: $body"; exit 1; }
  done'
  run migrate-data-idempotent sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store --server 'https://localhost:$port' --ca server.pem); rc=\$?; [ \$rc = 4 ] && printf '%s\n' \"\$out\" | grep -q 'V003_copy_balance: already applied'"
  stop_srv
  # 4. Apply trailing v3 schema step offline (exits 0) and confirm idempotent re-run.
  run migrate-v3-offline sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store); rc=\$?; [ \$rc = 0 ] && printf '%s\n' \"\$out\" | grep -qx 'V004_note: applied (schema)'"
  run migrate-all-done sh -c "out=\$('$REL/oliviadb' migrate --dir migrations --store store); rc=\$?; [ \$rc = 0 ] && printf '%s\n' \"\$out\" | grep -qx 'V004_note: already applied (schema)'"
}

# --- springdata: @Version conflict, save-insert DuplicateKey and @ServiceConnection (0.5.0, #113, #119) ---
step_springdata() {
  since 0.5.0 springdata || return 0
  ensure_rel_bins || { fail "springdata: could not obtain release binaries"; return; }
  local jh d=$WORK/springdata img
  jh=$(jdk_home 21) || { fail "springdata: needs a JDK 21 and none was found (set JAVA_HOME)"; return; }
  export JAVA_HOME=$jh PATH="$jh/bin:$PATH"
  img=$(image_ref ghcr.io/oliviadb/oliviadb)
  if [ -n "$LOCAL" ]; then
    docker image inspect "$img" >/dev/null 2>&1 || { fail "springdata: no local image $img (build with local-stage.sh)"; return; }
  fi
  rm -rf "$d" && mkdir -p "$d" && cp -R "$P/springdata/." "$d/" && cd "$d" || return
  run springdata-codegen "$REL/oliviadb" codegen src/test/resources/inventory.olv --lang java --profile app --out src/main/java
  run springdata-test mvn -B -q -Dmaven.repo.local="$M2" test -Doliviadb.version="$VERSION" -Doliviadb.image="$img"
}

# --- upgrade: 0.4.0 image -> new image on one data directory (0.5.0, #154) ------------------
step_upgrade() {
  since 0.5.0 upgrade || return 0
  local d=$WORK/upgrade old_img new_img vol cid port key
  old_img=${OLIVIADB_UPGRADE_FROM:-ghcr.io/oliviadb/oliviadb:0.4.0}
  new_img=$(image_ref ghcr.io/oliviadb/oliviadb)
  if [ -n "$LOCAL" ]; then
    docker image inspect "$new_img" >/dev/null 2>&1 || { fail "upgrade: no local image $new_img (build with local-stage.sh)"; return; }
  fi
  rm -rf "$d" && mkdir -p "$d" && cd "$d" || return
  vol=oliviadb-smoke-upgrade-$$
  cid=oliviadb-smoke-upgrade-$$
  trap "docker rm -f '$cid' >/dev/null 2>&1; docker volume rm '$vol' >/dev/null 2>&1" EXIT
  docker volume create "$vol" >/dev/null
  # 1. Start the 0.4.0 image on the volume, write aggregate + agent memory, verify no FORMAT mark.
  docker run -d --name "$cid" -p 127.0.0.1:0:8443 \
    -e OLIVIADB_DEMO=0 -e OLIVIADB_SQL=0 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
    -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$HERE/bank.olv:/etc/oliviadb/bank.olv:ro" \
    -v "$vol:/data" "$old_img" >/dev/null
  if wait_healthy "$cid"; then ok "upgrade-start-old $old_img"; else docker logs "$cid" | tail; fail "upgrade-start-old $old_img"; return; fi
  port=$(docker port "$cid" 8443/tcp | head -1 | sed 's/.*://')
  (umask 077; docker exec "$cid" cat /data/api-key > api-key)
  docker cp "$cid":/data/tls/server.pem server.pem
  key=$(cat api-key)
  run upgrade-old-write sh -c "
    curl -fsS --cacert server.pem -X POST 'https://localhost:$port/v1/aggregates/Customer/UPG1' \
      -H 'Authorization: Token $key' -H 'content-type: application/json' \
      -d '{\"fields\": {\"name\": \"Grace Hopper\", \"branch\": \"B1\"}}' > /dev/null &&
    curl -fsS --cacert server.pem -X POST 'https://localhost:$port/v1/aggregates/Customer/UPG1/Account/UPG-A' \
      -H 'Authorization: Token $key' -H 'content-type: application/json' \
      -d '{\"fields\": {\"currency\": \"EUR\", \"balance\": \"123.45\", \"status\": \"open\"}}' > /dev/null &&
    curl -fsS --cacert server.pem -X POST 'https://localhost:$port/v1/memory/remember' \
      -H 'Authorization: Token $key' -H 'content-type: application/json' \
      -d '{\"thread\": \"upg-t\", \"step_id\": \"upg-1\", \"text\": \"Upgrade canary from 0.4.0.\", \"facts\": [{\"entity\": \"Canary\", \"attr\": \"origin\", \"value\": \"v040\"}]}' > /dev/null"
  run upgrade-old-no-format docker exec "$cid" test ! -e /data/state/memory/FORMAT
  docker stop -t 15 "$cid" >/dev/null && docker rm "$cid" >/dev/null
  # 2. A plain start of the new image on the volume refuses and leaves it as it was (issue 300); the
  # start that asks for the upgrade takes the backup, raises the level, and the data stays readable.
  docker run -d --name "$cid-plain" -e OLIVIADB_DEMO=0 -e OLIVIADB_SQL=0 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
    -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$HERE/bank.olv:/etc/oliviadb/bank.olv:ro" -v "$vol:/data" "$new_img" >/dev/null
  for _ in $(seq 1 30); do [ "$(docker inspect -f '{{.State.Running}}' "$cid-plain" 2>/dev/null)" = true ] || break; sleep 1; done
  docker logs "$cid-plain" >"$d/plain.log" 2>&1
  if [ "$(docker inspect -f '{{.State.Running}}' "$cid-plain" 2>/dev/null)" = true ]; then
    fail "upgrade-plain-start: the new image started on the old volume without being asked to upgrade it"
  elif grep -q "oliviadb upgrade --server-dir" "$d/plain.log"; then ok "upgrade-plain-start-refused"
  else tail -5 "$d/plain.log"; fail "upgrade-plain-start-refused: the refusal does not name the command"; fi
  docker rm -f "$cid-plain" >/dev/null 2>&1
  docker run -d --name "$cid" -p 127.0.0.1:0:8443 -e OLIVIADB_UPGRADE_FORMAT=1 \
    -e OLIVIADB_DEMO=0 -e OLIVIADB_SQL=0 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
    -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$HERE/bank.olv:/etc/oliviadb/bank.olv:ro" \
    -v "$vol:/data" "$new_img" >/dev/null
  if wait_healthy "$cid"; then ok "upgrade-start-new $new_img"; else docker logs "$cid" | tail; fail "upgrade-start-new $new_img"; return; fi
  port=$(docker port "$cid" 8443/tcp | head -1 | sed 's/.*://')
  if [ -n "$LOCAL" ]; then
    run upgrade-auto-backup sh -c "docker exec '$cid' sh -c 'ls /data/state.pre-*-backup/BACKUP.json && ! test -e /data/state.pre-*-backup/FORMAT' && docker logs '$cid' 2>&1 | grep -q 'pre-.*-backup'"
  else
    run upgrade-auto-backup sh -c "docker exec '$cid' sh -c 'test -f /data/state.pre-$VERSION-backup/BACKUP.json && ! test -e /data/state.pre-$VERSION-backup/FORMAT' && docker logs '$cid' 2>&1 | grep -q 'pre-$VERSION-backup'"
  fi
  run upgrade-format-level-2 sh -c "docker exec '$cid' cat /data/state/memory/FORMAT | python3 -I -c 'import json, sys; m = json.load(sys.stdin); print(m); sys.exit(0 if m.get(\"oliviadb_format\") == 2 else 1)'"
  run upgrade-data-readable sh -c "
    tree=\$(curl -fsS --cacert server.pem 'https://localhost:$port/v1/aggregates/Customer/UPG1?tree=true' -H 'Authorization: Token $key') &&
    echo \"\$tree\" &&
    printf '%s' \"\$tree\" | grep -q 'Grace Hopper' &&
    printf '%s' \"\$tree\" | grep -q '123.45' &&
    rec=\$(curl -fsS --cacert server.pem -X POST 'https://localhost:$port/v1/memory/recall' -H 'Authorization: Token $key' -H 'content-type: application/json' -d '{\"query\": \"Where is Canary from?\", \"budget\": 300}') &&
    echo \"\$rec\" &&
    printf '%s' \"\$rec\" | grep -q 'Upgrade canary from 0.4.0'"
  run upgrade-check-online docker exec "$cid" oliviadb check --server-dir /data/state --online
  docker rm -f "$cid" >/dev/null 2>&1
  docker volume rm "$vol" >/dev/null 2>&1
}

# --- notarize: macOS signing and Apple notarization check (0.5.0, #139) ---------------------
step_notarize() {
  since 0.5.0 notarize || return 0
  if [ "$(uname -s)" != Darwin ]; then
    echo "skip notarize: macOS only (this host is $(uname -s))"
    return 0
  fi
  ensure_rel_bins || { fail "notarize: could not obtain release binaries"; return; }
  local f n
  # Every Mach-O of the archive, as tools/macos/sign-notarize.sh signs them: a valid strict
  # signature, a Developer ID Application authority with the hardened runtime, and (published
  # archive only) Apple's notarization: the code requirement `notarized` (codesign; the check is
  # made with the notary service's ticket, which a bare Mach-O cannot carry stapled:
  # --check-notarization asks the service, without it a never-launched library fails). `spctl`
  # is not the gate: for a command-line tool its verdict is informational (sign-notarize.sh).
  # --check-notarization (man codesign) asks the notary service for the ticket; without it a
  # library that was never launched has no local ticket and fails the requirement.
  n=0
  for f in "$REL"/*; do
    case "$(file -b "$f")" in *Mach-O*) ;; *) continue ;; esac
    n=$((n + 1))
    run "notarize-codesign-$(basename "$f")" codesign --verify --strict --verbose=2 "$f"
    if [ -n "$LOCAL" ]; then continue; fi
    run "notarize-authority-$(basename "$f")" sh -c "codesign -dvv '$f' 2>&1 | grep -q '^Authority=Developer ID Application' && codesign -dvv '$f' 2>&1 | grep -q 'flags=.*runtime'"
    run "notarize-notarized-$(basename "$f")" codesign --verify -R='notarized' --check-notarization "$f"
  done
  [ "$n" -gt 0 ] || fail "notarize: no Mach-O file in $REL"
  [ -z "$LOCAL" ] || echo "skip notarize authority and notarization (local): the release job signs and notarizes the macOS binaries"
}

# --- skills: the README's install command, into a scratch HOME -----------------------------
step_skills() {
  local d=$WORK/skills cmd readme
  rm -rf "$d" && mkdir -p "$d/home" && cd "$d" || return
  if [ -n "$LOCAL" ]; then readme=$(cat "$STAGE/skills/README.md")
  else readme=$(curl -fsSL https://raw.githubusercontent.com/OliviaDB/oliviadb/main/README.md); fi
  cmd=$(printf '%s\n' "$readme" | grep -o 'mkdir -p ~/.claude/skills && curl[^`]*' | head -1)
  [ -n "$cmd" ] || { fail "skills: no install command in the README"; return; }
  # The README names the tag of the release, so that the skills match its server.
  local url=https://github.com/OliviaDB/oliviadb/archive/refs/tags/v$VERSION.tar.gz
  case $cmd in *"$url"*) ;; *) fail "skills: the README's command does not name the archive of v$VERSION"; return ;; esac
  # --local: the command as the README prints it, its archive URL pointing at the staged one.
  [ -z "$LOCAL" ] || cmd=${cmd//"$url"/file://$STAGE/skills/oliviadb-$VERSION.tar.gz}
  run skills-install env HOME="$d/home" bash -euo pipefail -c "$cmd"
  run skills-present sh -c "test -f '$d/home/.claude/skills/oliviadb-develop/SKILL.md' && test -f '$d/home/.claude/skills/oliviadb-migrate/SKILL.md' && test -f '$d/home/.claude/skills/oliviadb-operate/SKILL.md'"
}

# --- site: olivia-db.com, its links and the image its install command names -----------------
step_site() {
  if [ -z "$LOCAL" ]; then run site python3 -I "$HERE/site.py" --version "$VERSION"; return; fi
  # --local: the site's tree as it will be deployed (OLIVIADB_SITE_DIR, its public directory), its
  # links into the docs on the local docs build.
  if [ -z "${OLIVIADB_SITE_DIR:-}" ]; then echo "skip site (local): set OLIVIADB_SITE_DIR to the site's public directory (the tree to deploy)"; return; fi
  run site python3 -I "$HERE/site.py" --base "file:$OLIVIADB_SITE_DIR" --docs-local "$DOCS" --local-images --version "$VERSION"
}

cleanup() {
  trap - EXIT
  cleanup_image
  cleanup_reverse
  [ -n "${DOCS_PID:-}" ] && { kill "$DOCS_PID" 2>/dev/null && wait "$DOCS_PID" 2>/dev/null; }
  rm -rf "$ISO"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
for s in $STEPS; do
  echo "== $s"
  declare -F "step_$s" >/dev/null || { fail "no step $s (steps: $DEFAULT_STEPS)"; continue; }
  # A subshell per step: a step's cd and environment (the server's CA) stay in it.
  ( "step_$s" )
done
cleanup_image
if [ -f "$WORK/.failed" ]; then exit 1; fi
