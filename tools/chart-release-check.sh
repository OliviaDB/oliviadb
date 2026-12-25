#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Checks that deploy/helm/oliviadb/Chart.yaml has version and appVersion equal to the expected
# release version (argument VERSION_OR_TAG, stripping any leading 'v', or Cargo.toml's workspace
# version when omitted), lints the chart, and packages it (dry run into a temporary directory
# unless --out DIR is given).
#
#   tools/chart-release-check.sh [--out DIR] [VERSION_OR_TAG [CHART_DIR]]
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT_DIR=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out)
      [ $# -ge 2 ] || { echo "chart-release-check: --out requires a directory" >&2; exit 2; }
      OUT_DIR=$2
      shift 2
      ;;
    --)
      shift
      break
      ;;
    -*)
      echo "usage: $0 [--out DIR] [VERSION_OR_TAG [CHART_DIR]]" >&2
      exit 2
      ;;
    *)
      break
      ;;
  esac
done

[ $# -le 2 ] || { echo "usage: $0 [--out DIR] [VERSION_OR_TAG [CHART_DIR]]" >&2; exit 2; }

if [ $# -ge 1 ] && [ -n "$1" ]; then
  EXPECTED=${1#v}
else
  EXPECTED=$(awk '
    /^\[workspace\.package\]/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^version[[:space:]]*=[[:space:]]*"/ {
      sub(/^version[[:space:]]*=[[:space:]]*"/, "")
      sub(/".*$/, "")
      print
      exit
    }
  ' "$ROOT/Cargo.toml")
fi

[ -n "$EXPECTED" ] || { echo "chart-release-check: could not determine expected version" >&2; exit 1; }

CHART_DIR=${2:-$ROOT/deploy/helm/oliviadb}
CHART_YAML="$CHART_DIR/Chart.yaml"
[ -f "$CHART_YAML" ] || { echo "chart-release-check: missing $CHART_YAML" >&2; exit 1; }

read_yaml_scalar() {
  key=$1
  awk -v k="$key" '
    $0 ~ "^" k ":[[:space:]]*" {
      sub(/\r$/, "")
      sub("^" k ":[[:space:]]*", "")
      if (substr($0, 1, 1) == "\"") {
        sub(/^"/, "")
        sub(/".*$/, "")
      } else if (substr($0, 1, 1) == "\047") {
        sub(/^\047/, "")
        sub(/\047.*$/, "")
      } else {
        sub(/[[:space:]]*#.*$/, "")
        sub(/[[:space:]]+$/, "")
      }
      print
      exit
    }
  ' "$CHART_YAML"
}

CHART_NAME=$(read_yaml_scalar name)
CHART_VERSION=$(read_yaml_scalar version)
CHART_APP_VERSION=$(read_yaml_scalar appVersion)

[ -n "$CHART_NAME" ] || { echo "chart-release-check: name is missing in $CHART_YAML" >&2; exit 1; }
[ -n "$CHART_VERSION" ] || { echo "chart-release-check: version is missing in $CHART_YAML" >&2; exit 1; }
[ -n "$CHART_APP_VERSION" ] || { echo "chart-release-check: appVersion is missing in $CHART_YAML" >&2; exit 1; }

BAD=0
if [ "$CHART_VERSION" != "$EXPECTED" ]; then
  echo "chart-release-check: $CHART_YAML version is '$CHART_VERSION', expected '$EXPECTED'" >&2
  BAD=1
fi
if [ "$CHART_APP_VERSION" != "$EXPECTED" ]; then
  echo "chart-release-check: $CHART_YAML appVersion is '$CHART_APP_VERSION', expected '$EXPECTED'" >&2
  BAD=1
fi
[ "$BAD" -eq 0 ] || exit 1

command -v helm >/dev/null 2>&1 || { echo "chart-release-check: helm not found" >&2; exit 1; }

if [ -n "$OUT_DIR" ]; then
  mkdir -p "$OUT_DIR"
  DEST=$OUT_DIR
else
  DEST=$(mktemp -d)
  trap 'rm -rf "$DEST"' EXIT INT TERM
fi

helm lint "$CHART_DIR" --set tls.existingSecret=t --set auth.existingSecret=a >/dev/null
helm package "$CHART_DIR" -d "$DEST" >/dev/null

PKG="$DEST/$CHART_NAME-$EXPECTED.tgz"
[ -s "$PKG" ] || { echo "chart-release-check: expected package not produced: $PKG" >&2; exit 1; }

echo "chart-release-check: ok ($CHART_NAME $EXPECTED)"
