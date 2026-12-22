#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Renders the README banner: sh tools/readme-hero/render.sh
# Needs Python 3, Google Chrome (or CHROME=...), ImageMagick and the network (web fonts).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
chrome=${CHROME:-"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"}
out=$here/../../docs/assets/readme/hero.png
tmp=$(mktemp -d)
python3 "$here/gen.py" "$tmp/hero.html"
"$chrome" --headless=new --disable-gpu --hide-scrollbars --allow-file-access-from-files \
  --force-device-scale-factor=2 --window-size=1280,440 --default-background-color=00000000 \
  --virtual-time-budget=10000 --user-data-dir="$tmp/profile" \
  --screenshot="$tmp/hero.png" "file://$tmp/hero.html" 2>/dev/null
magick "$tmp/hero.png" -strip -define png:compression-level=9 "$out"
rm -rf "$tmp"
ls -l "$out"
