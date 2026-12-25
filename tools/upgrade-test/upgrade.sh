#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Upgrade test: the published release OLD, then the build under test, on one data directory.
#
# usage: upgrade.sh OLD_VERSION NEW_DIR WORKDIR
#   OLD_VERSION  a published release (0.4.0): its GitHub Release archive for this host is
#                downloaded and unpacked (OLIVIADB_OLD_DIR: an unpacked archive to use instead)
#   NEW_DIR      the build under test laid out as a release archive: oliviadb-server, oliviadb,
#                liboliviadb_dli.(so|dylib) and oliviadb_dli.h side by side (tools/release-smoke/
#                local-stage.sh makes one; `new-dir.sh TARGET_DIR DIR` here assembles one from a
#                cargo target directory)
#   WORKDIR      scratch (recreated)
#
# What it does, in order (each line of output is "ok" or "FAIL"):
#   1. OLD starts on a new directory (an aggregate schema, the native protocol, a DL/I store);
#      upgrade_check.py write: aggregates with children and decimals, agent memory, a vector
#      index's records, one approved and one pending proposal; dli_upgrade write: DL/I
#      segments through the server (C ABI 14 client mode).
#   2. OLD stops. NEW starts on the same directory. upgrade_check.py verify and dli_upgrade
#      verify: every item reads back as written, the pending proposal is approved by NEW and
#      every kind of write works again; `oliviadb check --server-dir` is clean.
#      Before NEW starts, a start with the backup place taken must FAIL and leave the directory as it
#      was (the backup is the way back and has to exist before the level is raised); NEW's own start
#      then makes the pre-upgrade backup (`upgrade_backup`), which must exist and be logged.
#   3. The memory directory's format mark (memory/FORMAT, docs/operations.md "Upgrade a
#      version") names NEW's version after NEW has run on it.
#   4. NEW restarts (level 2: no second backup), stops. The pre-upgrade backup is restored with OLD's
#      `oliviadb restore` and OLD starts on the restore and reads everything it wrote (the way back,
#      docs/upgrade-0.5.md). OLD started again on the upgraded directory must REFUSE, naming the version
#      that wrote it (the rule of docs/operations.md: never start the previous binaries on the
#      directory the new version has run on), and must not have changed the data.
# Exit status 1 when anything failed.
set -uo pipefail
OLD=${1:?usage: upgrade.sh OLD_VERSION NEW_DIR WORKDIR}
NEWDIR=$(cd "${2:?}" && pwd)
mkdir -p "${3:?}"
WORK=$(cd "$3" && pwd)
HERE=$(cd "$(dirname "$0")" && pwd)
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) TARGET=aarch64-apple-darwin; LIBEXT=dylib ;;
  Darwin-x86_64) TARGET=x86_64-apple-darwin; LIBEXT=dylib ;;
  Linux-x86_64) TARGET=x86_64-unknown-linux-gnu; LIBEXT=so ;;
  Linux-aarch64) TARGET=aarch64-unknown-linux-gnu; LIBEXT=so ;;
  *) echo "unknown host" >&2; exit 2 ;;
esac
failed=0
ok() { echo "ok   $*"; }
fail() { echo "FAIL $*"; failed=1; }
run() { # name, command...: ok/FAIL by exit status, output in $WORK/logs
  local n=$1 log
  shift
  mkdir -p "$WORK/logs"
  log=$WORK/logs/$(printf '%s' "$n" | tr -c 'A-Za-z0-9._-' '_').log
  if "$@" > "$log" 2>&1; then ok "$n"; else tail -12 "$log"; fail "$n ($log)"; fi
}
PID=
stop() { [ -n "$PID" ] && { kill "$PID" 2>/dev/null; wait "$PID" 2>/dev/null; }; PID=; }
trap stop EXIT

rm -rf "$WORK/data" "$WORK/dli" "$WORK/logs"
mkdir -p "$WORK/lib" "$WORK/keys" "$WORK/logs"
if [ -n "${OLIVIADB_OLD_DIR:-}" ]; then OLDDIR=$(cd "$OLIVIADB_OLD_DIR" && pwd)
else
  OLDDIR=$WORK/old/oliviadb-v$OLD-$TARGET
  if [ ! -x "$OLDDIR/oliviadb-server" ]; then # downloaded once, kept for the next run
    rm -rf "$WORK/old" && mkdir -p "$WORK/old" && cd "$WORK/old" &&
      curl -fsSL -o a.tar.gz "https://github.com/OliviaDB/oliviadb/releases/download/v$OLD/oliviadb-v$OLD-$TARGET.tar.gz" &&
      tar -xzf a.tar.gz || { fail "download of the $OLD archive"; exit 1; }
  fi
fi
for d in "$OLDDIR" "$NEWDIR"; do
  for f in oliviadb-server oliviadb oliviadb_dli.h liboliviadb_dli.$LIBEXT; do
    [ -e "$d/$f" ] || { fail "$d has no $f"; exit 1; }
  done
done
# The servers have no --version: the release archive's oliviadb-lsp does; the build under test
# is the workspace version (OLIVIADB_NEW_VERSION overrides).
OLDV=$OLD
NEW=${OLIVIADB_NEW_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$HERE/../../Cargo.toml" | head -1)}
[ -x "$NEWDIR/oliviadb-lsp" ] && NEW=$("$NEWDIR/oliviadb-lsp" --version | awk '{print $2}')
echo "upgrade test: $OLDV -> $NEW"
if [ "$OLDV" = "$NEW" ]; then
  # A build before the version bump: the format mark and the refusal below cannot tell the two apart.
  [ "${OLIVIADB_UPGRADE_ALLOW_SAME:-}" = 1 ] || { fail "old and new are both $NEW (set OLIVIADB_NEW_VERSION, or OLIVIADB_UPGRADE_ALLOW_SAME=1 for a build before the bump)"; exit 1; }
fi

# The DL/I library of the quickstart (docs/dli-quickstart.md), the keys, the certificate.
cat > "$WORK/lib/PARTDB.dbd" <<'DBD'
         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=DESC,BYTES=14,START=7
         SEGM  NAME=STOCK,PARENT=PART,BYTES=10
         FIELD NAME=(LOC,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=6,START=5
         DBDGEN
         FINISH
         END
DBD
cat > "$WORK/lib/PARTPSB.psb" <<'PSB'
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB
         END
PSB
cp "$HERE/upgrade.olv" "$WORK/upgrade.olv"
cd "$WORK" || exit 1
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj /CN=localhost \
  -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
  -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
(umask 077; for k in planner catalog advisor reviewer loader batch ops; do openssl rand -hex 24 > "keys/$k.key"; done)
hk() { "$NEWDIR/oliviadb-server" --hash-key - < "keys/$1.key"; }
cfg() { # the one configuration both releases read (UPG: the extra keys of the new build's start)
  cat > config.json <<EOC
{"listen": "127.0.0.1:38443", "native_listen": "127.0.0.1:37655", "dir": "data", "schema": "upgrade.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
  {"sha256": "$(hk planner)", "tenant": "acme", "principal": "planner", "profiles": ["read","memory"]},
  {"sha256": "$(hk catalog)", "tenant": "acme", "principal": "catalog", "profiles": ["read","memory"]},
  {"sha256": "$(hk advisor)", "tenant": "acme", "principal": "advisor", "profiles": ["read","memory"]},
  {"sha256": "$(hk reviewer)", "tenant": "acme", "principal": "reviewer", "profiles": ["read","memory"]},
  {"sha256": "$(hk loader)", "tenant": "acme", "principal": "loader", "profiles": ["read","memory"]},
  {"sha256": "$(hk batch)", "tenant": "acme", "principal": "batch", "profiles": ["read","memory"]},
  {"sha256": "$(hk ops)", "tenant": "acme", "principal": "ops", "profiles": ["admin"]}],
 ${UPG:-}
 "dli": {"store": "dli", "library": "lib", "runtime": "ascii-le", "programs": {"grants": {"batch": ["PARTPSB"]}}}}
EOC
}
start() { # NAME DIR: the server of DIR on the shared directory; ready or not within 40 s
  "$2/oliviadb-server" --config config.json > "logs/server-$1.log" 2>&1 &
  PID=$!
  for _ in $(seq 200); do
    curl -fsS --cacert server.pem https://localhost:38443/readyz >/dev/null 2>&1 && return 0
    kill -0 "$PID" 2>/dev/null || { PID=; return 1; }
    sleep 0.2
  done
  return 1
}
checks() { # NAME DIR MODE: the data program and the DL/I program of DIR's release
  local n=$1 d=$2 mode=$3
  export OLIVIADB_URL=https://localhost:38443 OLIVIADB_CA_FILE=$WORK/server.pem KEYS=$WORK/keys
  run "$n-data-$mode" python3 -I "$HERE/upgrade_check.py" "$mode"
  run "$n-dli-build" cc -Wall -o "dli_upgrade-$n" "$HERE/dli_upgrade.c" -I "$d" -L "$d" -loliviadb_dli -Wl,-rpath,"$d"
  run "$n-dli-$mode" env OLIVIADB_DLI_SERVER=localhost:37655 OLIVIADB_DLI_KEY_FILE="$WORK/keys/batch.key" OLIVIADB_DLI_CA_FILE="$WORK/server.pem" "./dli_upgrade-$n" "$mode" lib
}

# 1. the old release writes
cfg
run "old-schema-check" "$OLDDIR/oliviadb" schema check upgrade.olv
if start old "$OLDDIR"; then ok "old $OLDV starts on a new directory"; checks old "$OLDDIR" write
else tail -5 logs/server-old.log; fail "old $OLDV did not start"; exit 1; fi
stop
# The documented way back (docs/operations.md, Upgrade a version, step 1): a backup of the
# directory taken with the old release before the new one touches it.
rm -rf backup-old
run "old-backup" "$OLDDIR/oliviadb" backup --server-dir data --out backup-old
FORMAT_OLD=$(cat data/memory/FORMAT 2>/dev/null || echo none)
echo "format mark after $OLDV: $FORMAT_OLD"
(cd data && find . -type f | sort | xargs shasum 2>/dev/null) > files-old.txt
# The format level the build under test writes (the workspace's FORMAT) and the level the old directory
# has. A release that already writes the same level (0.5.0 and later: level 2, docs/operations.md,
# Upgrade a version) needs no upgrade step: the new build starts on its directory as it is, no backup is
# asked for and none is made, and the old release is not refused (same level), so the way back is the
# backup taken before, restored. A directory without a mark (0.4.0 and earlier) or at a lower level is
# the upgrade the steps below test: refusal of a plain start, the backup, the mark, the old release's refusal.
NEWLEVEL=$(sed -n 's/^pub const FORMAT: u64 = \([0-9]*\);.*/\1/p' "$HERE/../../open/crates/oliviadb-memory/src/format.rs")
OLDLEVEL=$(printf '%s' "$FORMAT_OLD" | sed -n 's/.*"oliviadb_format": *\([0-9]*\).*/\1/p')
SAME=0
[ -n "$NEWLEVEL" ] && [ "$OLDLEVEL" = "$NEWLEVEL" ] && SAME=1
echo "format level: old ${OLDLEVEL:-none}, new ${NEWLEVEL:-unknown}$([ "$SAME" = 1 ] && echo ' (same level: no upgrade step)')"

if [ "$SAME" = 1 ]; then
# 2. (same level) the new build starts on the old directory as it is: no upgrade keys, no backup.
UPG=
cfg
if start new "$NEWDIR"; then ok "new $NEW starts on the directory of $OLDV without an upgrade step (same format level)"; checks new "$NEWDIR" verify
  run "new-check-server-dir" "$NEWDIR/oliviadb" check --server-dir data --online
else tail -8 logs/server-new.log; fail "new $NEW did not start on the directory of $OLDV"; fi
stop
[ ! -e pre-upgrade-backup ] && ok "no pre-upgrade backup was made (none is needed at the same level)" || fail "a pre-upgrade backup was made at the same format level"

else
# 2. the new build reads and writes. First a start whose backup cannot be made (its place is
# taken) must fail and leave the directory exactly as the old release left it.
# A plain start on the old directory must refuse, name the way to upgrade on purpose, and leave the
# directory exactly as it was: no backup, no raised mark (issue 300).
UPG=
(cd data && find . -type f -not -name 'LOCK' | sort | xargs shasum 2>/dev/null) > files-before-unasked.txt
cfg
if start new_unasked "$NEWDIR"; then fail "new $NEW started on the old directory without being asked to upgrade it"; stop
else
  if grep -q "oliviadb upgrade --server-dir" logs/server-new_unasked.log && grep -q -- "--upgrade-format" logs/server-new_unasked.log; then ok "new $NEW refuses to upgrade the directory by starting, and names how to do it"
  else tail -5 logs/server-new_unasked.log; fail "new $NEW refused, but the log does not name the way (oliviadb upgrade, --upgrade-format)"; fi
  (cd data && find . -type f -not -name 'LOCK' | sort | xargs shasum 2>/dev/null) > files-after-unasked.txt
  diff -q files-before-unasked.txt files-after-unasked.txt >/dev/null && ok "the refused start left the directory as it was" || fail "the refused start changed the directory"
fi
UPG='"upgrade_format": true, "upgrade_backup": "pre-upgrade-backup",'
mkdir -p pre-upgrade-backup
(cd data && find . -type f -not -name 'LOCK' | sort | xargs shasum 2>/dev/null) > files-before-new.txt
cfg
if start new0 "$NEWDIR"; then fail "new $NEW started although the pre-upgrade backup could not be made"; stop
else
  if grep -q "no backup could be made" logs/server-new0.log; then ok "new $NEW refuses to start when the backup cannot be made"
  else tail -5 logs/server-new0.log; fail "new $NEW did not start, but its message does not say the backup failed"; fi
fi
[ -f data/memory/FORMAT ] && [ "$FORMAT_OLD" = none ] && fail "the failed start wrote a format mark"
(cd data && find . -type f -not -name 'LOCK' | sort | xargs shasum 2>/dev/null) > files-after-new0.txt
if diff -q files-before-new.txt files-after-new0.txt >/dev/null; then ok "the failed start changed no file of the directory"; else fail "the failed start changed files"; diff files-before-new.txt files-after-new0.txt | head -5; fi
rmdir pre-upgrade-backup
if start new "$NEWDIR"; then ok "new $NEW starts on the directory of $OLDV"; checks new "$NEWDIR" verify
  run "new-check-server-dir" "$NEWDIR/oliviadb" check --server-dir data --online
else tail -8 logs/server-new.log; fail "new $NEW did not start on the directory of $OLDV"; fi
stop
if [ -f pre-upgrade-backup/BACKUP.json ] && grep -q "pre-upgrade-backup" logs/server-new.log; then ok "new $NEW made the pre-upgrade backup and logged where it went"
else fail "no pre-upgrade backup at pre-upgrade-backup, or its place is not in the log"; fi
if [ "$FORMAT_OLD" = none ] && [ -f pre-upgrade-backup/FORMAT ]; then fail "the backup of an unmarked directory holds a mark"; fi
run "new-backup-check" "$NEWDIR/oliviadb" restore --backup pre-upgrade-backup --server-dir data-pre-restored
(cd pre-upgrade-backup && find . -type f | sort | xargs shasum 2>/dev/null) > backup-sums.txt
# a second start (level 2) takes no backup: the place is taken, and the start must still work
if start new2 "$NEWDIR"; then ok "new $NEW starts again without a second backup"; else tail -5 logs/server-new2.log; fail "new $NEW did not start again on the upgraded directory"; fi
stop
(cd pre-upgrade-backup && find . -type f | sort | xargs shasum 2>/dev/null) > backup-sums2.txt
diff -q backup-sums.txt backup-sums2.txt >/dev/null && ok "the pre-upgrade backup is unchanged" || fail "the pre-upgrade backup changed"

fi

# 3. the format mark
FORMAT_NEW=$(cat data/memory/FORMAT 2>/dev/null || echo none)
echo "format mark after $NEW: $FORMAT_NEW"
if printf '%s' "$FORMAT_NEW" | grep -q "\"written_by\": *\"$NEW\""; then ok "the format mark names $NEW"
else fail "the format mark is not upgraded: it should name written_by $NEW ($FORMAT_NEW)"; fi

# 4. the old release again on the upgraded directory. A release that knows the format mark
# refuses it, naming the version that wrote it (docs/operations.md, Upgrade a version). A
# release that predates the mark (0.4.0: the mark is new after it, the page says so) cannot
# refuse; for it the way back is the backup taken before the upgrade, restored into a new
# directory, which must start the old release and read everything it wrote.
(cd data && find . -type f -not -name 'LOCK' | sort | xargs shasum 2>/dev/null) > files-new.txt
UPG= # the old release's configuration has no upgrade keys
cfg
if [ "$SAME" != 1 ] && strings "$OLDDIR/oliviadb-server" | grep -q oliviadb_format; then
  if start old2 "$OLDDIR"; then
    fail "old $OLDV started again on the directory $NEW has run on: it must refuse (docs/operations.md, Upgrade a version)"
    stop
  else
    if grep -q "$NEW" logs/server-old2.log && grep -qi "written by\|newer\|restore" logs/server-old2.log; then ok "old $OLDV refuses the upgraded directory and names $NEW"
    else tail -5 logs/server-old2.log; fail "old $OLDV exited, but its message does not say why (it should name $NEW and what to do)"; fi
  fi
  (cd data && find . -type f -not -name 'LOCK' | sort | xargs shasum 2>/dev/null) > files-after-old2.txt
  if diff -q files-new.txt files-after-old2.txt >/dev/null; then ok "the refused start changed no file"; else fail "the refused start of $OLDV changed files of the directory"; diff files-new.txt files-after-old2.txt | head -5; fi
else
  if [ "$SAME" = 1 ]; then BK=backup-old
    echo "note $OLDV writes the same format level as $NEW: it is not refused; checking the documented way back, the backup taken with $OLDV before the new build ran"
  else BK=pre-upgrade-backup
    echo "note $OLDV does not read the format mark (it is newer than that release): it cannot refuse the upgraded directory; checking the documented way back, the backup taken before the upgrade"
  fi
  rm -rf data-restored
  run "old-restore-backup" "$OLDDIR/oliviadb" restore --backup "$BK" --server-dir data-restored
  sed -i.bak 's#"dir": "data"#"dir": "data-restored"#; s#"store": "dli"#"store": "dli-restored"#' config.json
  if start old2 "$OLDDIR"; then ok "old $OLDV starts on the restored backup"
    export OLIVIADB_URL=https://localhost:38443 OLIVIADB_CA_FILE=$WORK/server.pem KEYS=$WORK/keys
    run "old-restored-readback" python3 -I "$HERE/upgrade_check.py" readback
  else tail -5 logs/server-old2.log; fail "old $OLDV did not start on the restored backup"; fi
  stop
fi
if [ "$failed" = 0 ]; then echo "PASS upgrade $OLDV -> $NEW"; else echo "FAIL upgrade $OLDV -> $NEW"; exit 1; fi
