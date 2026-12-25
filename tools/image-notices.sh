#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The licence texts are in the image as shipped (read from its unpacked file system, nothing
# of the image is run): tools/image-notices.sh IMAGE
set -eu
IMAGE=$1
T=$(mktemp -d)
ID=$(docker create "$IMAGE" /none)
trap 'docker rm -f "$ID" >/dev/null; rm -rf "$T"' EXIT
docker export "$ID" | tar -t > "$T/files"
DIR=usr/share/doc/oliviadb
if grep -q '^licenses/LICENSE$' "$T/files"; then DIR=licenses; fi
need() { grep -qx "$1" "$T/files" || { echo "FAIL: the image has no /$1" >&2; exit 1; }; }
for f in LICENSE NOTICE THIRD_PARTY.md THIRD_PARTY_LICENSES.txt COPYRIGHT-rust-std.html SOURCES.txt; do need "$DIR/$f"; done
# Programs copied from Debian into an image without its package manager keep their copyright files.
if grep -qx 'usr/bin/tini' "$T/files"; then
  if [ "$DIR" = licenses ]; then need licenses/tini.copyright; else need usr/share/doc/tini/copyright; fi
fi
for p in dash coreutils sed; do
  if grep -qx "usr/bin/$p" "$T/files" || { [ "$p" = coreutils ] && grep -qx 'usr/bin/cat' "$T/files"; }; then
    if [ "$DIR" = licenses ]; then
      # An RPM image (UBI): its packages keep their licence texts under /usr/share/licenses.
      case "$p" in coreutils) need usr/share/licenses/coreutils-single/COPYING ;; *) need "usr/share/licenses/$p/COPYING" ;; esac
    else
      need "usr/share/doc/$p/copyright"
    fi
  fi
done
echo "ok   licence texts in /$DIR"
