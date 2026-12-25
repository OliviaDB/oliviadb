#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Tests of tools/release-ci-green.sh on a repository of its own, with a `gh` that answers from files.
set -euo pipefail
script=$(cd "$(dirname "$0")" && pwd)/release-ci-green.sh
# What is published is what the run's own tag names: no workflow checks out a ref typed at dispatch.
if grep -nE '^ *ref:.*inputs\.' "$(dirname "$script")"/../.github/workflows/*.yml; then
  echo "FAILED: a workflow checks out a ref given at dispatch"; exit 1
fi
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir "$T/bin" "$T/runs" "$T/repo"
cat > "$T/bin/gh" <<'GH'
#!/usr/bin/env bash
if [ "$1" = api ]; then # repos/o/r/compare/main...SHA --jq .status
  cat "$RUNS/compare-${2##*...}" 2>/dev/null || echo behind; exit
fi
while [ $# -gt 0 ]; do [ "$1" = --commit ] && c=$2; shift; done
cat "$RUNS/$c" 2>/dev/null || true
GH
chmod +x "$T/bin/gh"
export PATH="$T/bin:$PATH" RUNS="$T/runs" GITHUB_REPOSITORY=o/r CI_GREEN_TRIES=2 CI_GREEN_SLEEP=0
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.org GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.org
cd "$T/repo"
git init -q -b main
commit() { for f in "$@"; do echo "$RANDOM$RANDOM" >> "$f"; git add "$f"; done; git -c commit.gpgsign=false commit -q -m c; git rev-parse HEAD; }
failures=0
expect() { # name, wanted status, wanted text, commit
  local out rc=0
  out=$(bash "$script" "$4" 2>&1) || rc=$?
  if [ "$rc" != "$2" ] || ! grep -q -- "$3" <<<"$out"; then echo "FAILED $1: rc $rc: $out"; failures=1; else echo "ok $1"; fi
}
base=$(commit CHANGELOG.md code)
echo "completed success" > "$RUNS/$base"
notes=$(commit CHANGELOG.md)
expect "notes only: the parent's run" 0 "run of the parent" "$notes"
both=$(git checkout -q -B t "$base"; commit CHANGELOG.md code)
expect "another file changed too: refused" 1 "no successful ci run" "$both"
other=$(git checkout -q -B t "$base"; commit code)
expect "another file only: refused" 1 "no successful ci run" "$other"
echo "completed success" > "$RUNS/$both"
expect "a run of its own" 0 "itself" "$both"
git checkout -q -B t "$base"; commit side >/dev/null; side=$(git rev-parse HEAD); echo "completed success" > "$RUNS/$side"
git checkout -q -B m "$base"; git -c commit.gpgsign=false merge -q --no-ff --no-commit "$side"; merged=$(commit CHANGELOG.md)
expect "two parents: refused" 1 "no successful ci run" "$merged"
red=$(git checkout -q -B t "$base"; commit code)
echo "completed failure" > "$RUNS/$red"
after=$(commit CHANGELOG.md)
expect "parent's run failed: refused" 1 "no successful ci run" "$after"
echo "in_progress " > "$RUNS/$red"
expect "parent's run not finished: refused" 1 "no successful ci run" "$after"
# A green run of another branch is not enough: the tagged commit is on main.
for s in ahead diverged; do
  echo "$s" > "$RUNS/compare-$both"
  expect "a green commit that is $s of main: refused" 1 "not on main" "$both"
done
echo identical > "$RUNS/compare-$both"
expect "the head of main" 0 "itself" "$both"
exit $failures
