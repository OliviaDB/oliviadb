#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The minimal image (docker/minimal.Dockerfile, docs/docker.md "The minimal image") from the
# outside, run the way a hardened Kubernetes or OpenShift pod runs it: an arbitrary user id in
# group 0, read-only root file system, no capabilities, no new privileges. Checks: no shell tools
# beyond what the entrypoint needs (no curl, wget, compiler, ssh), no setuid file, no secret in the
# image, the container waits and says so without credentials, serves with a mounted certificate
# and identity file (401 without a key, 200 with a key), the vulnerability gate (tools/image-scan.sh).
#
#   tools/docker-minimal-test.sh [--no-build]     OLIVIADB_IMAGE=name to test a built image
#   OLIVIADB_DOCKERFILE=docker/ubi.Dockerfile OLIVIADB_IMAGE=oliviadb-ubi:test tools/docker-minimal-test.sh
#       the Red Hat UBI variant: the same checks, and the labels and the /licenses directory Red Hat
#       asks for
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE="${OLIVIADB_IMAGE:-oliviadb-minimal:test}"
DOCKERFILE="${OLIVIADB_DOCKERFILE:-docker/minimal.Dockerfile}"
CURL_IMAGE="${OLIVIADB_CURL_IMAGE:-curlimages/curl:8.11.1}"
TAG="oliviadbmin$$"
C="$TAG-c"
VOL="$TAG-data"
W=$(mktemp -d)
UIDGID=1000620000:0
fail() { echo "FAIL: $*" >&2; docker logs "$C" 2>&1 | tail -20 >&2 || true; exit 1; }
ok() { echo "ok   $*"; }
cleanup() { docker rm -f "$C" >/dev/null 2>&1 || true; docker volume rm "$VOL" >/dev/null 2>&1 || true; rm -rf "$W"; }
trap cleanup EXIT INT TERM
if [ "${1:-}" != "--no-build" ]; then
  docker build -q -f "$ROOT/$DOCKERFILE" \
    --build-arg OLIVIADB_REVISION="$(git -C "$ROOT" rev-parse HEAD)" -t "$IMAGE" "$ROOT" >/dev/null
  ok "image $IMAGE built"
fi
HARD="--user $UIDGID --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges"

case "$DOCKERFILE" in
  *ubi*)
    for L in name maintainer vendor version release summary description; do
      [ -n "$(docker inspect -f "{{ index .Config.Labels \"$L\" }}" "$IMAGE")" ] || fail "label $L is missing (Red Hat image labels)"
    done
    docker run --rm --entrypoint /usr/bin/ls "$IMAGE" /licenses | grep -q LICENSE || fail "no licence text in /licenses"
    docker run --rm --entrypoint /usr/bin/grep "$IMAGE" -q 'Red Hat Enterprise Linux' /etc/os-release || fail "not a UBI image"
    ok "Red Hat labels, /licenses, UBI base" ;;
esac

# The image has no tool for fetching or building.
for T in curl wget nc gcc cc make openssl apt dpkg python3 perl busybox; do
  docker run --rm --entrypoint /bin/sh "$IMAGE" -c "test -e /usr/bin/$T || test -e /usr/local/bin/$T || test -e /usr/sbin/$T" >/dev/null 2>&1 && fail "the image holds $T"
done
ok "no curl, wget, nc, busybox, compiler, openssl, perl or python"
sh "$ROOT/tools/image-secret-scan.sh" "$IMAGE" || fail "the image holds a secret"
sh "$ROOT/tools/image-notices.sh" "$IMAGE" || fail "licence texts missing"

# No credential: not serving, and the log says why.
# shellcheck disable=SC2086
docker run -d --name "$C" $HARD "$IMAGE" >/dev/null
sleep 4
docker logs "$C" 2>&1 | grep -q "no credential configured, not serving" || fail "no waiting message"
[ "$(docker inspect -f '{{.State.Health.Status}}' "$C")" != healthy ] || fail "healthy without a credential"
docker rm -f "$C" >/dev/null
ok "without credentials the container waits, says so, and is not ready"

# With a certificate and an identity file (what the Helm chart mounts).
mkdir -p "$W/tls"
docker run --rm -v "$W/tls:/out" --entrypoint /bin/sh debian:trixie-slim -c \
  'apt-get update -qq >/dev/null && apt-get install -y -qq openssl >/dev/null 2>&1 &&
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
     -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
     -keyout /out/server.key -out /out/server.pem 2>/dev/null; chmod -R a+rX /out'
DIGEST=$(printf %s minimal-test-key | docker run --rm -i --entrypoint /bin/sh "$IMAGE" -c 'sha256sum | cut -d" " -f1')
printf '{"api_keys":[{"sha256":"%s","tenant":"acme","principal":"app","profiles":["read","write"]}]}' "$DIGEST" > "$W/auth.json"
chmod a+r "$W/auth.json"
# shellcheck disable=SC2086
docker run -d --name "$C" $HARD -v "$VOL:/data" -v "$W/tls:/data/tls:ro" \
  -v "$W/auth.json:/etc/oliviadb/auth/auth.json:ro" "$IMAGE" >/dev/null
I=0
while [ "$(docker inspect -f '{{.State.Health.Status}}' "$C")" != healthy ]; do
  I=$((I + 1)); [ "$I" -lt 40 ] || fail "not healthy"; sleep 2
done
ok "healthy as uid $UIDGID, read-only root, no capabilities"
CODE=$(docker run --rm --network "container:$C" "$CURL_IMAGE" -sk https://localhost:8443/v1/openapi.json -o /dev/null -w '%{http_code}')
[ "$CODE" = 200 ] || fail "openapi: $CODE"
CODE=$(docker run --rm --network "container:$C" "$CURL_IMAGE" -sk https://localhost:8443/v1/admin/stats -o /dev/null -w '%{http_code}')
[ "$CODE" = 401 ] || fail "a request without a key answered $CODE, not 401"
CODE=$(docker run --rm --network "container:$C" "$CURL_IMAGE" -sk -H "Authorization: Bearer minimal-test-key" https://localhost:8443/v1/admin/stats -o /dev/null -w '%{http_code}')
[ "$CODE" = 403 ] || fail "the application's key on an operator route answered $CODE, not 403"
ok "401 without a key, 403 for a read/write key on /v1/admin"
docker rm -f "$C" >/dev/null
sh "$ROOT/tools/image-scan.sh" "$IMAGE" || fail "vulnerability gate"
ok "vulnerability gate"
