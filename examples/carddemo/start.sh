#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# AWS CardDemo's IMS batch programs on OliviaDB, built with your COBOL compiler.
#
#   bash start.sh [--as-published] CARDDEMO_DIR
#
#   CARDDEMO_DIR    a clone of https://github.com/aws-samples/aws-mainframe-modernization-carddemo
#                   at commit 59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e. Nothing in it is changed.
#   --as-published  build the purge program from AWS's file as it is (it ends with status DJ).
#
#   COBC            the compiler: GnuCOBOL 3.2 or later (`cobc`) or GCC COBOL (`gcobol`, Linux).
#                   Default: `cobc` if present, else `gcobol`. No compiler is installed for you.
#   OLIVIADB_HOME   an unpacked OliviaDB release; default: the release is downloaded and checked
#                   against its SHA256SUMS.
#   VERSION         the release to download (default below).
#
# It loads, unloads, purges (on a copy) and reads one account over MCP, as an AI agent does. The server of
# that last step listens on 127.0.0.1 only (PORT, default a free one) and is stopped at the end.
#
# Needs: bash, curl, tar, python3, and the compiler (with GnuCOBOL its libcob).
# Everything is written below ./olv-carddemo, which is made anew on every run.
set -euo pipefail

VERSION=${VERSION:-0.7.1}
CARDDEMO_SHA=59cc6c2fd7ebd7ef7925cad552a01a4b8b6e4d5e
MOD=app/app-authorization-ims-db2-mq
MANUAL=https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming_APIs.pdf

say() { printf '%s\n' "$*"; }
ok() { printf 'ok   %s\n' "$*"; }
die() { printf 'STOP %s\n' "$*" >&2; exit 1; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -c1-64; }

AS_PUBLISHED=
CD=
for a in "$@"; do
  case $a in
    --as-published) AS_PUBLISHED=1 ;;
    -*) die "unknown option $a (usage: bash start.sh [--as-published] CARDDEMO_DIR)" ;;
    *) CD=$a ;;
  esac
done
[ -n "$CD" ] && [ -d "$CD/$MOD" ] || die "name the CardDemo clone: bash start.sh CARDDEMO_DIR
     git clone https://github.com/aws-samples/aws-mainframe-modernization-carddemo.git carddemo
     git -C carddemo checkout -q $CARDDEMO_SHA"
CD=$(cd "$CD" && pwd)
SELF=$(cd "$(dirname "$0")" && pwd)
for t in curl tar python3; do command -v $t >/dev/null || die "$t is not installed"; done

# --- the compiler --------------------------------------------------------------------------------
COBC=${COBC:-}
if [ -z "$COBC" ]; then
  for c in cobc gcobol; do command -v $c >/dev/null && { COBC=$c; break; }; done
fi
[ -n "$COBC" ] && command -v "$COBC" >/dev/null || die "no COBOL compiler found${COBC:+ ($COBC)}. Install one and run again:
     GnuCOBOL 3.2 or later: apt install gnucobol (Debian 13 or later), brew install gnucobol (macOS)
     GCC COBOL (Linux):     your distribution's gcobol package; choose it with COBC=gcobol"
BANNER=$("$COBC" --version 2>&1 | head -1)
case $BANNER in
  *GnuCOBOL*)
    KIND=gnucobol
    V=${BANNER##* }
    case $V in [012].*|3.[01]|3.[01].*|3.[01]-*) die "GnuCOBOL $V is too old: 3.2 or later is needed" ;; esac ;;
  *[Gg][Cc][Oo][Bb][Oo][Ll]*) KIND=gcobol; [ "$(uname -s)" = Linux ] || die "gcobol is supported here on Linux only" ;;
  *) die "$COBC is neither GnuCOBOL nor gcobol: $BANNER" ;;
esac
say "compiler: $BANNER"

W=$PWD/olv-carddemo
if [ -e "$W" ] && [ ! -e "$W/.made-by-start.sh" ]; then die "$W exists and was not made by this script"; fi
rm -rf "$W"; mkdir -p "$W"; : > "$W/.made-by-start.sh"
cd "$W"
mkdir -p lib cpy cbl data mod store out

# gcobol: ACCEPT FROM DAY into an item that does not start its group. CardDemo's purge program
# does this; a compiler that gets it wrong deletes nothing and still ends normally.
if [ $KIND = gcobol ]; then
  cat > out/probe.cbl <<'PROBE'
       IDENTIFICATION DIVISION.
       PROGRAM-ID. PROBE.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01  ALONE                PIC 9(05).
       01  DATES.
           05 FILLER            PIC X(03).
           05 CURRENT-DATE-6    PIC 9(06).
           05 CURRENT-YYDDD     PIC 9(05).
       PROCEDURE DIVISION.
           ACCEPT ALONE FROM DAY
           ACCEPT CURRENT-DATE-6 FROM DATE
           ACCEPT CURRENT-YYDDD FROM DAY
           IF CURRENT-YYDDD = ALONE
              DISPLAY 'OK'
           ELSE
              DISPLAY 'WRONG ' CURRENT-YYDDD ' FOR ' ALONE
           END-IF
           GOBACK.
PROBE
  "$COBC" -o out/probe out/probe.cbl > out/probe.log 2>&1 || die "$COBC cannot compile a test program: $(head -3 out/probe.log)"
  p=$(./out/probe)
  [ "$p" = OK ] || die "this gcobol writes a wrong date with ACCEPT ... FROM DAY into a group item ($p): CardDemo's purge would delete nothing and report success. It needs gcobol 17."
  ok "gcobol: ACCEPT FROM DAY into a group item is right"
fi

# --- OliviaDB ------------------------------------------------------------------------------------
if [ -z "${OLIVIADB_HOME:-}" ]; then
  case $(uname -s)-$(uname -m) in
    Linux-x86_64) T=x86_64-unknown-linux-gnu ;;
    Linux-aarch64|Linux-arm64) T=aarch64-unknown-linux-gnu ;;
    Darwin-arm64) T=aarch64-apple-darwin ;;
    Darwin-x86_64) T=x86_64-apple-darwin ;;
    *) die "no OliviaDB release for $(uname -s) $(uname -m)" ;;
  esac
  N=oliviadb-v$VERSION-$T
  URL=https://github.com/OliviaDB/oliviadb/releases/download/v$VERSION
  say "downloading $URL/$N.tar.gz"
  curl -fsSL --retry 3 -o out/$N.tar.gz "$URL/$N.tar.gz" || die "no release archive $URL/$N.tar.gz"
  curl -fsSL --retry 3 -o out/SHA256SUMS "$URL/SHA256SUMS" || die "no $URL/SHA256SUMS"
  want=$(grep " \(\./\)\{0,1\}$N.tar.gz\$" out/SHA256SUMS | cut -c1-64)
  [ -n "$want" ] && [ "$(sha256 out/$N.tar.gz)" = "$want" ] || die "$N.tar.gz does not match SHA256SUMS"
  tar -xzf out/$N.tar.gz
  OLIVIADB_HOME=$W/$N
  ok "OliviaDB $VERSION ($T), checked against SHA256SUMS"
fi
OLIVIADB_HOME=$(cd "$OLIVIADB_HOME" && pwd)
export PATH=$OLIVIADB_HOME:$PATH
for t in oliviadb oliviadb-server oliviadb-dlirun oliviadb-cobc oliviadb-dlipp; do [ -x "$OLIVIADB_HOME/$t" ] || die "$OLIVIADB_HOME has no $t"; done
if [ $KIND = gcobol ]; then
  grep -q __gg__call_parameter_count "$OLIVIADB_HOME"/liboliviadb_dli.so ||
    die "the OliviaDB in $OLIVIADB_HOME cannot run gcobol programs: use a release later than 0.6.8"
fi

# --- CardDemo, checked ---------------------------------------------------------------------------
while read -r sum f; do
  [ -f "$CD/$MOD/$f" ] || die "$CD/$MOD/$f is missing"
  [ "$(sha256 "$CD/$MOD/$f")" = "$sum" ] || die "$f differs from commit $CARDDEMO_SHA: git -C $CD checkout $CARDDEMO_SHA"
  case $f in ims/*) cp "$CD/$MOD/$f" lib/ ;; cbl/*) cp "$CD/$MOD/$f" cbl/ ;; cpy/*) cp "$CD/$MOD/$f" cpy/ ;; esac
done <<'FILES'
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
13c409d1b14b52c4d334c9297aaa7dafa209901569f809127f3831d780722e33 cbl/DBUNLDGS.CBL
309468a5c4745f92c6dcf6ed28b396334b2f131ced78eb43eda962a63d2b174e cbl/CBPAUP0C.cbl
bb6eea3270e29ba465147652faea25923588ff3be57a4fc800fbc4b7a26fff29 cpy/CIPAUSMY.cpy
5d67c37c828dc2278339cdd1902a14305799a773d999a329e30c0801e9c80077 cpy/CIPAUDTY.cpy
5ea447d14d95fd603c6ab0cf8405f130540b10e41ffea40eb85b8de3daa6e13b cpy/IMSFUNCS.cpy
a8fa31077ee1c72e2a97e2e39d7911df6b5e6e75ab5fec5ea86aa5143e36c9cf cpy/PAUTBPCB.CPY
5bb13aa1fe948ba79e211725e4ebe24f34e8d00da0641a4b75108403a07da34f cpy/PASFLPCB.CPY
616e5d500d4a4c8e9ba63016c1b93ede555130b8c61d78199a84387dc809073a cpy/PADFLPCB.CPY
FILES
ok "CardDemo $CARDDEMO_SHA: 4 DBDs, 4 PSBs, 4 programs and their copybooks, unchanged"

# --- the one overlay -----------------------------------------------------------------------------
# The sample's one change to CardDemo, on a copy of the source: the purge gets its summary segment
# again before the DLET. --as-published builds AWS's file instead, and it ends with status DJ. This
# note is kept here and in what the script prints, not in the documentation.
PURGE=cbl/CBPAUP0C.cbl
if [ -z "$AS_PUBLISHED" ]; then
  say
  say "overlay: a copy of cbl/CBPAUP0C.cbl gets the summary segment again before it deletes it."
  say "  Why: the program issues GNP calls on the PCB between its Get of the summary and the DLET."
  say "  IMS 13, Application Programming APIs (SC19-3647), DLET command, Restrictions: \"You cannot"
  say "  issue any commands using the same PCB between the retrieval command and the DLET command\"."
  say "  $MANUAL"
  say "  AWS's file is not changed; --as-published builds it as it is."
  PURGE=cbl/CBPAUP0C.overlay.cbl
  python3 -I - cbl/CBPAUP0C.cbl $PURGE <<'PY'
import sys
src, dst = sys.argv[1:]
lines = open(src, "rb").read().decode("latin-1").splitlines(keepends=True)
i = [n for n, l in enumerate(lines) if "EXEC DLI DLET USING PCB(PAUT-PCB-NUM)" in l][1]
nl = "\r\n" if lines[i].endswith("\r\n") else "\n"
add = ["      * Overlay: the GNP calls above moved on this PCB, so the",
       "      * summary is got again (with hold) before it is deleted.",
       "            EXEC DLI GU USING PCB(PAUT-PCB-NUM)",
       "                 SEGMENT (PAUTSUM0)",
       "                 INTO (PENDING-AUTH-SUMMARY)",
       "                 WHERE (ACCNTID = PA-ACCT-ID)",
       "            END-EXEC",
       ""]
lines[i:i] = [a + nl for a in add]
open(dst, "wb").write("".join(lines).encode("latin-1"))
PY
  diff -u cbl/CBPAUP0C.cbl $PURGE | tr -d '\r' || true
fi

# --- build ---------------------------------------------------------------------------------------
say
build() { # program, source
  local log=out/$1.compile
  if [ $KIND = gnucobol ]; then
    say "\$ oliviadb-cobc --dbd lib -m -o mod/$1.so -I cpy $2"
    OLIVIADB_COBC=$COBC oliviadb-cobc --dbd lib -m -o mod/$1.so -I cpy $2 > $log 2>&1 || { cat $log >&2; die "$1 does not compile"; }
  else
    local src=$2 dialect=
    if grep -q 'EXEC DLI' $2; then
      say "\$ oliviadb-dlipp --dbd lib -o cbl/$1.pp.cbl $2"
      oliviadb-dlipp --dbd lib -o cbl/$1.pp.cbl $2 > $log 2>&1 || { cat $log >&2; die "$1: EXEC DLI translation failed"; }
      src=cbl/$1.pp.cbl dialect="-dialect ibm"
    fi
    say "\$ $COBC -shared -fPIC${dialect:+ $dialect} -o mod/$1.so -I cpy $src"
    "$COBC" -shared -fPIC $dialect -o mod/$1.so -I cpy $src > $log 2>&1 || { cat $log >&2; die "$1 does not compile"; }
  fi
}
build PAUDBLOD cbl/PAUDBLOD.CBL
build PAUDBUNL cbl/PAUDBUNL.CBL
build DBUNLDGS cbl/DBUNLDGS.CBL
build CBPAUP0C $PURGE
ok "4 programs built with $COBC"

# --- data ----------------------------------------------------------------------------------------
GEN=$SELF/../../tools/carddemo-ims/gen_data.py
if [ ! -f "$GEN" ]; then
  GEN=$W/out/gen_data.py
  curl -fsSL --retry 3 -o "$GEN" https://raw.githubusercontent.com/OliviaDB/oliviadb/v$VERSION/tools/carddemo-ims/gen_data.py || die "cannot fetch gen_data.py"
  [ "$(sha256 "$GEN")" = 80378025814fbe67d6ef1124a8de48d1bb25dd697ec0408a4912d209b1b8ec28 ] || die "gen_data.py of v$VERSION is not the file this script was tested with"
fi
python3 -I "$GEN" gen data "$(date +%y%j)" > out/gen.out || die "sample data was not written"
say
say "sample data in the layouts of CardDemo's copybooks (not AWS's own data file, an IMS unload"
say "that the open-source OliviaDB does not read): $(tr '\n' ' ' < out/gen.out)"

# --- run -----------------------------------------------------------------------------------------
run() { # name, PARM, extra arguments of the runner
  local n=$1 parm=$2; shift 2
  say "\$ oliviadb-dlirun --lib lib --module mod${*:+ $*} $parm"
  DD_INFILE1=data/ROOT.FILEO INFILE1=data/ROOT.FILEO DD_INFILE2=data/CHILD.FILEO INFILE2=data/CHILD.FILEO \
  DD_OUTFIL1=out/OUTFIL1 OUTFIL1=out/OUTFIL1 DD_OUTFIL2=out/OUTFIL2 OUTFIL2=out/OUTFIL2 \
    oliviadb-dlirun --store store --lib lib --module mod "$@" $parm > out/$n.out 2> out/$n.err
}
failed() { tail -5 out/$1.out out/$1.err >&2; die "$1: $2"; }
dump() { oliviadb extract --store store.purge --lib lib --dbd DBPAUTP0 --out out/$1.jsonl 2> out/$1.err || failed $1 "cannot read the database back"; }

say
run load BMP,PAUDBLOD,PSBPAUTB || failed load "PAUDBLOD ended with $?"
r=$(grep -c '^ROOT INSERT SUCCESS' out/load.out || true)
c=$(grep -c '^CHILD SEGMENT INSERTED SUCCESS' out/load.out || true)
[ "$r" = 22 ] && [ "$c" = 202 ] || failed load "$r roots and $c details inserted, not 22 and 202"
ok "PAUDBLOD loaded 22 accounts and 202 authorizations"
run unload DLI,PAUDBUNL,PAUTBUNL || failed unload "PAUDBUNL ended with $?"
cmp out/OUTFIL1 data/expect.OUTFIL1 && cmp out/OUTFIL2 data/expect.OUTFIL2 || failed unload "the unload differs from the input"
ok "PAUDBUNL unloaded them: both files are byte for byte what the input says"
run gsam DLI,DBUNLDGS,DLIGSAMP --out PASFILOP=out/PASFILOP --out PADFILOP=out/PADFILOP || failed gsam "DBUNLDGS ended with $?"
[ -s out/PASFILOP ] && cmp out/PADFILOP data/expect.PADFILOP || failed gsam "the GSAM unload differs from the input"
ok "DBUNLDGS wrote them to GSAM data sets: the details are byte for byte the input's"

cp -R store store.purge
say
say "the purge runs on a copy of the store, so that the loaded data stays for the last step"
dump before
say "\$ echo 00,00001,00001,Y | oliviadb-dlirun ... BMP,CBPAUP0C,PSBPAUTB   # the parameter card of CBPAUP0J.jcl"
rc=0
echo '00,00001,00001,Y' | oliviadb-dlirun --store store.purge --lib lib --module mod BMP,CBPAUP0C,PSBPAUTB > out/purge.out 2> out/purge.err || rc=$?
dump after
if [ -n "$AS_PUBLISHED" ]; then
  [ $rc != 0 ] && grep -q 'DL/I status DJ' out/purge.err && cmp -s <(tail -n +2 out/before.jsonl) <(tail -n +2 out/after.jsonl) ||
    failed purge "expected status DJ and an unchanged database, got exit $rc"
  say "DJ   CBPAUP0C as AWS publishes it stops at its DLET with status DJ (exit $rc); its deletes are"
  say "     backed out. This is what the DL/I rule above requires: the purge has NOT run."
else
  [ $rc = 0 ] && ! grep -q ABEND out/purge.out && [ "$(wc -l < out/after.jsonl | tr -d ' ')" = 1 ] ||
    failed purge "the purge ended with $rc and left $(($(wc -l < out/after.jsonl) - 1)) records"
  grep '^# ' out/purge.out | sed 's/^/     /'
  ok "CBPAUP0C purged the expired authorizations (all of them: the card says 0 days); the database is empty"
fi
oliviadb check --store store.purge --lib lib --ascii > out/check.out 2>&1 && grep -q 'result: clean' out/check.out || failed check "oliviadb check did not report a clean store"
ok "oliviadb check: clean"

# --- the same records, for an agent --------------------------------------------------------------
# A server on the loaded store, read by one MCP call (tool dli_read) under a view PSB that may only
# read, and that shows the last four digits of the card number.
say
say "what PAUDBLOD wrote, read the way an AI agent reads it: MCP (tool dli_read), under a read-only view PSB"
echo '{"segments": {"PAUTSUM0": {"copybook": "CIPAUSMY"}, "PAUTDTL1": {"copybook": "CIPAUDTY"}}}' > out/copybooks.json
oliviadb codegen java --dbd lib --psb lib --copybooks cpy --copybook-map out/copybooks.json --package demo.carddemo \
  --out out/java --emit-json out/mapping.json > out/codegen.out 2>&1 || failed codegen "the copybooks were not read"
python3 -I - > out/view.psb <<'PY'
def card(s, more=False):
    print((s.ljust(71) + "X") if more else s)
card("         PCB   TYPE=DB,DBDNAME=DBPAUTP0,PROCOPT=G,KEYLEN=14")
card("         SENSEG NAME=PAUTSUM0,PARENT=0")
card("         SENSEG NAME=PAUTDTL1,PARENT=PAUTSUM0")
card("         PSBGEN LANG=COBOL,PSBNAME=PAUVIEW")
card("         ROWS  DBDNAME=DBPAUTP0,ALL=YES")
card("         MASK  DBDNAME=DBPAUTP0,SEGMENT=PAUTDTL1,FIELD=PA-CARD-NUM,", True)
card(" " * 15 + "HOW=(PARTIAL,4)")
card("         END")
PY
PORT=${PORT:-$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')}
(umask 077; python3 -I -c 'import secrets; print(secrets.token_hex(24))' > out/api-key)
mkdir -p server
cat > out/config.json <<CFG
{"listen": "127.0.0.1:$PORT", "dir": "$W/server",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < out/api-key)", "tenant": "demo", "principal": "agent", "scopes": ["read"]}],
 "dli": {"store": "$W/store", "library": "$W/lib", "runtime": "ascii-be", "mapping": "$W/out/mapping.json",
         "views": {"agent": "$W/out/view.psb"}}}
CFG
say "\$ oliviadb-server --config out/config.json"
oliviadb-server --config out/config.json > out/server.log 2>&1 &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
up=0
for _ in $(seq 150); do curl -fsS "http://127.0.0.1:$PORT/readyz" >/dev/null 2>&1 && { up=1; break; }; sleep 0.2; done
[ $up = 1 ] || failed server "oliviadb-server did not start: $(tail -3 out/server.log)"
META='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}'
dli_read() { # path
  curl -fsS -X POST -H "Authorization: Bearer $(cat out/api-key)" -H 'Content-Type: application/json' \
    -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/call' -H 'Mcp-Name: dli_read' "http://127.0.0.1:$PORT/mcp" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{$META,\"name\":\"dli_read\",\"arguments\":{\"path\":\"$1\"}}}"
}
say "\$ MCP tools/call dli_read  DBPAUTP0/PAUTSUM0/1  and  DBPAUTP0/PAUTSUM0/1/PAUTDTL1"
dli_read DBPAUTP0/PAUTSUM0/1 > out/mcp.root || failed mcp "dli_read failed"
dli_read DBPAUTP0/PAUTSUM0/1/PAUTDTL1 > out/mcp.details || failed mcp "dli_read failed"
python3 -I - out/mcp.root out/mcp.details <<'PY' || failed mcp "the MCP read is not what was loaded"
import json, sys
root, details = (json.load(open(p))["result"]["structuredContent"] for p in sys.argv[1:])
f, nodes = root["fields"], details["nodes"]
print("     account %s   credit limit %s, balance %s, %s approved, %s declined" % (
    f["PA-ACCT-ID"], f["PA-CREDIT-LIMIT"], f["PA-CREDIT-BALANCE"], f["PA-APPROVED-AUTH-CNT"], f["PA-DECLINED-AUTH-CNT"]))
for i, n in enumerate(nodes[:5]):
    d = n["fields"]
    assert d["PA-CARD-NUM"].startswith("*" * 12), "card number not masked"
    print("     %s %s  card %s  %-22s %9s" % ("└──" if i == len(nodes[:5]) - 1 and len(nodes) <= 5 else "├──",
          d["PA-AUTH-ORIG-DATE"], d["PA-CARD-NUM"][-8:], d["PA-MERCHANT-NAME"].strip(), d["PA-TRANSACTION-AMT"]))
if len(nodes) > 5:
    print("     └── %d more authorizations" % (len(nodes) - 5))
assert len(nodes) == int(f["PA-APPROVED-AUTH-CNT"]) + int(f["PA-DECLINED-AUTH-CNT"])
PY
kill $SERVER 2>/dev/null || true; wait $SERVER 2>/dev/null || true
ok "over MCP the account COBOL wrote: the field names of the copybooks, card numbers masked, read only"

say
say "not run: CardDemo's CICS programs and screens (COPAUS0C, COPAUS1C, COPAUS2C, COPAUA0C), its Db2"
say "and MQ parts and the base application's VSAM batch. OliviaDB has no CICS."
say "done. Sources as built, output and the store are in $W"
