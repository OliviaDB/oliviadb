#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
# spec/ is a copy of the oliviadb-spec repository at the commit named in spec.pin, whose second
# field is that commit's tree hash. This check fails when the copy's tree differs from the
# recorded tree, and, with oliviadb-spec at hand, when the recorded tree is not the commit's. A
# change to a specification is made in oliviadb-spec first, then copied here with the pin moved:
#   git -C $OLIVIADB_SPEC archive <commit> | tar -x -C spec
#   echo "<commit> $(git -C $OLIVIADB_SPEC rev-parse <commit>^{tree})" > spec.pin
# OLIVIADB_SPEC: a clone of oliviadb-spec (default ../oliviadb-spec beside this repository);
# without one, the pinned commit is fetched from OLIVIADB_SPEC_URL. Where oliviadb-spec cannot be
# read at all (CI of this repository: its GITHUB_TOKEN does not reach another private
# repository), OLIVIADB_SPEC_OFFLINE=1 checks the copy against the recorded tree only and
# says that the commit was not verified; without that variable an unreachable oliviadb-spec fails.
set -eu
cd "$(dirname "$0")/.."
read -r pin tree < spec.pin
[ -n "${tree:-}" ] || { echo "spec.pin must name the commit and its tree hash" >&2; exit 1; }
# The working copy of spec/ (committed or not, untracked files included), hashed with a
# temporary index.
idx=$(mktemp); trap 'rm -f "$idx"' EXIT
GIT_INDEX_FILE=$idx git read-tree --empty
GIT_INDEX_FILE=$idx git add -f spec
mine=$(GIT_INDEX_FILE=$idx git write-tree --prefix=spec/)
if [ "$mine" != "$tree" ]; then
  echo "spec/ differs from oliviadb-spec $pin (tree $mine, pinned $tree)" >&2
  exit 1
fi
spec=${OLIVIADB_SPEC:-../oliviadb-spec}
if [ -d "$spec/.git" ] || git -C "$spec" rev-parse --git-dir >/dev/null 2>&1; then
  git -C "$spec" cat-file -e "$pin^{commit}" 2>/dev/null || git -C "$spec" fetch -q origin "$pin"
  want=$(git -C "$spec" rev-parse "$pin^{tree}")
else
  tmp=$(mktemp -d); trap 'rm -f "$idx"; rm -rf "$tmp"' EXIT
  git -C "$tmp" init -q
  if GIT_TERMINAL_PROMPT=0 git -C "$tmp" fetch -q --depth 1 "${OLIVIADB_SPEC_URL:-https://github.com/OliviaDB/oliviadb-spec}" "$pin" 2>/dev/null; then
    want=$(git -C "$tmp" rev-parse "$pin^{tree}")
  elif [ "${OLIVIADB_SPEC_OFFLINE:-0}" = 1 ]; then
    echo "spec/ is the tree spec.pin records ($tree); oliviadb-spec not reachable, so that this is commit $pin was NOT verified here"
    exit 0
  else
    echo "oliviadb-spec not reachable to verify commit $pin (OLIVIADB_SPEC, OLIVIADB_SPEC_URL; OLIVIADB_SPEC_OFFLINE=1 checks the recorded tree only)" >&2
    exit 1
  fi
fi
if [ "$want" != "$tree" ]; then
  echo "spec.pin records tree $tree, but oliviadb-spec $pin has tree $want" >&2
  exit 1
fi
echo "spec/ is oliviadb-spec $pin"
