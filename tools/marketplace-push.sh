#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copies a released, scanned and signed multi-architecture image to a marketplace registry
# (docs/docker.md, "Marketplace registries"). Nothing is pushed unless --push is given: without
# it the script prints what it would run. It needs `docker buildx` (and `aws` or `gcloud`, and
# `cosign` for the signature) and the credentials of the person who runs it; it creates no
# repository and no account.
#
#   tools/marketplace-push.sh aws SOURCE VERSION ECR_REPOSITORY [--push]
#       SOURCE      ghcr.io/oliviadb/oliviadb-minimal:0.6.5 (the image by tag or digest)
#       VERSION     0.6.5
#       ECR_REPOSITORY  123456789012.dkr.ecr.us-east-1.amazonaws.com/seller/oliviadb, a repository AWS
#                   Marketplace made for the listing (AWS Partner Central, Delivery tab, "Add
#                   repositories"; container product policies, Architecture requirements)
#   tools/marketplace-push.sh gcp SOURCE VERSION AR_REPOSITORY SERVICE_NAME [--push]
#       AR_REPOSITORY   us-docker.pkg.dev/PROJECT/REPO/oliviadb (Artifact Registry staging repository)
#       SERVICE_NAME    the product's service name of the Producer Portal Overview page; each image
#                   carries com.googleapis.cloudmarketplace.product.service.name=services/SERVICE_NAME
#                   and the tags MAJOR.MINOR (release track) and MAJOR.MINOR.PATCH
#                   (https://docs.cloud.google.com/marketplace/docs/partners/kubernetes/create-app-package,
#                   "Requirements for building your container images")
set -eu
usage() { sed -n '3,22p' "$0" >&2; exit 2; }
CLOUD=${1:-}; SRC=${2:-}; VER=${3:-}; DEST=${4:-}
[ -n "$CLOUD" ] && [ -n "$SRC" ] && [ -n "$VER" ] && [ -n "$DEST" ] || usage
case "$VER" in [0-9]*.[0-9]*.[0-9]*) ;; *) echo "VERSION: MAJOR.MINOR.PATCH" >&2; exit 2 ;; esac
TRACK=${VER%.*}
shift 4
SERVICE=""
if [ "$CLOUD" = gcp ]; then
  SERVICE=${1:?SERVICE_NAME missing}
  shift
fi
PUSH=0
[ "${1:-}" = --push ] && PUSH=1
run() {
  if [ "$PUSH" = 1 ]; then "$@"; else echo "+ $*"; fi
}
case "$CLOUD" in
  aws)
    REGISTRY=${DEST%%/*}
    REGION=$(printf %s "$REGISTRY" | sed -n 's/^[0-9]*\.dkr\.ecr\.\([a-z0-9-]*\)\.amazonaws\.com$/\1/p')
    [ -n "$REGION" ] || { echo "ECR_REPOSITORY: ACCOUNT.dkr.ecr.REGION.amazonaws.com/NAME" >&2; exit 2; }
    if [ "$PUSH" = 1 ]; then
      aws ecr get-login-password --region "$REGION" | docker login --username AWS --password-stdin "$REGISTRY"
    else
      echo "+ aws ecr get-login-password --region $REGION | docker login --username AWS --password-stdin $REGISTRY"
    fi
    run docker buildx imagetools create -t "$DEST:$VER" -t "$DEST:$TRACK" "$SRC" ;;
  gcp)
    run docker buildx imagetools create \
      --annotation "index:com.googleapis.cloudmarketplace.product.service.name=services/$SERVICE" \
      -t "$DEST:$VER" -t "$DEST:$TRACK" "$SRC" ;;
  *) usage ;;
esac
# Both architectures must be there, and the signature goes on the digest in the new registry.
if [ "$PUSH" = 1 ]; then
  docker buildx imagetools inspect "$DEST:$VER" | grep -q 'linux/amd64' || { echo "no linux/amd64 in $DEST:$VER" >&2; exit 1; }
  docker buildx imagetools inspect "$DEST:$VER" | grep -q 'linux/arm64' || { echo "no linux/arm64 in $DEST:$VER" >&2; exit 1; }
  D=$(docker buildx imagetools inspect "$DEST:$VER" --format '{{ .Manifest.Digest }}')
  cosign sign --yes "$DEST@$D"
else
  echo "+ docker buildx imagetools inspect $DEST:$VER   (both linux/amd64 and linux/arm64 must be listed)"
  echo "+ cosign sign --yes $DEST@<digest of $DEST:$VER>"
  echo "(dry run: nothing pushed; add --push)"
fi
