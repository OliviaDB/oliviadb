#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The vulnerability gate of the images (docs/docker.md, "Vulnerability scan and VEX"): scans the
# operating system packages of an image and the crates of Cargo.lock with Trivy, and fails on any
# HIGH or CRITICAL finding that has a fixed version and that security/vex/openvex.json (OpenVEX) does not
# mark not_affected or fixed. Basis: AWS Marketplace container product policies ("Container images must not contain any
# known vulnerabilities, malware or End-of-Life (EoL) software packages and operating systems"),
# https://docs.aws.amazon.com/marketplace/latest/userguide/container-product-policies.html
#
#   tools/image-scan.sh IMAGE            # a local image or a registry reference (name@digest)
#   OLIVIADB_TRIVY_IMAGE=aquasec/trivy@sha256:... tools/image-scan.sh IMAGE
#
# The scanner runs as a container (the Docker socket is mounted read-only for local images; a
# registry reference is pulled by Trivy itself with the credentials of OLIVIADB_SCAN_DOCKER_CONFIG,
# a directory with config.json, when it is set).
set -eu
IMAGE=${1:?usage: image-scan.sh IMAGE}
# The platform of the scan: a registry reference is an index (one entry per platform, plus
# attestations) and Trivy takes linux/amd64 unless told, so on an arm64 runner it found no child
# (0.6.5 release run). OLIVIADB_SCAN_ARCH overrides uname -m (tools/image-scan-test.sh).
case "${OLIVIADB_SCAN_ARCH:-$(uname -m)}" in
  x86_64 | amd64) PLATFORM=linux/amd64 ;;
  aarch64 | arm64) PLATFORM=linux/arm64 ;;
  *) echo "image-scan: no platform for architecture ${OLIVIADB_SCAN_ARCH:-$(uname -m)}" >&2; exit 2 ;;
esac
if [ "${OLIVIADB_SCAN_PRINT_PLATFORM:-}" = 1 ]; then echo "$PLATFORM"; exit 0; fi
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# By digest (the multi-platform index of 0.77.0): the scan runs with the Docker socket and the
# registry login, so the tag alone must not decide what runs.
TRIVY="${OLIVIADB_TRIVY_IMAGE:-aquasec/trivy:0.77.0@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36}"
SEVERITY="${OLIVIADB_SCAN_SEVERITY:-HIGH,CRITICAL}"
VEX="${OLIVIADB_VEX:-$ROOT/security/vex/openvex.json}"
CACHE=${OLIVIADB_TRIVY_CACHE:-oliviadb-trivy-cache}
COMMON="--severity $SEVERITY --quiet"
IMAGE_COMMON="$COMMON --platform $PLATFORM"
RUN="docker run --rm -v $CACHE:/root/.cache -v $VEX:/vex/openvex.json:ro"
if [ -n "${OLIVIADB_SCAN_DOCKER_CONFIG:-}" ]; then
  RUN="$RUN -v $OLIVIADB_SCAN_DOCKER_CONFIG:/root/.docker:ro"
fi
# Blocking: a finding that has a fixed version (Trivy --ignore-unfixed) and that the VEX file does not
# mark not_affected or fixed. Reported only: findings no distribution has fixed yet.
echo "== blocking: operating system packages of $IMAGE ($SEVERITY with a fix, VEX $VEX)"
# shellcheck disable=SC2086
$RUN -v /var/run/docker.sock:/var/run/docker.sock "$TRIVY" image --scanners vuln $IMAGE_COMMON --ignore-unfixed --exit-code 1 --vex /vex/openvex.json "$IMAGE"
echo "== blocking: crates of Cargo.lock"
# shellcheck disable=SC2086
$RUN -v "$ROOT/Cargo.lock:/src/Cargo.lock:ro" "$TRIVY" fs --scanners vuln $COMMON --ignore-unfixed --exit-code 1 --vex /vex/openvex.json /src/Cargo.lock
echo "== reported, not blocking: findings without a fixed version"
# shellcheck disable=SC2086
$RUN -v /var/run/docker.sock:/var/run/docker.sock "$TRIVY" image --scanners vuln $IMAGE_COMMON --vex /vex/openvex.json "$IMAGE" || true
echo "ok   $IMAGE: no $SEVERITY finding with a fix and without a VEX statement"
