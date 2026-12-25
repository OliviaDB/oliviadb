#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# AWS CardDemo's IMS batch programs, unchanged, on OliviaDB with GnuCOBOL, on one running server:
# fetches CardDemo at a pinned commit, defines the database from its DBDs, PSBs and copybooks,
# starts oliviadb-server (DL/I, HTTP and SQL), builds PAUDBLOD, PAUDBUNL and CBPAUP0C with oliviadb-cobc,
# loads through the server, reads account 1 over HTTP and MCP (card number masked by a MASK in the
# view PSB) and with SQL, changes a row with
# SQL UPDATE, checks that the unload program sees it, and runs the purge program, which stops with
# status DJ as its calls require. docs/carddemo-ims.md walks through it.
#
# usage: run.sh WORKDIR
#   OLIVIADB_HOME: a directory holding oliviadb, oliviadb-server, oliviadb-sql-server, oliviadb-dlirun,
#   oliviadb-cobc and liboliviadb_dli (.so or .dylib), as a release archive unpacks; or
#   --from-checkout to build them from this checkout (cargo build --release) and use those.
# Needs: cobc (GnuCOBOL 3.2 or later), curl, python3, shasum or sha256sum; psql for the SQL steps;
# PORT and SQLPORT (default 8080 and 5433) are the server's HTTP and SQL ports.
# Prints "ok", "FAIL" or "gap" per check; exit status 1 when any check failed. A "gap" is a
# CardDemo program OliviaDB cannot run yet, checked to still fail as described.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
if [ "${1:-}" = "--from-checkout" ]; then
  shift
  ROOT=$(cd "$HERE/../.." && pwd)
  (cd "$ROOT" && cargo build --release --locked -p oliviadb-dli-lib -p oliviadb-ops -p oliviadb-server -p oliviadb-sql -p oliviadb-dlirun -p oliviadb-dlipp) || exit 2
  TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
  OLIVIADB_HOME=$(mktemp -d "${TMPDIR:-/tmp}/oliviadb-home.XXXXXX")
  for f in oliviadb oliviadb-server oliviadb-sql-server oliviadb-dlirun oliviadb-dlipp oliviadb-cobc liboliviadb_dli.so liboliviadb_dli.dylib; do
    if [ -e "$TARGET/release/$f" ]; then ln -s "$TARGET/release/$f" "$OLIVIADB_HOME/$f"; fi
  done
fi
WORK=${1:?usage: run.sh [--from-checkout] WORKDIR}
: "${OLIVIADB_HOME:?set OLIVIADB_HOME to the unpacked release archive, or pass --from-checkout}"
OLIVIADB_HOME=$(cd "$OLIVIADB_HOME" && pwd)
export PATH=$OLIVIADB_HOME:$PATH

# CardDemo, pinned: aws-samples/aws-mainframe-modernization-carddemo, Apache-2.0.
CARDDEMO_SHA=59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e
RAW=https://raw.githubusercontent.com/aws-samples/aws-mainframe-modernization-carddemo/$CARDDEMO_SHA
MOD=app/app-authorization-ims-db2-mq
# sha256 and path (under the module unless it starts with /) of every file used.
FILES="09e8a9bcec8067104652c168685ab0931e7868f9c8284b66f5ae6edae5f1130b /LICENSE
d4290ed64c2edd0fce1d84e3f9dfb2881240fe534def76b8cd29ed6af683e287 /NOTICE
ff82e8b3c1ab201db212047fdb271889e809d90f4fc47c68202c17572d485796 ims/DBPAUTP0.dbd
1d3b9ee54df4b19452b5efaa93bdf9554a05ee0b6f96d4f9d562a8a94d623969 ims/DBPAUTX0.dbd
e6c92f519226c515f34926bd96b01f85ce9037258e67d9194af902d34a1df5f4 ims/PADFLDBD.DBD
5f60cacbb75e831e9162bfa44759d3009dd2c82d768bfb301bf7568b0f99fb0f ims/PASFLDBD.DBD
91364b8470713d9a1c0752ae3d63aaa50563347a1dd5daa703ce284f8bc1510f ims/DLIGSAMP.PSB
7158d35332de83210076c2ce736422bd8edd54a4bacf69ec3a6232121719b259 ims/PAUTBUNL.PSB
d88a628f8d2c9491e9c7a2867235400411c4e1826150af8334a07b1a033d0210 ims/PSBPAUTB.psb
8b08e5d0a33bff9419614bcb4fb190d8112724974ce0c6227f5735501c268d50 ims/PSBPAUTL.psb
5694a2ed8a12dd4dc82717b401c655866a0e1f9abb0acf395151ead2b0cb31a7 cbl/PAUDBLOD.CBL
cf174417cd833193fec178a782fa8d7cabb95da9a8c2ca709af598c45f485625 cbl/PAUDBUNL.CBL
309468a5c4745f92c6dcf6ed28b396334b2f131ced78eb43eda962a63d2b174e cbl/CBPAUP0C.cbl
bb6eea3270e29ba465147652faea25923588ff3be57a4fc800fbc4b7a26fff29 cpy/CIPAUSMY.cpy
5d67c37c828dc2278339cdd1902a14305799a773d999a329e30c0801e9c80077 cpy/CIPAUDTY.cpy
5ea447d14d95fd603c6ab0cf8405f130540b10e41ffea40eb85b8de3daa6e13b cpy/IMSFUNCS.cpy
a8fa31077ee1c72e2a97e2e39d7911df6b5e6e75ab5fec5ea86aa5143e36c9cf cpy/PAUTBPCB.CPY
5bb13aa1fe948ba79e211725e4ebe24f34e8d00da0641a4b75108403a07da34f cpy/PASFLPCB.CPY
616e5d500d4a4c8e9ba63016c1b93ede555130b8c61d78199a84387dc809073a cpy/PADFLPCB.CPY"

FAILED=0
ok() { echo "ok   $*"; }
fail() { echo "FAIL $*"; FAILED=1; }
gap() { echo "gap  $*"; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -c1-64; }

# DEMO=1 (tools/carddemo-ims/demo.sh) prints each main command before it runs, then pauses PAUSE seconds.
show() { if [ -n "${DEMO:-}" ]; then printf '\n$ %s\n' "$*"; sleep "${PAUSE:-2}"; fi; }
# In the demo a JSON answer is printed indented, without the layout digests, cut to 16 lines.
show_out() {
  if [ -z "${DEMO:-}" ]; then cat > /dev/null; return; fi
  python3 -c '
import json, sys
text = sys.stdin.read()
try:
    def strip(v):
        if isinstance(v, dict):
            return {k: strip(x) for k, x in v.items() if k != "layout"}
        if isinstance(v, list):
            return [strip(x) for x in v]
        return v
    lines = json.dumps(strip(json.loads(text)), indent=2).splitlines()
except ValueError:
    lines = [l[:int(sys.argv[1])] for l in text.splitlines()]
for l in lines[:16]:
    print("    " + l)
if len(lines) > 16:
    print("    ...")
' "${1:-200}"
}

mkdir -p "$WORK"
WORK=$(cd "$WORK" && pwd)
cd "$WORK" || exit 2
rm -rf carddemo lib store out mod
mkdir -p carddemo lib out mod

# 1. CardDemo at the pinned commit, every file checked against its hash.
while read -r sum path; do
  case $path in /*) url=$RAW$path; dst=carddemo$path ;; *) url=$RAW/$MOD/$path; dst=carddemo/$path ;; esac
  mkdir -p "$(dirname "$dst")"
  curl -fsSL --retry 3 -o "$dst" "$url" || { fail "fetch $url"; exit 1; }
  [ "$(sha256 "$dst")" = "$sum" ] || { fail "hash of $path at $CARDDEMO_SHA"; exit 1; }
done <<< "$FILES"
ok "CardDemo $CARDDEMO_SHA: $(echo "$FILES" | wc -l | tr -d ' ') files fetched and hashed"
C=carddemo

# 2. The DBDs and PSBs, unchanged.
show "oliviadb schema export --lib lib   # CardDemo DBDs and PSBs, unchanged"
cp $C/ims/* lib/
if oliviadb schema export --lib lib --name carddemo > out/schema.olv 2> out/schema.err \
   && grep -q '^aggregate DBPAUTP0 root PAUTSUM0' out/schema.olv \
   && grep -q '^aggregate DBPAUTX0 root PAUTINDX' out/schema.olv \
   && grep -q '"access":"GSAM"' out/schema.olv \
   && [ "$(grep -c '^profile ' out/schema.olv)" = 4 ]; then
  ok "4 DBDs and 4 PSBs loaded (out/schema.olv)"
else
  fail "DBD and PSB import: $(cat out/schema.err)"
fi


# 3. The sample data: written by gen_data.py in the record layouts of CardDemo's copybooks, with
# the dates relative to today. CardDemo's own sample data is an IMS unload that OliviaDB's open
# core does not read (docs/carddemo-ims.md). expect.* is what the unload programs must write.
TODAY=$(date +%y%j)
if python3 -I "$HERE/gen_data.py" gen out "$TODAY" > out/gen.out && [ "$(cat out/gen.out)" = "$(printf 'PAUTSUM0 22\nPAUTDTL1 202')" ]; then
  ok "sample data: 22 PAUTSUM0 and 202 PAUTDTL1 segments in the load files"
else
  fail "sample data: $(cat out/gen.out)"
fi

# 4. The database: the schema the DBDs and PSBs describe, and the segment layouts of the two copybooks
# (oliviadb codegen reads them itself; the server's dli.mapping then names every field in its
# answers and in SQL).
echo '{"segments": {"PAUTSUM0": {"copybook": "CIPAUSMY"}, "PAUTDTL1": {"copybook": "CIPAUDTY"}}}' > out/copybooks.json
MAPPING=
if oliviadb codegen java --dbd lib --psb lib --copybooks $C/cpy --copybook-map out/copybooks.json \
       --package demo.carddemo --out out/java --emit-json out/mapping.json > out/codegen.out 2> out/codegen.err \
     && grep -q 'PA-CARD-NUM' out/mapping.json; then
  ok "oliviadb codegen: copybooks CIPAUSMY and CIPAUDTY read, $(cat out/codegen.out)"
  MAPPING=$WORK/out/mapping.json
else
  fail "oliviadb codegen: $(cat out/codegen.err)"
fi

# 5. One server: DL/I (programs by a Unix socket), HTTP, and the SQL listener.
SOCK=$(mktemp -d "${TMPDIR:-/tmp}/olv-carddemo.XXXXXX")/dli.sock
(umask 077; echo "carddemo-demo-key-$$-$(date +%s)" > out/api-key; echo carddemo > out/sql-password)
cat > out/view.psb <<'EOF2'
         PCB   TYPE=DB,DBDNAME=DBPAUTP0,PROCOPT=G,KEYLEN=14
         SENSEG NAME=PAUTSUM0,PARENT=0
         SENSEG NAME=PAUTDTL1,PARENT=PAUTSUM0
         PSBGEN LANG=COBOL,PSBNAME=PAUVIEW
         ROWS  DBDNAME=DBPAUTP0,ALL=YES
         END
EOF2
cat > out/sqluser.psb <<'EOF2'
         PCB   TYPE=DB,DBDNAME=DBPAUTP0,PROCOPT=A,KEYLEN=14
         SENSEG NAME=PAUTSUM0,PARENT=0
         SENSEG NAME=PAUTDTL1,PARENT=PAUTSUM0
         ROWS  DBDNAME=DBPAUTP0,ALL=YES
         PSBGEN LANG=COBOL,PSBNAME=SQLUSER
         END
EOF2
MAPPING_CFG=; [ -n "$MAPPING" ] && MAPPING_CFG=$(printf ',\n         "mapping": "%s"' "$MAPPING")
PORT=${PORT:-8080}; SQLPORT=${SQLPORT:-5433}
cat > out/config.json <<EOF2
{"listen": "127.0.0.1:$PORT", "dir": "$WORK/data",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < out/api-key)",
               "tenant": "demo", "principal": "app", "scopes": ["read", "write"]}],
 "dli": {"store": "$WORK/store", "library": "$WORK/lib", "runtime": "ascii-be",
         "views": {"app": "$WORK/out/view.psb"}$MAPPING_CFG,
         "programs": {"unix": "$SOCK", "grants": {"app": ["PSBPAUTB", "PAUTBUNL"]}}},
 "sql": {"listen": "127.0.0.1:$SQLPORT", "writes": true,
         "users": [{"name": "carddemo", "psb": "$WORK/out/sqluser.psb",
                    "password": "$(oliviadb-sql-server --scram < out/sql-password)"}]}}
EOF2
mkdir -p data store
URL=http://127.0.0.1:$PORT
start_server() {
  oliviadb-server --config out/config.json > out/server.log 2>&1 &
  SERVER=$!
  local up=0
  for _ in $(seq 150); do curl -fsS "$URL/readyz" >/dev/null 2>&1 && { up=1; break; }; sleep 0.2; done
  [ $up = 1 ]
}
show "oliviadb-server --config config.json   # DL/I, HTTP and SQL on one store"
trap 'kill $SERVER 2>/dev/null; wait $SERVER 2>/dev/null || true; rm -rf "$(dirname "$SOCK")"' EXIT
if start_server; then ok "oliviadb-server up: HTTP $PORT, SQL $SQLPORT, programs on a Unix socket"; else fail "oliviadb-server: $(tail -3 out/server.log)"; exit 1; fi
export OLIVIADB_DLI_SERVER=unix:$SOCK OLIVIADB_DLI_KEY_FILE=$WORK/out/api-key

# 6. Build CardDemo's programs, as AWS wrote them, in one command each.
show "oliviadb-cobc --dbd lib -m -o mod/PAUDBLOD.so -I carddemo/cpy carddemo/cbl/PAUDBLOD.CBL"
for src in PAUDBLOD.CBL PAUDBUNL.CBL CBPAUP0C.cbl; do
  p=${src%.*}
  if oliviadb-cobc --dbd lib -m -o "mod/$p.so" -I $C/cpy $C/cbl/$src 2> "out/$p.cobc"; then
    ok "oliviadb-cobc -m $p"
  else
    fail "oliviadb-cobc -m $p: $(cat "out/$p.cobc")"
  fi
done
RUN="oliviadb-dlirun --lib lib --module mod"

# 7. Load through the server (LOADPADB.JCL: PAUDBLOD, a BMP on PSBPAUTB).
show "oliviadb-dlirun --lib lib --module mod BMP,PAUDBLOD,PSBPAUTB   # the server holds the store"
DD_INFILE1=out/ROOT.FILEO DD_INFILE2=out/CHILD.FILEO $RUN BMP,PAUDBLOD,PSBPAUTB > out/PAUDBLOD.out 2> out/PAUDBLOD.err
rc=$?
n1=$(grep -c '^ROOT INSERT SUCCESS' out/PAUDBLOD.out)
n2=$(grep -c '^CHILD SEGMENT INSERTED SUCCESS' out/PAUDBLOD.out)
if [ $rc = 0 ] && [ "$n1" = 22 ] && [ "$n2" = 202 ]; then
  ok "PAUDBLOD through the server: 22 roots and 202 details inserted"
else
  fail "PAUDBLOD: exit $rc, $n1 roots, $n2 details: $(cat out/PAUDBLOD.err)"
fi

# 8. HTTP: an account with the copybook's field names.
get() { curl -fsS -H "Authorization: Bearer $(cat out/api-key)" "$URL$1"; }
ACCT=1
show "curl -H \"Authorization: Bearer \$KEY\" $URL/v1/dli/DBPAUTP0/PAUTSUM0/$ACCT"
get "/v1/dli/DBPAUTP0/PAUTSUM0/$ACCT" > out/http.root 2>&1; show_out 200 < out/http.root
if [ -n "$MAPPING" ]; then
  if grep -q '"PA-CUST-ID"' out/http.root && grep -q '"PA-CREDIT-LIMIT"' out/http.root && grep -q '"PA-APPROVED-AUTH-CNT"' out/http.root; then
    ok "HTTP: account $ACCT with the copybook's field names"
  else fail "HTTP account: $(head -c 400 out/http.root)"; fi
elif grep -q "\"ACCNTID\":\"$ACCT\"" out/http.root; then ok "HTTP: account $ACCT by key"; else fail "HTTP account: $(cat out/http.root)"; fi
show "curl -H \"Authorization: Bearer \$KEY\" \"$URL/v1/dli/DBPAUTP0/PAUTSUM0/$ACCT/PAUTDTL1?limit=1\""
get "/v1/dli/DBPAUTP0/PAUTSUM0/$ACCT/PAUTDTL1?limit=1" > out/http.detail 2>&1; show_out 400 < out/http.detail
CARD=$(python3 -I -c 'import json,sys; d=json.load(sys.stdin)["nodes"][0]["fields"]; print(d.get("PA-CARD-NUM",""))' < out/http.detail 2>/dev/null)
TID=$(python3 -I -c 'import json,sys; d=json.load(sys.stdin)["nodes"][0]["fields"]; print(d.get("PA-TRANSACTION-ID",""))' < out/http.detail 2>/dev/null)
if [ -n "$MAPPING" ] && [ -n "$CARD" ]; then ok "HTTP: first authorization of the account, card $CARD"; elif [ -z "$MAPPING" ]; then ok "HTTP: details of the account"; else fail "HTTP detail: $(head -c 300 out/http.detail)"; fi

# 9. SQL: the same data as tables, and a change made by UPDATE.
sql() { PGPASSWORD=$(cat out/sql-password) psql -X -A -t "host=127.0.0.1 port=$SQLPORT user=carddemo dbname=oliviadb" -c "$1"; }
if command -v psql >/dev/null && [ -n "$MAPPING" ]; then
  show "psql ... -c \"select pa_card_num, pa_merchant_name from dbpautp0.pautdtl1 where pautsum0_pa_acct_id=$ACCT limit 2\""
  sql "select pa_card_num, pa_merchant_name from dbpautp0.pautdtl1 where pautsum0_pa_acct_id=$ACCT order by paut9cts limit 2" > out/sql.select 2>&1; show_out 200 < out/sql.select
  n=$(sql "select count(*) from dbpautp0.pautdtl1" 2>&1)
  if [ "$n" = 202 ]; then ok "SQL: dbpautp0.pautdtl1 has 202 rows"; else fail "SQL count: $n"; fi
  show "psql ... -c \"update dbpautp0.pautdtl1 set pa_merchant_name='CHANGED BY SQL' where ...\""
  u=$(sql "update dbpautp0.pautdtl1 set pa_merchant_name='CHANGED BY SQL' where pautsum0_pa_acct_id=$ACCT and pa_transaction_id='$TID'" 2>&1)
  if [ "$u" = "UPDATE 1" ]; then ok "SQL: UPDATE 1"; else fail "SQL update: $u"; fi
else
  gap "SQL step skipped: needs psql and the copybook mapping (column names)"
fi

# 10. CardDemo's unload program reads the database after the change.
show "oliviadb-dlirun --lib lib --module mod DLI,PAUDBUNL,PAUTBUNL   # UNLDPADB.JCL"
DD_OUTFIL1=out/OUTFIL1 DD_OUTFIL2=out/OUTFIL2 $RUN DLI,PAUDBUNL,PAUTBUNL > out/PAUDBUNL.out 2> out/PAUDBUNL.err
rc=$?
if [ $rc = 0 ] && cmp -s out/OUTFIL1 out/expect.OUTFIL1 && [ "$(wc -c < out/OUTFIL2)" = "$(wc -c < out/expect.OUTFIL2)" ]; then
  ok "PAUDBUNL through the server: 21 summaries and 202 details written"
else
  fail "PAUDBUNL: exit $rc, $(cat out/PAUDBUNL.err)"
fi
if [ -n "$MAPPING" ] && command -v psql >/dev/null; then
  if [ "$(grep -c 'CHANGED BY SQL' out/OUTFIL2)" = 1 ] && [ "$(cmp -l out/OUTFIL2 out/expect.OUTFIL2 | wc -l | tr -d ' ')" -le 22 ]; then
    ok "PAUDBUNL wrote the merchant name the SQL UPDATE set, and nothing else differs"
  else
    fail "PAUDBUNL does not show the SQL change: $(cmp -l out/OUTFIL2 out/expect.OUTFIL2 | wc -l) bytes differ"
  fi
fi

# 11. An agent over MCP: dli_read under the read-only view of the key.
show "curl -X POST $URL/mcp ... tools/call dli_read"
META='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}'
mcp_call() { curl -fsS -X POST -H "Authorization: Bearer $(cat out/api-key)" -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H "Mcp-Name: $1" "$URL/mcp" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{$META,\"name\":\"$1\",\"arguments\":$2}}"; }
mcp_call dli_read "{\"path\":\"DBPAUTP0/PAUTSUM0/$ACCT\"}" > out/mcp.read 2>&1; show_out 300 < out/mcp.read
if grep -q "PA-ACCT-ID" out/mcp.read && grep -q 'PA-CREDIT-LIMIT' out/mcp.read; then ok "MCP: dli_read of account $ACCT, the copybook's fields, under the read-only key"; else fail "MCP dli_read: $(head -c 300 out/mcp.read)"; fi

# The card number is masked for the agent: a MASK statement in the view PSB (the field is PA-CARD-NUM of
# the copybook), then a restart. A statement is cut at column 71: the first line ends with a comma, X in
# column 72, and the next line continues in column 16.
python3 -I - <<'EOF2'
mask = "         MASK  DBDNAME=DBPAUTP0,SEGMENT=PAUTDTL1,FIELD=PA-CARD-NUM,".ljust(71) + "X\n" + " " * 15 + "HOW=(PARTIAL,4)\n"
s = open("out/view.psb").read()
i = s.index("         ROWS")
open("out/view.psb", "w").write(s[:i] + mask + s[i:])
EOF2
kill $SERVER 2>/dev/null; wait $SERVER 2>/dev/null
if start_server; then ok "oliviadb-server restarted with the masking view"; else fail "oliviadb-server restart: $(tail -3 out/server.log)"; exit 1; fi
show "curl -X POST $URL/mcp ... tools/call dli_read   # the authorizations, card number masked"
mcp_call dli_read "{\"path\":\"DBPAUTP0/PAUTSUM0/$ACCT/PAUTDTL1\",\"limit\":2}" > out/mcp.masked 2>&1
python3 -I -c '
import json, sys
for n in json.load(sys.stdin)["result"]["structuredContent"]["nodes"]: print(n["fields"]["PA-CARD-NUM"])' < out/mcp.masked > out/mcp.cards 2>&1; show_out 300 < out/mcp.cards
if [ "$(grep -Ec '^\*{12}[0-9]{4}$' out/mcp.cards)" = 2 ] && ! grep -q "$CARD" out/mcp.masked && [ "${CARD#????????????}" = "$(head -1 out/mcp.cards | tail -c 5)" ]; then
  ok "MCP: PA-CARD-NUM masked for the agent, the last four digits shown"
else
  fail "MCP mask: $(cat out/mcp.cards)"
fi

# 12. The purge program (CBPAUP0J.jcl: a BMP on PSBPAUTB, its SYSIN card). It deletes an account's
# authorizations, then the account summary after the GNP that ended with GE. IMS allows no call on
# the PCB between the Get and the DLET (IMS Application Programming: EXEC DLI Commands for CICS and
# IMS, DLET Command, Restrictions), so the DLET answers DJ and the program ends through its own
# 9999-ABEND. It has taken no checkpoint yet: its deletes are backed out.
show "echo 00,00001,00001,Y | oliviadb-dlirun --lib lib --module mod BMP,CBPAUP0C,PSBPAUTB   # CBPAUP0J.jcl"
echo '00,00001,00001,Y' | $RUN BMP,CBPAUP0C,PSBPAUTB > out/CBPAUP0C.out 2> out/CBPAUP0C.err
rc=$?
dtl() { get "/v1/dli/DBPAUTP0/PAUTSUM0/$ACCT/PAUTDTL1?limit=100" | python3 -I -c 'import json,sys; print(len(json.load(sys.stdin)["nodes"]))'; }
left=$(dtl 2>&1)
if [ $rc != 0 ] && grep -q 'EXEC DLI DLET: DL/I status DJ' out/CBPAUP0C.err && [ "$left" = 10 ]; then
  ok "CBPAUP0C: DJ on the summary DLET after a GNP that ended GE, exit $rc, its deletes backed out"
else
  fail "CBPAUP0C: exit $rc, $left details of account $ACCT: $(cat out/CBPAUP0C.err)"
fi

# 13. The store is consistent (the server must not hold it: stop it first).
kill $SERVER 2>/dev/null; wait $SERVER 2>/dev/null
show "oliviadb check --store store --lib lib"
if oliviadb check --store store --lib lib --ascii > out/check.out 2>&1 && grep -q 'result: clean' out/check.out; then
  ok "oliviadb check: clean"
else
  fail "oliviadb check: $(cat out/check.out)"
fi

[ $FAILED = 0 ] && echo "carddemo-ims: all checks passed" || echo "carddemo-ims: some checks FAILED"
exit $FAILED
