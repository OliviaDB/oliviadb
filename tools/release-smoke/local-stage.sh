#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Builds, from local checkouts, what the release jobs would publish, in the layout
# `smoke.sh --local STAGE` reads (README.md here). Nothing is published and no registry is
# written to; third-party dependencies are still fetched from their registries by the builds.
#
# usage: local-stage.sh VERSION STAGE [--core DIR] [--java DIR] [--python DIR] [--js DIR]
#                       [--rust DIR] [--only PART[,PART...]]
#   --core DIR   the core checkout (default: the one this script is in); it must already be at
#                VERSION (workspace version, docs): the release archive's `oliviadb-lsp
#                --version` and the Get started page name it.
#   --java, --python, --js, --rust   the client checkouts at their release branch (default:
#                ../oliviadb-<lang> next to the core, else the part is skipped and the smoke
#                steps that need it fail loudly).
#   --only       build only these parts: release image docs skills pypi npm crates maven
# STAGE gets:
#   release/oliviadb-vV-TARGET.tar.gz + SHA256SUMS   as release.yml's Package and Checksums
#                steps make them (this host's archive only; no signature, no SBOM)
#   (image)      the local image oliviadb:local-V, built from docker/Dockerfile
#   docs-site/   mkdocs build --strict of the core's docs
#   skills/oliviadb-VERSION.tar.gz, skills/README.md   what the README's install command fetches
#   pypi/        wheels and sdists (oliviadb, oliviadb-dli with this host's library, adapters)
#   npm/         npm pack of the workspaces
#   crates/      cargo package of oliviadb-derive (0.5.0), oliviadb and oliviadb-dli, each unpacked to NAME-V/
#   m2/          a Maven repository: mvn install of every published module (with the release
#                profile, unsigned) and the third-party artifacts they needed
set -euo pipefail
VERSION=${1:?usage: local-stage.sh VERSION STAGE [options]}
STAGE=${2:?usage: local-stage.sh VERSION STAGE [options]}
shift 2
HERE=$(cd "$(dirname "$0")" && pwd)
CORE=$(cd "$HERE/../.." && pwd)
JAVA= PY= JS= RUST= ONLY=
while [ $# -gt 0 ]; do
  case $1 in
    --core) CORE=$(cd "$2" && pwd) ;;
    --java) JAVA=$(cd "$2" && pwd) ;;
    --python) PY=$(cd "$2" && pwd) ;;
    --js) JS=$(cd "$2" && pwd) ;;
    --rust) RUST=$(cd "$2" && pwd) ;;
    --only) ONLY=$2 ;;
    *) echo "local-stage: unknown option $1" >&2; exit 2 ;;
  esac
  shift 2
done
for pair in "JAVA:java" "PY:python" "JS:js" "RUST:rust"; do
  var=${pair%%:*}; lang=${pair#*:}
  if [ -z "${!var}" ]; then
    if [ -d "$CORE/../oliviadb-$lang" ]; then
      printf -v "$var" '%s' "$(cd "$CORE/../oliviadb-$lang" && pwd)"
    else
      for cand in "$CORE"/../*-"$lang"; do
        if [ -d "$cand/.git" ] || [ -f "$cand/.git" ]; then
          printf -v "$var" '%s' "$(cd "$cand" && pwd)"
          break
        fi
      done
    fi
  fi
done
mkdir -p "$STAGE"
STAGE=$(cd "$STAGE" && pwd)
TAG=v$VERSION
want() { [ -z "$ONLY" ] || case ",$ONLY," in *",$1,"*) true ;; *) false ;; esac; }
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) TARGET=aarch64-apple-darwin; PLAT=macos-aarch64; EXT=dylib ;;
  Darwin-x86_64) TARGET=x86_64-apple-darwin; PLAT=macos-x86_64; EXT=dylib ;;
  Linux-x86_64) TARGET=x86_64-unknown-linux-gnu; PLAT=linux-x86_64; EXT=so ;;
  Linux-aarch64) TARGET=aarch64-unknown-linux-gnu; PLAT=linux-aarch64; EXT=so ;;
  *) echo "unknown host" >&2; exit 2 ;;
esac
say() { echo "== local-stage: $*"; }
need() { [ -n "$2" ] || { echo "local-stage: no checkout for $1 (give --$1)" >&2; exit 2; }; }
TDIR=${CARGO_TARGET_DIR:-$CORE/target}

have=$(sed -n 's/^version = "\(.*\)"/\1/p' "$CORE/Cargo.toml" | head -1)
[ "$have" = "$VERSION" ] || { echo "local-stage: the core's workspace version is $have, not $VERSION" >&2; exit 2; }

if want release || want pypi || want maven; then
  say "core binaries (release.yml, binaries job, this host)"
  (cd "$CORE" && cargo build --release --locked -p oliviadb-ops -p oliviadb-server -p oliviadb-sql -p oliviadb-lsp -p oliviadb-mcp -p oliviadb-dlipp -p oliviadb-dlirun -p oliviadb-dli-lib -p oliviadb-dli-region -p oliviadb-dli-jni -p oliviadb-embedded-ffi -p oliviadb-embedded-jni -p oliviadb-embedded-node -p oliviadb-dli-node)
fi

if want release; then
  say "release archive"
  rm -rf "$STAGE/release" && mkdir -p "$STAGE/release/pkg"
  name=oliviadb-$TAG-$TARGET
  d=$STAGE/release/pkg/$name
  mkdir -p "$d"
  for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-lsp oliviadb-mcp oliviadb-dlipp oliviadb-cobc oliviadb-dlirun; do cp "$TDIR/release/$f" "$d/"; done
  for f in liboliviadb_dli.so liboliviadb_dli.dylib liboliviadb_dli.a liboliviadb_dli_region.a liboliviadb_dli_jni.so liboliviadb_dli_jni.dylib \
    liboliviadb_embedded_ffi.so liboliviadb_embedded_ffi.dylib liboliviadb_embedded_jni.so liboliviadb_embedded_jni.dylib \
    liboliviadb_embedded_node.so liboliviadb_embedded_node.dylib liboliviadb_dli_node.so liboliviadb_dli_node.dylib; do
    [ -f "$TDIR/release/$f" ] && cp "$TDIR/release/$f" "$d/"
  done
  # A native macOS link leaves the build path in this one (release.yml's cross build sets it too).
  if [ "$EXT" = dylib ]; then install_name_tool -id @rpath/liboliviadb_embedded_ffi.dylib "$d/liboliviadb_embedded_ffi.dylib"; fi
  cp "$CORE/open/crates/oliviadb-dli-ffi/include/oliviadb_dli.h" "$CORE/open/crates/oliviadb-embedded-ffi/include/oliviadb_embedded.h" "$CORE/LICENSE" "$CORE/LICENSE.md" "$CORE/NOTICE" "$CORE/THIRD_PARTY.md" "$CORE/README.md" "$d/"
  for f in "$d"/*.dylib; do
    [ -f "$f" ] && { otool -D "$f" | tail -1 | grep -qx "@rpath/$(basename "$f")" || { echo "local-stage: $f is not relocatable" >&2; exit 1; }; }
  done
  tar -C "$STAGE/release/pkg" -czf "$STAGE/release/$name.tar.gz" "$name"
  (cd "$STAGE/release" && shasum -a 256 "./$name.tar.gz" > SHA256SUMS)
  rm -rf "$STAGE/release/pkg"
fi

if want image; then
  say "image oliviadb:local-$VERSION"
  rev=$(git -C "$CORE" rev-parse --short HEAD)$(git -C "$CORE" diff --quiet HEAD || echo -dirty)
  docker build -f "$CORE/docker/Dockerfile" -t "oliviadb:local-$VERSION" \
    --build-arg OLIVIADB_REVISION="$rev" --build-arg OLIVIADB_VERSION="$TAG" "$CORE"
fi

if want docs; then
  say "docs (mkdocs build --strict)"
  mk=${MKDOCS:-mkdocs}
  rm -rf "$STAGE/docs-site"
  (cd "$CORE" && "$mk" build --strict -d "$STAGE/docs-site")
fi

if want skills; then
  say "skills archive (what the README's install command downloads)"
  rm -rf "$STAGE/skills" && mkdir -p "$STAGE/skills"
  git -C "$CORE" archive --format=tar.gz --prefix="oliviadb-$VERSION/" -o "$STAGE/skills/oliviadb-$VERSION.tar.gz" HEAD skills
  cp "$CORE/README.md" "$STAGE/skills/README.md"
fi

if want pypi; then
  need python "$PY"
  say "wheels"
  rm -rf "$STAGE/pypi" && mkdir -p "$STAGE/pypi"
  for d in oliviadb-client adapters/agent-framework adapters/crewai adapters/google-adk \
           adapters/langchain adapters/langgraph adapters/llamaindex adapters/openai-agents adapters/pydantic-ai \
           adapters/haystack adapters/strands adapters/claude-agent-sdk adapters/agno adapters/ag2 adapters/mem0 \
           adapters/memori; do
    got=$(sed -n 's/^version = "\(.*\)"/\1/p' "$PY/$d/pyproject.toml")
    [ "$got" = "$VERSION" ] || { echo "local-stage: $PY/$d/pyproject.toml has version $got" >&2; exit 2; }
    (cd "$PY" && uv build --out-dir "$STAGE/pypi" "$d")
  done
  (cd "$PY" && python3 tools/dli_wheels.py --local "$TDIR/release/liboliviadb_dli.$EXT" "$STAGE/pypi")
  (cd "$PY" && python3 tools/embedded_wheels.py --local "$TDIR/release/liboliviadb_embedded_ffi.$EXT" "$STAGE/pypi")
fi

if want npm; then
  need js "$JS"
  say "npm tarballs"
  rm -rf "$STAGE/npm" && mkdir -p "$STAGE/npm"
  (cd "$JS" && npm ci --no-audit --no-fund --silent && npm pack --workspaces --pack-destination "$STAGE/npm")
fi

if want crates; then
  need rust "$RUST"
  say "crates (cargo package)"
  rm -rf "$STAGE/crates" && mkdir -p "$STAGE/crates"
  # oliviadb-derive (0.5.0) first: oliviadb depends on it.
  crates="oliviadb oliviadb-dli"
  [ -d "$RUST/oliviadb-derive" ] && crates="oliviadb-derive $crates"
  (cd "$RUST" && cargo package --locked $(for c in $crates; do printf ' -p %s' "$c"; done) --target-dir "$STAGE/crates/target")
  for c in $crates; do
    tar -xzf "$STAGE/crates/target/package/$c-$VERSION.crate" -C "$STAGE/crates"
  done
  rm -rf "$STAGE/crates/target"
fi

if want maven; then
  need java "$JAVA"
  say "Maven repository (mvn install, release profile, unsigned)"
  rm -rf "$STAGE/m2" && mkdir -p "$STAGE/m2"
  nat=$JAVA/dli/oliviadb-dli/natives
  rm -rf "$nat" && mkdir -p "$nat/$PLAT"
  cp "$TDIR/release/liboliviadb_dli_jni.$EXT" "$nat/$PLAT/"
  enat=$JAVA/oliviadb-embedded/natives
  rm -rf "$enat" && mkdir -p "$enat/$PLAT"
  cp "$TDIR/release/liboliviadb_embedded_jni.$EXT" "$enat/$PLAT/"
  # The release job's modules; oliviadb-sql-jdbc-test is tests only and not published.
  # The build pins a JDK 21 (the java checkout's tools/jdk21.sh finds one).
  (cd "$JAVA" && . tools/jdk21.sh && mvn -B -q -Dmaven.repo.local="$STAGE/m2" -P release -Dgpg.skip -DskipTests install)
  rm -rf "$nat" "$enat"
fi
say "done: $STAGE"
