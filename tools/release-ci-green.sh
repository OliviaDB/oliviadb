#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# A release is built only from a commit of main whose CI is green (OliviaDB/oliviadb#970):
#   tools/release-ci-green.sh COMMIT      (in a checkout that has COMMIT and its parent)
# One exception: the final release notes are committed after the pull request is green. A commit
# with exactly one parent that changes CHANGELOG.md and nothing else, as git computes it, is covered
# by the parent's run if that run has finished with success. In every other case the commit needs a
# run of its own. GITHUB_REPOSITORY and GH_TOKEN as `gh` wants them; CI_GREEN_TRIES tries,
# CI_GREEN_SLEEP seconds apart (180 and 60: three hours).
set -euo pipefail
sha=$(git rev-parse --verify "$1^{commit}")
runs() {
  gh run list --repo "$GITHUB_REPOSITORY" --workflow ci.yml --commit "$1" \
    --limit 20 --json status,conclusion --jq '.[] | "\(.status) \(.conclusion)"'
}

# The commit is on main: main is ahead of it or at it (GitHub REST, "Compare two commits":
# status ahead, behind, identical or diverged, of the head against the base).
on=$(gh api "repos/$GITHUB_REPOSITORY/compare/main...$sha" --jq .status)
case "$on" in
identical | behind) ;;
*)
  echo "::error::$sha is not on main (compared with main: $on)"
  exit 1
  ;;
esac

read -r -a line <<<"$(git rev-list --parents -n 1 "$sha")"
if [ "${#line[@]}" = 2 ]; then
  parent=${line[1]}
  changed=$(git diff --name-only --no-renames "$parent" "$sha")
  if [ "$changed" = CHANGELOG.md ] && grep -qx 'completed success' <<<"$(runs "$parent" || true)"; then
    echo "ci-green: used the run of the parent $parent ($sha changes CHANGELOG.md only)"
    exit 0
  fi
fi

for _ in $(seq "${CI_GREEN_TRIES:-180}"); do
  own=$(runs "$sha" || true)
  if grep -qx 'completed success' <<<"$own"; then
    echo "ci-green: used the run of the commit $sha itself"
    exit 0
  fi
  if [ -n "$own" ] && ! grep -qv '^completed ' <<<"$own"; then
    echo "::error::no ci run of $sha succeeded: $own"
    exit 1
  fi
  sleep "${CI_GREEN_SLEEP:-60}"
done
echo "::error::no successful ci run of $sha"
exit 1
