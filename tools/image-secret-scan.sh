#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The image holds no secret and no private key (docs/docker.md, "Credentials by reference";
# AWS Marketplace container product policies, "Security": no hard-coded secrets):
# https://docs.aws.amazon.com/marketplace/latest/userguide/container-product-policies.html
# Exports the file system of an image and fails on a private key block, on a file the
# entrypoint would generate at run time (api-key, admin-key, sql-password), or on /data not empty.
#
#   tools/image-secret-scan.sh IMAGE
set -eu
IMAGE=${1:?usage: image-secret-scan.sh IMAGE}
W=$(mktemp -d)
CID=$(docker create "$IMAGE")
trap 'docker rm -f "$CID" >/dev/null 2>&1 || true; chmod -R u+rwX "$W" 2>/dev/null || true; rm -rf "$W"' EXIT INT TERM
docker export "$CID" | tar -C "$W" -xf - 2>/dev/null || true
BAD=0
# A PEM private key block anywhere in a regular file below the size of a key file.
HITS=$(find "$W" -type f -size -64k -exec grep -l -E -e '-----BEGIN ([A-Z0-9 ]+ )?PRIVATE KEY-----' {} + 2>/dev/null || true)
if [ -n "$HITS" ]; then
  echo "FAIL: private key material in the image:" >&2
  echo "$HITS" | sed "s|^$W||" >&2
  BAD=1
fi
for F in api-key admin-key sql-password; do
  if [ -e "$W/data/$F" ]; then echo "FAIL: /data/$F is in the image" >&2; BAD=1; fi
done
if [ -d "$W/data" ] && [ -n "$(ls -A "$W/data")" ]; then
  echo "FAIL: /data is not empty in the image" >&2
  BAD=1
fi
# No credential in the image's configuration (environment of the image).
if docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$IMAGE" | grep -E -i '(KEY|PASSWORD|SECRET|TOKEN)=.' >/dev/null; then
  echo "FAIL: a credential-like variable is set in the image's environment" >&2
  BAD=1
fi
[ "$BAD" = 0 ] && echo "ok   $IMAGE holds no private key, generated secret or credential variable"
exit "$BAD"
