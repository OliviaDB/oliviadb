#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Builds the Google Cloud Marketplace deployer image from deploy/gcp and the chart. Pushes nothing.
# Untested against Google's verification (docs/kubernetes.md, "What is not tested"): it needs
# gcr.io/cloud-marketplace-tools and a listing's staging registry.
#
#   tools/gcp-deployer-build.sh REGISTRY/PATH/deployer VERSION
set -eu
TAGNAME=${1:?usage: gcp-deployer-build.sh IMAGE VERSION}
VER=${2:?usage: gcp-deployer-build.sh IMAGE VERSION}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT INT TERM
mkdir -p "$W/chart"
cp -R "$ROOT/deploy/helm/oliviadb" "$W/chart/oliviadb"
cp "$ROOT/deploy/gcp/Dockerfile" "$W/Dockerfile"
sed "s/^  publishedVersion: .*/  publishedVersion: '$VER'/" "$ROOT/deploy/gcp/schema.yaml" > "$W/schema.yaml"
docker build -t "$TAGNAME:$VER" -t "$TAGNAME:${VER%.*}" "$W"
