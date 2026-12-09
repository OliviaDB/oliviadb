#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Waits until the rest of the machine is quiet, then prints "other_cpu=<%> waited=<s>s":
# the summed CPU % (100 = one core) of every process except the container runtime, the
# databases, the benchmark programs and this script, below QUIET_CPU (default 150) in three
# samples 5 s apart; at most QUIET_MAX seconds (default 2400), after which it prints the last
# value with "NOT QUIET". Another job on the machine (a build) shows up in the numbers
# otherwise; the benchmarks call this before each measured run and record its output.
max=${QUIET_MAX:-2400}; lim=${QUIET_CPU:-150}; t0=$(date +%s); ok=0
while :; do
  # by the program's name (comm), so another job's rustc is counted even when its arguments name oliviadb
  o=$(ps -Ao pid=,pcpu=,comm= | awk -v me="$$" '{pid=$1; p=$2; $1=""; $2=""; if (pid == me || $0 ~ /Virtualization|docker|containerd|vpnkit|qemu|postgres|\/oliviadb(-server|-bench)?$|\/quiet\.sh/) next; s+=p} END {printf "%.0f", s}')
  j=$(ps -Ao pcpu=,args= | awk '/DliJdbc/ {s+=$1} END {printf "%.0f", s}')   # the dli-jdbc harness itself
  o=$((o - j))
  if [ "$o" -lt "$lim" ]; then ok=$((ok + 1)); else ok=0; fi
  w=$(($(date +%s) - t0))
  [ $ok -ge 3 ] && { echo "other_cpu=$o waited=${w}s"; exit 0; }
  [ $w -ge "$max" ] && { echo "other_cpu=$o waited=${w}s NOT QUIET"; exit 0; }
  sleep 5
done
