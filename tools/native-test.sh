#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Build the native image (docker/native.Dockerfile) and check what it holds from outside:
# every file the other repositories' CI copies is there, the programs start (usage, version,
# a SCRAM verifier) in a plain Debian container (no Rust toolchain), the libraries' dynamic
# dependencies resolve, the C library exports the DL/I entry points of oliviadb_dli.h and
# the JNI library the native methods of com.oliviadb.dli.jni.Native.
#
#   tools/native-test.sh            # build, then test
#   OLIVIADB_NATIVE_IMAGE=name tools/native-test.sh --no-build
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE="${OLIVIADB_NATIVE_IMAGE:-oliviadb-native:test}"
RUNTIME="${OLIVIADB_NATIVE_RUNTIME:-debian:trixie-slim}"
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok   $*"; }
if [ "${1:-}" != "--no-build" ]; then
  docker build -q -f "$ROOT/docker/native.Dockerfile" -t "$IMAGE" "$ROOT" >/dev/null
  ok "image $IMAGE built"
fi
OUT=$(mktemp -d); trap 'rm -rf "$OUT"' EXIT
id=$(docker create "$IMAGE" /none)
docker cp "$id:/oliviadb" "$OUT/oliviadb"
docker rm "$id" >/dev/null
for f in bin/oliviadb bin/oliviadb-lsp bin/oliviadb-sql-server lib/liboliviadb_dli.so lib/liboliviadb_dli_jni.so lib/liboliviadb_embedded_ffi.so lib/liboliviadb_embedded_jni.so lib/liboliviadb_embedded_node.so lib/liboliviadb_dli_node.so include/oliviadb_dli.h include/oliviadb_embedded.h LICENSE LICENSE.md NOTICE; do
  [ -s "$OUT/oliviadb/$f" ] || fail "$f missing"
done
ok "every file present"
# A plain Debian container with binutils for nm and ldd's view of the libraries.
docker run --rm -v "$OUT/oliviadb:/oliviadb:ro" "$RUNTIME" sh -c '
  set -e
  /oliviadb/bin/oliviadb 2>&1 | grep -q "oliviadb schema"
  /oliviadb/bin/oliviadb-lsp --version
  echo probe | /oliviadb/bin/oliviadb-sql-server --scram | grep -q "^SCRAM-SHA-256"
  for l in /oliviadb/lib/*.so /oliviadb/bin/*; do
    if ldd "$l" | grep -q "not found"; then echo "unresolved: $l"; ldd "$l"; exit 1; fi
  done
' || fail "programs or libraries do not load in $RUNTIME"
ok "programs start, libraries resolve in $RUNTIME"
syms=$(docker run --rm -v "$OUT/oliviadb:/oliviadb:ro" -e DEBIAN_FRONTEND=noninteractive "$RUNTIME" sh -c 'apt-get -qq update >/dev/null && apt-get -qq install -y binutils >/dev/null 2>&1 && nm -D --defined-only /oliviadb/lib/liboliviadb_dli.so; echo ==; nm -D --defined-only /oliviadb/lib/liboliviadb_dli_jni.so')
for s in CBLTDLI AIBTDLI PLITDLI oliviadb_abi_version; do
  printf '%s\n' "$syms" | sed '/^==$/q' | grep -q " T $s\$" || fail "liboliviadb_dli.so does not export $s"
done
printf '%s\n' "$syms" | sed '1,/^==$/d' | grep -q " T Java_com_oliviadb_dli_jni_Native_abiVersion\$" \
  || fail "liboliviadb_dli_jni.so does not export the native methods of com.oliviadb.dli.jni.Native"
esym=$(docker run --rm -v "$OUT/oliviadb:/oliviadb:ro" -e DEBIAN_FRONTEND=noninteractive "$RUNTIME" sh -c 'apt-get -qq update >/dev/null && apt-get -qq install -y binutils >/dev/null 2>&1 && for l in ffi jni node; do echo "== $l"; nm -D --defined-only /oliviadb/lib/liboliviadb_embedded_$l.so; done; echo "== dli-node"; nm -D --defined-only /oliviadb/lib/liboliviadb_dli_node.so')
printf '%s\n' "$esym" | grep -q " T oliviadb_embedded_request\$" || fail "liboliviadb_embedded_ffi.so does not export oliviadb_embedded_request"
printf '%s\n' "$esym" | grep -q " T Java_com_oliviadb_embedded_Native_request\$" || fail "liboliviadb_embedded_jni.so does not export the native methods of com.oliviadb.embedded.Native"
printf '%s\n' "$esym" | grep -q " T napi_register_module_v1\$" || fail "liboliviadb_embedded_node.so does not export napi_register_module_v1"
printf '%s\n' "$esym" | sed '1,/^== dli-node$/d' | grep -q " T napi_register_module_v1\$" || fail "liboliviadb_dli_node.so does not export napi_register_module_v1"
ok "the C ABI's entry points and the JNI native methods exported"
echo "native-test: all checks passed"
