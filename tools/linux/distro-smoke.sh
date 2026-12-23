#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# A Linux release archive on the oldest distributions still supported (OliviaDB/oliviadb#943): every
# program and library of it resolves its symbols there (the loader's own answer, `ldd -r` without the
# Node.js addon's symbols), and the programs start.
# usage: distro-smoke.sh ARCHIVE.tar.gz     (needs Docker; the archive is of the host's architecture)
set -eu
ARCHIVE=${1:?usage: distro-smoke.sh ARCHIVE}
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
tar -xzf "$ARCHIVE" -C "$T" --strip-components=1
chmod 755 "$T"
for image in rockylinux/rockylinux:9 ubuntu:22.04 debian:12-slim amazonlinux:2023; do
  echo "== $image"
  docker run --rm -v "$T:/x:ro" "$image" sh -ec '
    cd /x
    for f in oliviadb* liboliviadb*.so; do
      [ -f "$f" ] || continue
      case "$f" in *.h) continue ;; esac
      out=$(ldd "./$f" 2>&1) || { echo "FAIL $f: $out"; exit 1; }
      case "$out" in *"not found"*) echo "FAIL $f: $out"; exit 1 ;; esac
    done
    ./oliviadb --version
    ./oliviadb-server --version
    ./oliviadb-mcp --version
    ./oliviadb-lsp --version
  '
done
