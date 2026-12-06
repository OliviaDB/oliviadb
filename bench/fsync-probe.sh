#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The cost of a synchronous write on a container's data volume: 300 writes of 8 KiB, each
# with O_DSYNC (as fdatasync after the write; GNU dd, oflag=dsync), on the same file. Both
# benchmarks run it in each database's container before measuring, so their .env files
# show that the two engines' commits pay the same sync on the same virtual disk.
#   bench/fsync-probe.sh CONTAINER DIR
set -eu
docker exec "$1" sh -c "dd if=/dev/zero of='$2/.fsync-probe' bs=8k count=300 oflag=dsync 2>&1 | tail -1; rm -f '$2/.fsync-probe'"
