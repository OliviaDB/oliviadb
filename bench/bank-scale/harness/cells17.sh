#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# cells17.sh OUT: data set groups against the clustered layout and PostgreSQL (docs/benchmarks.md "Data set groups"):
# 3 repetitions (MATRIX_REPS); per repetition the two layouts in alternating order (the container is recreated on the
# volume of each: VOL_GROUPS, VOL_CLUSTERED), each block opening with a discarded cold GU cell (the first cell after a
# switch reads the host's cold file cache), then batch-update warm (defer_repl off, on), gnp-dossier and gu cold at
# 1 and 16 programs; PostgreSQL once per repetition, after the first block. Every timed pass takes at least 10 s.
# DBD_DIR: a directory with BANK2DB.groups.dbd and BANK2DB.clustered.dbd (copied into lib/ for the volume in use).
# Stops when the quiet file (QUIET_FILE) is gone. WORK: directory with jars/ and h/. CPU idle: `top -l 2`.
OUT=$1; Q=${QUIET_FILE:?QUIET_FILE}; R=$(dirname "$0")/run-net.sh; export BENCH_ADMIN_KEY=${BENCH_ADMIN_KEY:?BENCH_ADMIN_KEY}
H=$(cd "$(dirname "$0")" && pwd)
one() { [ -f "$Q" ] || { echo "quiet window ended" >&2; exit 4; }
  rep=$1; v=$2; ops=$3; shift 3
  L=$(sysctl -n vm.loadavg | awk '{print $2}'); I=$(top -l 2 -n 0 | awk '/CPU usage/{v=$7} END{sub("%","",v); print v+0}'); t0=$(date +%s)
  JAVA_OPTS="-Dbench.sweep=${SWEEP:-1200000}" DB=bank2 RTT=0 BENCH_OPS=$ops BENCH_CUSTOMERS=1170000 timeout 1800 env WORK=$WORK $R "$@" 2>>${ERR:-/dev/null} | python3 -c 'import sys,json
for l in sys.stdin:
    if l.startswith("{"):
        d=json.loads(l); d["rep"]='$rep'; d["variant"]="'$v'"; d["load1"]='"$L"'; d["cpu_idle_pct_before"]='"$I"'; print(json.dumps(d))' >> "$OUT"
  echo "$(date -u +%T) rep$rep $v $* ops=$ops load1=$L idle=$I $(( $(date +%s)-t0 ))s" >&2; }
up() { cp ${DBD_DIR:?DBD_DIR}/BANK2DB.$([ $1 = $VOL_GROUPS ] && echo groups || echo clustered).dbd $H/lib/BANK2DB.dbd; (cd $H && BANK_BUF_MB=128 BANK_MEM=384m BANK_ADMIN_KEY=bench-operator-key-0123456789 BANK_PG_VOL=bank100-pg BANK_OLV_VOL=$1 OLIVIADB_IMAGE=${IMAGE:-oliviadb:dsg50b} docker compose -f compose.yml -f big.yml up -d --wait >/dev/null 2>&1); } # gitleaks:allow (a bench key)
block() { # rep label volume
  up $3
  O_OUT=$OUT; OUT=/dev/null; one $1 warmup 60000 olivia-server cold 1 gu; OUT=$O_OUT
  one $1 $2-defer-off 24000 olivia-server warm 1 batch-update
  one $1 $2-defer-on 24000 olivia-server warm 1 batch-update OLIVIADB_DLI_DEFER_REPL=1
  one $1 $2 112000 olivia-server cold 1 gnp-dossier
  one $1 $2 720000 olivia-server cold 16 gnp-dossier
  one $1 $2 60000 olivia-server cold 1 gu
  one $1 $2 400000 olivia-server cold 16 gu
}
pgblock() {
  one $1 pg 24000 pg warm 1 batch-update
  one $1 pg 112000 pg cold 1 gnp-dossier
  one $1 pg 720000 pg cold 16 gnp-dossier
  one $1 pg 60000 pg cold 1 gu
  one $1 pg 400000 pg cold 16 gu
}
for rep in ${MATRIX_REPS:-1 2 3}; do
  if [ $((rep % 2)) = 1 ]; then block $rep groups $VOL_GROUPS; pgblock $rep; block $rep clustered $VOL_CLUSTERED
  else block $rep clustered $VOL_CLUSTERED; pgblock $rep; block $rep groups $VOL_GROUPS; fi
done
echo "done $(date -u +%FT%TZ)" >&2
