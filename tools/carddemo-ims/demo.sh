#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The CardDemo IMS demo for a screen recording: run.sh with each main command printed before it
# runs and a pause after it, no input needed.
#
# usage: demo.sh [--from-checkout] WORKDIR     (PAUSE=seconds, default 2; OLIVIADB_HOME as for run.sh)
HERE=$(cd "$(dirname "$0")" && pwd)
export DEMO=1 PAUSE=${PAUSE:-2}
printf 'AWS CardDemo IMS programs on OliviaDB: GnuCOBOL, oliviadb-cobc, oliviadb-dlirun, oliviadb-server\n'
sleep "$PAUSE"
exec bash "$HERE/run.sh" "$@"
