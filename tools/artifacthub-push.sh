#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Pushes an artifacthub-repo.yml file (default docker/artifacthub-repo.yml) to a registry
# repository under the tag "artifacthub.io", the way Artifact Hub reads repository metadata for
# OCI container image and Helm chart repositories
# (https://artifacthub.io/docs/topics/repositories/container-images/,
# https://artifacthub.io/docs/topics/repositories/helm-charts/). The oras client runs in a
# container, with the registry login of the caller (DOCKER_CONFIG or ~/.docker).
#
#   tools/artifacthub-push.sh REPOSITORY REPOSITORY_ID [METADATA_FILE]
#     e.g. ghcr.io/oliviadb/oliviadb  <uuid>
#          ghcr.io/oliviadb/charts/oliviadb  <uuid>  deploy/helm/artifacthub-repo.yml
#
# OLIVIADB_ORAS_ARGS: extra oras arguments (a test registry: --plain-http).
set -eu
[ $# -eq 2 ] || [ $# -eq 3 ] || { echo "usage: $0 REPOSITORY REPOSITORY_ID [METADATA_FILE]" >&2; exit 2; }
repo=$1 id=$2
case "$id" in
  *[!0-9a-fA-F-]* | "") echo "artifacthub-push: the repository ID is a UUID" >&2; exit 2 ;;
esac
here=$(cd "$(dirname "$0")/.." && pwd)
meta=${3:-$here/docker/artifacthub-repo.yml}
[ -f "$meta" ] || { echo "artifacthub-push: metadata file not found: $meta" >&2; exit 2; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM
sed -e "s|^# repositoryID: .*|repositoryID: $id|" "$meta" > "$work/artifacthub-repo.yml"
grep -q "^repositoryID: $id\$" "$work/artifacthub-repo.yml" || { echo "artifacthub-push: no repositoryID line" >&2; exit 1; }
cfg=${DOCKER_CONFIG:-$HOME/.docker}
mkdir -p "$cfg"
# oras v1.3.0, pinned by digest.
# shellcheck disable=SC2086
docker run --rm --user "$(id -u)" --network "${OLIVIADB_ORAS_NETWORK:-bridge}" \
  -e DOCKER_CONFIG=/dockercfg -v "$cfg:/dockercfg:ro" -v "$work:/w" -w /w \
  ghcr.io/oras-project/oras@sha256:6ce045ce069a89934d6666b8b49f9c4c0145201bd6de6dbe2aee267814c55468 \
  push ${OLIVIADB_ORAS_ARGS:-} "$repo:artifacthub.io" \
  --config /dev/null:application/vnd.cncf.artifacthub.config.v1+yaml \
  artifacthub-repo.yml:application/vnd.cncf.artifacthub.repository-metadata.layer.v1.yaml
