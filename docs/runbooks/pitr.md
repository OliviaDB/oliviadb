<!-- SPDX-License-Identifier: Apache-2.0 -->
# 3. Point-in-time recovery

## When to use it

A bad batch, a bad deployment or a mistaken delete damaged the data, and the last nightly
backup is too old: you want the data **as it was at a given moment** between two backups, for
example the minute before a bulk load started.

If the last backup is recent enough, [restore it](backup-restore.md) instead: it is simpler.

## Prerequisites

* **The baseline was taken before the incident.** Point-in-time recovery cannot be started
  afterwards: it needs a baseline and the write-ahead logs (WALs) kept since. If you have
  none, you can only restore the nightly backup.
* A short stop of the server for the baseline and for each log seal (the commands use local
  file access, not an admin API).
* Disk for **all** WAL written since the baseline, not just the live data, including offline
  sorted loads.
* The baseline and the sealed archives kept on **separate storage** from the data.
* The current `master.key` and keys of the server directory (the restore takes `--keys-from`;
  see step 5).
* A way to name the moment: a time in UTC (Unix milliseconds), or a version printed by the
  tools. The [audit log](../operations.md#the-audit-log) gives `ts_ms` for every request.

## Basics

A tree keeps a write-ahead log of every commit. Normally the server retires a log once its
contents are in tables. With **WAL retention** on, it keeps them. Three commands make the
recovery:

| Command | What it does | Server |
|---|---|---|
| `oliviadb pitr begin` | takes a **baseline** (a full copy at a version) and turns WAL retention on | stopped |
| `oliviadb pitr archive` | checks and **seals** the retained logs into an archive directory; the recovery point is the last seal | stopped |
| `oliviadb pitr restore` | builds a **new** directory from the baseline and the archive, cut at a version or a time | any (separate directory) |

`oliviadb pitr verify` compares a restored copy with a reference, and `oliviadb pitr end`
turns retention off. Everything the commands produce is separate from the live database; you
swap it in yourself.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-pitr.svg"

<figcaption>The baseline and the sealed logs are the inputs; the restore cuts them at a moment before the incident into a new directory, which is checked before it replaces the live one</figcaption>
</figure>

!!! warning "The recovery point is the last seal"
    Commits after the last `pitr archive` are in the live WAL only. If the disk fails, they
    are lost. Seal often enough for your tolerance. The example uses the same server dir for
    the restore's keys; for a disk failure, keep the keys' backup apart ([backup](backup-restore.md)).

!!! danger "Protect the baseline and the log"
    A baseline and its log hold the data of **every tenant**. They carry no master key and no
    data keys, but do not treat them as encrypted: keep them on encrypted storage that only
    operators can read. Their manifests are **not signed**: the digests find damage, not intent,
    so restore only from places that only you can write. The key directory given with
    `--keys-from` (`master.key` and `memory/keys`) opens what is sealed: protect it like
    [a backup](../operations.md#backup-is-a-secret).

## Steps

Each step ends with an **Ask your agent** box: the same step as an instruction for a coding agent
with the `oliviadb-operate` skill, including how it must check its own work.

The example uses a scratch server and one fact
that a "bad batch" overwrites.


### 1. A server and a fact

<!-- test: guide-rb-pitr/01-server.sh -->
```sh
(umask 077; openssl rand -hex 24 > ops-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data", "audit_log": "audit.log",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < ops-key)",
               "tenant": "acme", "principal": "ops", "scopes": ["read", "write", "admin"]}]}
EOF
cat > start.sh <<'EOS'
oliviadb-server --config "${1:-config.json}" >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server.log" >&2; exit 1
EOS
cat > stop.sh <<'EOS'
kill "$(cat oliviadb.pid)"
for i in $(seq 150); do kill -0 "$(cat oliviadb.pid)" 2>/dev/null || exit 0; sleep 0.2; done
echo "the server did not stop" >&2; exit 1
EOS
cat > rem.sh <<'EOS'
# rem.sh STEP CITY: remember that Ann Lee lives in CITY
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/memory/remember -d "{\"step_id\": \"$1\", \"thread\": \"t1\",
  \"text\": \"Ann Lee moved to $2.\", \"entities\": [\"Ann Lee\"],
  \"facts\": [{\"entity\": \"Ann Lee\", \"attr\": \"city\", \"value\": \"$2\"}]}" > /dev/null
EOS
sh start.sh
sh rem.sh s1 Lyon
```

### 2. Take the baseline, then restart with retention

Stop the server, take the baseline, start it again. `pitr begin` turns WAL retention on in the
data directory, so the next start keeps the logs:

<!-- test: guide-rb-pitr/02-baseline.sh -->
```sh
sh stop.sh
oliviadb pitr begin --server-dir data --out baseline
sh start.sh
```

```text
baseline version 117785722457489407; WAL retention enabled
```

| Switch | Means |
|---|---|
| `--server-dir DIR` | all three server trees: durable memory, session memory, and state with the native aggregates |
| `--store DIR [--map DBD=DIR]...` | a DL/I system and each mapped store; combine with `--server-dir` to cover both, and use the same mapping at every cut |
| `--out BASE` | the new baseline directory; its parent must exist |

**Verify:** the line says `WAL retention enabled`. Keep the baseline on separate storage.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, prepare point-in-time recovery for our OliviaDB server
    (steps 1 and 2 of docs/runbooks/pitr.md): stop it, take the baseline with oliviadb pitr
    begin --server-dir DIR --out BASELINE on a different disk, start it again and wait for
    /readyz. Then schedule a log seal (stop, oliviadb pitr archive, start) every N hours that I
    choose. Verify: pitr begin printed "WAL retention enabled", and every seal prints "archived
    through version V". Tell me the recovery point after each seal.
    ```

### 3. The incident

Normal life goes on, then a bad batch overwrites the data. The clock is read **between** the
good write and the bad batch, with a second of margin on each side:

<!-- test: guide-rb-pitr/03-incident.sh -->
```sh
sh rem.sh s2 Oslo
sleep 1
python3 -c 'import time; print(int(time.time() * 1000))' > before-incident.ms
sleep 1
# The bad batch (stands in for a bulk load that wrote the wrong values).
for i in 1 2 3; do sh rem.sh "bad-$i" Rome; done
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/memory/recall -d '{"query": "Where does Ann Lee live?", "budget": 100}' \
  | grep -o 'Ann Lee location: [A-Za-z]*'
cat before-incident.ms
```

```text
Ann Lee location: Rome
1797267498402
```

In a real incident you do not have that file. Take the time from facts: the start time of the
load (your job log), or the `ts_ms` of the first bad request in the audit log
(`{"ts_ms":1797267499123,"method":"POST","path":"/v1/memory/remember",...}`), minus a margin.
Read it from the log with `grep` or `jq` on the `ts_ms` field. `--timestamp-ms` is inclusive, so
the recovery contains commits made at that millisecond or before.

!!! info "Bulk loads"
    Online bulk loads (`oliviadb bulk load`, `oliviadb import`) and online reorganisation write
    through the ordinary WAL and table paths, so recovery treats them like any commit. An offline
    sorted load (`oliviadb load`, DL/I) builds tables directly while retention is on, and also
    streams its entries into a retained log generation, so a cut **before** it leaves it out.
    Bounded memory records of up to 4 MiB are used. Multi-version historical bulk rebuilds are
    refused until `pitr end`. Budget disk for all of it ([operations, point in
    time](../operations.md#recover-to-a-point-in-time)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, find the moment just before the bad bulk load in our OliviaDB
    server: read audit.log for the first request of the load (its ts_ms and path), subtract one
    second, and give me that Unix millisecond time and its UTC date. Do not change anything. Tell me
    how you decided, and which seal covers that time.
    ```

### 4. Stop the server and seal the log

<!-- test: guide-rb-pitr/04-seal.sh -->
```sh
sh stop.sh
oliviadb pitr archive --server-dir data --backup baseline --out log
```

```text
archived through version 117785722846052351: 11375 WAL bytes in 67 ms
```

`--backup BASE` names the baseline the archive belongs to and `--out LOG` the archive directory.
Archive directories are **cumulative, not chained**: the newest seal contains everything, so
keep the newest and the baseline. The WAL files of the live directory are not a substitute: the
archive is checked and sealed.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, seal the log of our OliviaDB server now: stop it with SIGTERM
    and wait until it is gone, run oliviadb pitr archive --server-dir DIR --backup BASELINE --out
    /backup/pitr/log-$(date +%Y%m%d%H%M), copy the archive to the second site, and do not start the
    server again until I say so (it is the incident). Verify the line "archived through version V".
    ```

### 5. Restore to the moment before the incident

`restore` builds a new directory. For a server directory the keys are not in the log: give the
current key state of the server directory with `--keys-from` (the directory that holds
`master.key` and `memory/keys`). **Never** give keys from before an erasure: that would bring
an erased person's key back.

<!-- test: guide-rb-pitr/05-restore.sh -->
```sh
oliviadb pitr restore --backup baseline --log log --timestamp-ms "$(cat before-incident.ms)" \
  --out recovered --keys-from data
oliviadb check --server-dir recovered > check.txt
tail -1 check.txt
```

```text
restored version 117785722775339007: 1 WAL batches in 154 ms
result: clean
```

| Switch | Means |
|---|---|
| `--backup BASE`, `--log LOG` | the baseline and the archive sealed from it |
| `--at VERSION` | an exact version, as the tools print it |
| `--timestamp-ms MS` | inclusive Unix epoch milliseconds (UTC) on the recorded clock; give this **or** `--at`, not both |
| `--out NEW` | the new directory; it must not exist |
| `--keys-from DIR` | for a server restore: the separately kept, **current** key state in the server directory layout (required for a server restore, refused for a store-only one) |

For a combined restore (server trees and DL/I stores) the server trees go under `NEW/memory`;
`NEW/RECOVERY.json` names the mapped DL/I tree ordinals under `NEW/dli`: point the configuration
at them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, restore our OliviaDB data to just before the bad load:
    oliviadb pitr restore --backup BASELINE --log LOG --timestamp-ms MS --out /srv/recovered
    --keys-from /var/lib/oliviadb (current keys, never older), then oliviadb check --server-dir
    /srv/recovered. Do not touch the live directory. Verify: restore printed "restored version V",
    check says clean.
    ```

### 6. Verify, compare with the application, and swap in

First prove the content. If you took a reference copy of the live data at that moment, `oliviadb
pitr verify --restored recovered --server-dir REFERENCE` reports the records that match or exits
with an error; without a reference, ask the application's own questions of a server on the
recovered directory, on another port. Then swap it in:

<!-- test: guide-rb-pitr/06-swap.sh -->
```sh
mv data data.bad && mv recovered data
sh start.sh
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/memory/recall -d '{"query": "Where does Ann Lee live?", "budget": 200}' > after.json
grep -o 'Ann Lee location: Oslo' after.json
! grep -q 'location: Rome' after.json && echo "the bad batch is gone"
sh stop.sh
oliviadb pitr end --server-dir data.bad --backup baseline
```

```text
Ann Lee location: Oslo
the bad batch is gone
WAL retention disabled
```

`pitr end` turns retention off in the directory you give it (here the old, damaged one; keep
that directory until you have decided it is not needed, it still holds everything). The recovered directory
has no retention: **take a new baseline** (`pitr begin` on it) to be able to recover again from
now on.

What the restored data does not hold: the commits after the moment you named, including good
ones. Replay them from the source if you can. Keep the audit log of the period: it names the
requests.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, swap the recovered OliviaDB directory in: start a server on
    /srv/recovered on another port, run our application's read checks and GET /v1/admin/check, then
    stop the live server, move data to data.bad and /srv/recovered to data, start, wait for /readyz,
    and take a new baseline with pitr begin. Keep data.bad. Report each check's result.
    ```

## Without stopping the server: the baseline

With a server that cannot stop, take the baseline over the admin API instead of steps 1 and 2 above
(an admin key; `OUT` is a new directory on separate storage, outside the server directory):

```text
curl -fsS -X POST -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/admin/pitr/begin -d '{"out": "/backup/baseline"}'
```

The answer holds the baseline `version` and, per tree, its `wal_sequence` and `version`. In each
tree, one after the other, the server flushes the memtable, switches WAL retention on, hard-links
the table files (they never change) and copies the manifest and the live logs; writes to that tree
wait for those few small copies, not for the data. Compaction after the call cannot remove what the
baseline holds. The trees are taken at their own versions; the baseline's `version` is the newest of
them, and it is the earliest moment a restore can name. A second call is refused with 409 `conflict` (no path in the message): retention is already
on (`pitr end` turns it off). The local file system must support hard links for the speed; without
them the tables are copied.

### A running DL/I server

The DL/I server makes a baseline only for [its operator](../operations.md#dli-server-operator):
its own user on the local socket, or a TCP connection where it was started with `--tcp-admin`
(until 0.8.0). The baseline goes into a new directory below `--pitr-dir`; a server started
without it refuses. So start it with `--local SOCKET --pitr-dir DIR` and run the command below as
the server's user on its host. On Windows, which has no Unix socket, stop the server and take the
baseline with `pitr begin --store DIR` (or `--tcp-admin`, until 0.8.0).

A DL/I system run by `oliviadb serve --store DIR [--map DBD=DIR]...` takes its baseline from the
running process: `oliviadb pitr begin --server unix:SOCKET --out /pitr-dir/new-directory` (the
directory is on the server's host, new, below `--pitr-dir`, and outside every store). The server holds its call lock
for the copy, so no call or sync point runs meanwhile and all stores are taken at one moment; each
store's memtable is flushed, WAL retention is switched on and the tables are hard-linked. A mapped
database that has not been used yet has its store opened for this. The command prints the baseline
version and the number of stores. It refuses while writes are frozen. The `--server` switch is not
combined with `--server-dir`, `--store` or `--map`. `pitr ship --store DIR [--map ...]` then copies
the log of those stores as for the server trees; the cut it needs is a version each store holds
(the `version` of `oliviadb status --server HOST:PORT` after the last sync point).

## Without stopping the server: ship the log continuously

`pitr archive` needs stopped stores. For a server that runs all day, `oliviadb pitr ship` copies
the retained write-ahead logs while the server keeps writing. It does not open or lock the stores:
it reads each log file up to its last complete record (a record being written is left for the next
ship), so a torn tail is never archived.

```text
# 1. seal a cut on the running server (admin key); the answer names the version
curl -fsS -X POST -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/pitr/seal
# 2. ship the logs through that version to a directory on separate storage
oliviadb pitr ship --server-dir data --backup baseline --out ship-archive --at VERSION
```

```text
shipped #2 through version 117785722457489407: 5120 WAL bytes in 3 ms
```

Run the two steps from a timer, as often as your recovery point objective asks. The first ship
creates the archive directory; each later ship adds the new bytes only, as write-once files
(`wal-SEQ.OFFSET.part`) and one manifest `SHIP-NNNNNNNN.json`. Nothing already shipped is rewritten,
so the directory can be synchronised to storage that does not allow overwriting (or sent by `--s3`, below). A ship with nothing
new says so and writes nothing.

`--out` is a new or empty directory, or an archive `pitr ship` made. Anything else (a baseline, a
backup, a store, a directory with other files, a directory inside the baseline or the server
directory) is refused and left as it is. The only files a ship
removes are pieces an interrupted ship left, and it says how many.

### Try the online baseline and the log shipping

The whole path on a scratch server: a baseline from the running server, a seal, a ship, and a
restore to the sealed version that a second server then serves. The step ids are the facts the
example writes; the one after the seal is not in the recovered data. It runs in CI (group
`guide-pitr-online`).

<!-- test: guide-pitr-online/01-online.sh -->
```sh
(umask 077; openssl rand -hex 24 > ops-key)
cat > config.json <<EOS
{"listen": "127.0.0.1:8080", "dir": "data",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < ops-key)",
               "tenant": "acme", "principal": "ops", "scopes": ["read", "write", "admin"]}]}
EOS
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
U=http://127.0.0.1:8080; A="Authorization: Bearer $(cat ops-key)"; J='content-type: application/json'
rem() { curl -fsS "$U/v1/memory/remember" -H "$A" -H "$J" -d "{\"step_id\": \"$1\", \"thread\": \"t1\",
  \"text\": \"Ann Lee moved to $2.\", \"entities\": [\"Ann Lee\"],
  \"facts\": [{\"entity\": \"Ann Lee\", \"attr\": \"city\", \"value\": \"$2\"}]}" > /dev/null; }
rem s1 Lyon
# The baseline, taken while the server runs: a new directory outside the server directory.
curl -fsS -X POST "$U/v1/admin/pitr/begin" -H "$A" -H "$J" -d "{\"out\": \"$PWD/baseline\"}" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["version"] and len(d["trees"]) == 3, d'
rem s2 Paris
# A seal names the version to recover to, and a ship copies the logs through it.
version=$(curl -fsS -X POST "$U/v1/admin/pitr/seal" -H "$A" | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
oliviadb pitr ship --server-dir data --backup baseline --out ship-archive --at "$version" > ship.txt
grep -q '^shipped #1 through version' ship.txt
test -f ship-archive/SHIP-00000001.json
rem s3 Rome
# Restore to the sealed version, with the keys of the running server, and serve the result.
oliviadb pitr restore --backup baseline --log ship-archive --at "$version" --out recovered --keys-from data
sed -e 's/8080/8081/' -e 's#"dir": "data"#"dir": "recovered"#' config.json > config-recovered.json
oliviadb-server --config config-recovered.json >> server-recovered.log 2>&1 &
echo $! > recovered.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8081/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS "http://127.0.0.1:8081/v1/memory/facts/list" -H "$A" -H "$J" -d '{"entity_prefix": "Ann"}' > facts.json
kill "$(cat recovered.pid)"
grep -q Paris facts.json
! grep -q Rome facts.json
```

### Ship to an object store

Add `--s3 s3://BUCKET[/PREFIX]` to `pitr ship` to copy the archive to an S3-compatible store
(Amazon S3, MinIO, ...) after the directory is shipped; the directory stays as the staging copy
and the source of truth for the next ship.

```text
export AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=...      # AWS_SESSION_TOKEN too, if you have one
oliviadb pitr ship --server-dir data --backup baseline --out ship-archive --at VERSION \
  --s3 s3://my-archive/prod --s3-endpoint https://minio.example:9000 --s3-region eu-west-1
```

The same rules as the directory hold in the store: objects are only added (`BASE.json`, the
pieces under `TREE/wal-SEQ.OFFSET.part`, the manifests `SHIP-NNNNNNNN.json`); an object that
exists must have the same bytes or the ship fails (`PutObject` is sent with `If-None-Match: *`, so a
store that supports conditional writes refuses the replacement too); the pieces of a ship are put
first and its manifest last, so a manifest in the store always has every piece it names, and an upload
that died half way is finished by the next one. The store's manifests must be exactly the first
ones of the local chain: a manifest the local archive does not have, or a gap, stops the upload
(two archives have diverged). Each call also looks again at the pieces of the newest stored ship.
With `--s3-endpoint` the bucket is addressed in the path (`https://host/bucket/key`, the form MinIO
uses); without it the endpoint is Amazon S3 of the region with the bucket in the host name. Use
`https://`: plain `http://` to another host is refused, since the archive would cross the network in
clear text, unless `--s3-allow-http` is given (a loopback endpoint needs no switch). For a private authority, set `OLIVIADB_S3_CA` to its PEM file. An object is sent in one
`PutObject`, so one piece is at most 5 GiB; ship often enough that it stays far below.

To restore from the store, fetch it into a new directory and restore from that:

```text
oliviadb pitr fetch --backup baseline --out fetched --s3 s3://my-archive/prod --s3-endpoint ...
oliviadb pitr restore --backup baseline --log fetched --at VERSION --out recovered --keys-from data
```

`fetch` checks every piece against its manifest and the whole chain against the baseline, and removes
what it wrote if anything is wrong. The baseline itself is not uploaded (it is a full copy): keep it
on separate storage yourself; only its `BASE.json` goes to the store, so that an archive cannot be
fetched against another baseline.

!!! note "What it is tested with"
    The client is tested against a local stand-in for the store and its signatures against those
    of botocore. A tester of 0.6.0 ran `pitr ship --s3`, `pitr fetch` and the scheduled `pitr_archive` with
    `s3` against MinIO and restored every acknowledged write (OliviaDB/oliviadb#598); The store used in
    these runs was MinIO. Try a restore drill from your own store before you depend on it. Give an
    `https://` endpoint (an `http://` one on another host has to be asked for).

### Let the server do it on a timer

Instead of your own timer, the server can seal, ship and upload by itself. In its configuration file:

<!-- test: guide-pitr-online/pitr_archive.json -->
```json
"pitr_archive": {
  "baseline": "/backup/baseline",
  "out": "/backup/ship-archive",
  "interval_secs": 60,
  "s3": {"url": "s3://my-archive/prod", "endpoint": "https://minio.example:9000", "region": "eu-west-1"}
}
```

On the scratch server of [the online example](#try-the-online-baseline-and-the-log-shipping) the
member looks like this with local paths and no `s3` (a shorter interval, to see the first cycle):

<!-- test: guide-pitr-online/02-timer.sh -->
```sh
python3 - <<'PY'
import json, os
member = json.loads("{" + open("pitr_archive.json").read() + "}")["pitr_archive"]
del member["s3"]
member.update(baseline=os.path.abspath("baseline"), out=os.path.abspath("timer-archive"), interval_secs=10)
config = json.load(open("config.json"))
config["pitr_archive"] = member
json.dump(config, open("config-timer.json", "w"))
PY
kill "$(cat oliviadb.pid)"; while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
oliviadb-server --config config-timer.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 300); do test -f timer-archive/SHIP-00000001.json && break; sleep 0.2; done
test -f timer-archive/SHIP-00000001.json
```

An `endpoint` in plain `http://` on another host (not a loopback address or `localhost`) is refused
at start, and a reload of such a file is refused too, unless `s3` has `"allow_http": true`: the WAL
archive then crosses the network in clear text. It means what `--s3-allow-http` means on the command
line.

`baseline` is the directory `POST /v1/admin/pitr/begin` made; `out` is new, or the archive of that
baseline (outside the data directory: the server refuses to start with `pitr_archive.baseline` or `pitr_archive.out` inside `dir`); `interval_secs` is 10 to 86400 (default 60); `s3` is optional,
with credentials in `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` of the server's environment. The
server refuses to start when the baseline holds no `BASE.json` or the credentials are missing. Each
cycle does what `pitr ship --s3` does, on the three server trees; a cycle that fails is logged,
counted and tried again at the next interval, and the archive is as it was. A manual `pitr ship`
and the schedule never run at once on the same archive (the second waits). DL/I `--store` trees are
not part of the schedule: ship them with `pitr ship --store`.

**Archive lag.** The recovery point you can state is the start of the last good cycle. `/metrics`
carries it:

| Series | Meaning |
|---|---|
| `oliviadb_pitr_archive_lag_seconds` | seconds since the last cycle that sealed, shipped and uploaded (since the server started, before the first one); alert when it exceeds twice `interval_secs` |
| `oliviadb_pitr_archive_last_success_timestamp_seconds` | when that cycle ended (0: none yet) |
| `oliviadb_pitr_archive_info{version="V"}` | always 1; the label is the exact version of the cut it archived (use it as `--at` of a restore). A version has 64 bits and a metric sample only 53, so it is a label and not a value |
| `oliviadb_pitr_archive_version_timestamp_seconds` | the wall-clock time of that cut, in seconds; alert when it is older than you accept |
| `oliviadb_pitr_archive_runs_total{result="ok"\|"failed"}` | cycles by result; the reason of a failure is in the server's log |
| `oliviadb_pitr_archive_shipped_bytes_total`, `oliviadb_pitr_archive_uploaded_bytes_total` | bytes copied to the archive directory and to the object store |

The series are absent when `pitr_archive` is not configured.

What is checked, on every ship and again on every restore:

* **No gap.** Manifests are numbered without a hole; each names the digest of the one before it
  (the first, of the baseline), so a removed, replaced or reordered manifest breaks the chain. The
  pieces of a tree follow each other byte for byte and log file by log file; a retained log
  that is missing from the server is a gap, and the ship stops.
* **Integrity.** Every piece has its length and SHA-256 in its manifest; a changed byte fails the
  restore before anything is replayed. A ship (`oliviadb pitr ship`, the scheduled `pitr_archive`) checks the pieces
  already in the archive before it adds to it, and fails with the path of a piece that is changed, cut short
  or gone (scheduled: `result="failed"` in `oliviadb_pitr_archive_runs_total`, and the reason in the log).
  To keep a ship's cost independent of the archive's size, each piece is read once: the archive keeps
  `.verified.json` (length, SHA-256 and modification time of every piece a ship has verified), and a ship reads
  only pieces that are new or whose length or modification time differ from it; every piece's length is
  checked on every ship. Damage that keeps both length and time (bit rot on the disk) is found by
  `oliviadb pitr check-archive --backup BASE --log LOG`, which reads every piece and ignores the record: run
  it periodically, and always before relying on an archive.
* **One consistent point.** The version you give must be present in every tree (the seal puts it
  there); a tree that has not reached it makes the ship fail instead of archiving a cut that is
  complete in one tree and not in another. The newest ship's version is the newest version you can
  restore to.
* **Crashes.** A ship that dies after copying and before its manifest appears leaves files no
  manifest names; the next ship replaces them.

Restore reads the directory the same way (`oliviadb pitr restore --backup baseline --log ship-archive
--at VERSION --out restored --keys-from data`). A directory sealed by `pitr archive` restores as
before; the two kinds are not mixed in one directory.

!!! warning "A region is not a node"
    Shipping to a disk of the same machine protects against a bad batch, not against losing the
    machine. Copy the archive directory to storage in another failure domain and keep its
    copies immutable.

## Restore drills

Run each drill on a schedule against a scratch directory, and write down the version and the
result. The archive and the baseline are the same for all three; only the target differs. Every
drill needs `--keys-from` the live (or a current key backup) directory, so that a subject erased
since the cut stays erased: the restore never copies the keys the baseline held, and a key
destroyed after the cut is not brought back.

| Drill | Target | Check |
|---|---|---|
| The state just before a bad batch | `--at` the last version before the batch (the `seal` answer you took before it, or `--timestamp-ms` from the audit log) | a read of the record the batch overwrote gives its old value; a subject erased since is unreadable |
| The whole database | `--at` the newest shipped version | every tree opens (`oliviadb check`), and `pitr verify --restored` against a stopped copy at the same cut matches |
| One tree | restore the whole directory to a scratch place, then copy the one tree directory (for example `memory/state`) into the stopped server directory in place of the damaged one | the tree opens alone and `oliviadb check` passes; the other trees stay as they are |

An independent journal (the audit log, or the application's own record of what it wrote) is the
reference for the check: compare what the restored copy reads with it, never with the restore's own
output. These drills are run in the repository's tests on a live server directory (the baseline
over the API, two shipped cuts, one erasure between them).

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| `--keys-from is required for a server restore` | a server baseline needs the keys | give `--keys-from` the server directory |
| `an incomplete point-in-time baseline (no BASE.json)` | `pitr begin` was stopped before it finished | take a new baseline in another directory |
| `WAL retention is already enabled` | an earlier baseline is still in use | `pitr end --backup BASE` with the baseline that enabled it, then `pitr begin` |
| `incomplete WAL coverage` | the archive does not reach the version asked for, or a log is missing | seal again (`pitr archive`) after stopping the server; ask for a version at or below the seal |
| `pitr restore`: the target exists | `--out` must be new | pick a new directory |
| the data is missing something good | the cut was too early | restore again with a later `--timestamp-ms` or `--at` (the archive is not changed) |
| `begin` or `archive` fails because the store is in use | a server or program still holds a tree | stop every owner of the listed trees |
| the disk fills | retained WAL since the baseline grows without bound | seal and copy away, `pitr end` when you no longer need it, or take a new baseline |

Limits: the procedure is for single-node storage; it does not restore cluster control state. The
recovery point after a source disk failure is the last successful seal.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, rehearse point-in-time recovery for our OliviaDB server on a
    scratch copy, following docs/runbooks/pitr.md: baseline, a known good write, a recorded
    timestamp, a bad write, a seal, a restore at the timestamp with --keys-from, oliviadb check
    --server-dir, a server on the result, and a read that shows the good value and not the bad one.
    Time each step and report it. Never touch the live directory.
    ```
