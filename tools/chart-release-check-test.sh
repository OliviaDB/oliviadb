#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Tests tools/chart-release-check.sh: accepts matching Chart.yaml version/appVersion,
# packages cleanly without leaving artefacts behind (or into --out), and fails on a wrong
# tag, wrong version, wrong appVersion, or missing Chart.yaml.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRIPT="$ROOT/tools/chart-release-check.sh"
CHART="$ROOT/deploy/helm/oliviadb"
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT INT TERM

fail() { echo "chart-release-check-test: FAIL: $*" >&2; exit 1; }

[ -x "$SCRIPT" ] || fail "missing executable $SCRIPT"

CUR=$(awk '
  /^\[workspace\.package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version[[:space:]]*=[[:space:]]*"/ {
    sub(/^version[[:space:]]*=[[:space:]]*"/, "")
    sub(/".*$/, "")
    print
    exit
  }
' "$ROOT/Cargo.toml")
[ -n "$CUR" ] || fail "could not read workspace version from Cargo.toml"

# 1. Default invocation (version from Cargo.toml, dry-run package leaves no .tgz in tree).
sh "$SCRIPT" >"$W/ok1.out" 2>&1 || fail "default run failed: $(cat "$W/ok1.out")"
[ ! -e "$ROOT/oliviadb-$CUR.tgz" ] || fail "dry-run left $ROOT/oliviadb-$CUR.tgz behind"
[ ! -e "$CHART/oliviadb-$CUR.tgz" ] || fail "dry-run left $CHART/oliviadb-$CUR.tgz behind"

# 2. Explicit tag with leading v and --out DIR produces the tarball in DIR.
sh "$SCRIPT" --out "$W/dist" "v$CUR" >"$W/ok2.out" 2>&1 || fail "tag v$CUR failed: $(cat "$W/ok2.out")"
[ -s "$W/dist/oliviadb-$CUR.tgz" ] || fail "--out did not produce oliviadb-$CUR.tgz"

# 3. Wrong tag must fail and say why.
if sh "$SCRIPT" "v99.99.99" >"$W/bad_tag.out" 2>&1; then
  fail "wrong tag v99.99.99 must fail"
fi
grep -q "99.99.99" "$W/bad_tag.out" || fail "wrong tag error did not name expected version: $(cat "$W/bad_tag.out")"

# 4. Chart with mismatched version (appVersion right, version wrong) must fail.
cp -R "$CHART" "$W/bad_ver"
sed -e "s/^version:.*/version: 0.0.1/" "$CHART/Chart.yaml" > "$W/bad_ver/Chart.yaml"
if sh "$SCRIPT" "v$CUR" "$W/bad_ver" >"$W/bad_ver.out" 2>&1; then
  fail "wrong Chart.yaml version must fail"
fi
grep -q "version is '0.0.1'" "$W/bad_ver.out" || fail "wrong version message missing detail: $(cat "$W/bad_ver.out")"

# 5. Chart with mismatched appVersion (version right, appVersion wrong) must fail.
cp -R "$CHART" "$W/bad_app"
sed -e 's/^appVersion:.*/appVersion: "0.0.1"/' "$CHART/Chart.yaml" > "$W/bad_app/Chart.yaml"
if sh "$SCRIPT" "v$CUR" "$W/bad_app" >"$W/bad_app.out" 2>&1; then
  fail "wrong Chart.yaml appVersion must fail"
fi
grep -q "appVersion is '0.0.1'" "$W/bad_app.out" || fail "wrong appVersion message missing detail: $(cat "$W/bad_app.out")"

# 6. Missing Chart.yaml must fail.
mkdir -p "$W/empty"
if sh "$SCRIPT" "v$CUR" "$W/empty" >"$W/empty.out" 2>&1; then
  fail "missing Chart.yaml must fail"
fi

echo "chart-release-check-test: ok"
