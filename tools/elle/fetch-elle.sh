#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Download elle-cli (github.com/ligurio/elle-cli, Eclipse Public License 1.0; not vendored) at
# its pinned release into $ELLE_DIR (default ~/.cache/oliviadb-elle) and verify the archive's
# SHA-256 before unpacking. Prints the path of the jar.
set -eu
VERSION=0.1.11
SHA256=9d3c72eaf3ccc4d0c7dc1da710264dee01f03af58c9fa177fec3f78ff5af1779
DEST="${ELLE_DIR:-$HOME/.cache/oliviadb-elle}/$VERSION"
JAR="$DEST/target/elle-cli-$VERSION-standalone.jar"
if [ ! -f "$JAR" ]; then
  mkdir -p "$DEST"
  zip="$DEST/elle-cli-bin-$VERSION.zip"
  curl -fsSL -o "$zip" "https://github.com/ligurio/elle-cli/releases/download/$VERSION/elle-cli-bin-$VERSION.zip"
  got=$( (sha256sum "$zip" 2>/dev/null || shasum -a 256 "$zip") | cut -d' ' -f1)
  if [ "$got" != "$SHA256" ]; then
    rm -f "$zip"
    echo "fetch-elle: elle-cli-bin-$VERSION.zip has SHA-256 $got, pinned $SHA256" >&2
    exit 1
  fi
  (cd "$DEST" && unzip -oq "$zip" "target/elle-cli-$VERSION-standalone.jar")
fi
echo "$JAR"
