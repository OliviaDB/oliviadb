<!-- SPDX-License-Identifier: Apache-2.0 -->
# 6. Incident playbooks

## When to use it

Something is wrong now, or a request that cannot wait has arrived. Find the symptom in the table
and go to its playbook. Each playbook has the same shape: what you see, what to check first, what
to do, how to verify, and how to recover when it did not work.

| You see | Playbook |
|---|---|
| writes refused with a message naming a freeze or a full disk; `"status":"frozen"` | [Disk full and write freeze](#disk-full-and-write-freeze) |
| requests take too long, a program runs long | [A slow query or program](#a-slow-query-or-program) |
| 409, 412, 429, 503 `busy`, a DL/I program ends U3310, retries rise | [Lock waits and conflicts](#lock-waits-and-conflicts) |
| `oliviadb check` reports errors, the server does not start after a crash | [A corrupted file or a failed recovery](#a-corrupted-file-or-a-failed-recovery) |
| `bad-path-key` in `oliviadb check`, DL/I calls answer `AO` | [A DL/I database damaged by a path insert](#a-dli-database-damaged-by-a-path-insert) |
| TLS errors, `certificate has expired` | [A certificate expired](#a-certificate-expired) |
| a key leaked, a person left, a key expires | [A key rotation](#a-key-rotation) |
| a person asks to be forgotten, or for their data | [A person asks to be erased, or for their data](#a-person-asks-to-be-erased-or-for-their-data) |

## Prerequisites

* An **operator key** (`admin`) and shell access to the server's host, as its user.
* The newest **verified backup** ([backup and restore](backup-restore.md)): most recovery paths end
  in a restore from it.
* The server's **standard error** in a persistent log, and the **audit log** (`audit_log`): they
  tell you what happened and when.
* For erasure: two administrators (two principals with the `admin` scope).

## Basics

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-incidents.svg"

<figcaption>Find the symptom, open the playbook of the same name</figcaption>
</figure>

Four rules hold in every incident:

1. **Read before you change.** The server says why it refused: `/healthz`, standard error, the
   audit log, `/v1/admin/stats`. Nothing here needs a guess.
2. **Never edit or delete files in the data directory** (tables, logs, manifests, keys). Recovery
   is a restore into a *new* directory, never a repair in place.
3. **Keep what is damaged** until the cause is known; restore beside it.
4. **A refused write was not done.** `503` and `429` mean "not done, send it again". `504
   outcome-unknown` means it may have been done: read before sending it again.

The example group below runs a scratch TLS server. Start it once; later examples use it:

<!-- test: guide-rb-incident/01-start.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; for k in ops dpo sec app; do openssl rand -hex 24 > $k-key; done)
h() { oliviadb-server --hash-key - < "$1-key"; }
cat > config.json <<EOF
{"listen": "127.0.0.1:8443", "dir": "data", "audit_log": "audit.log",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
  {"id": "ops-1", "sha256": "$(h ops)", "tenant": "acme", "principal": "ops", "scopes": ["read", "admin"]},
  {"id": "dpo-1", "sha256": "$(h dpo)", "tenant": "acme", "principal": "dpo", "scopes": ["read", "admin"]},
  {"id": "sec-1", "sha256": "$(h sec)", "tenant": "acme", "principal": "security", "scopes": ["read", "admin"]},
  {"id": "app-1", "sha256": "$(h app)", "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}
EOF
cat > env.sh <<'EOS'
# api KEYNAME METHOD PATH [JSON]: one call of the API with that key (ops, dpo, sec, app).
api() { k=$1; m=$2; p=$3; shift 3
  if [ $# -gt 0 ]; then curl -fsS --cacert server.pem -X "$m" -H "Authorization: Bearer $(cat $k-key)" -H 'Content-Type: application/json' "https://127.0.0.1:8443$p" -d "$1"
  else curl -fsS --cacert server.pem -X "$m" -H "Authorization: Bearer $(cat $k-key)" "https://127.0.0.1:8443$p"; fi; }
EOS
# The slow-request log and the hot-key profile are switched on by environment variables.
OLIVIADB_SLOW_REQUEST_MS=0 OLIVIADB_HOT_PROFILE=1 oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://127.0.0.1:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
. ./env.sh
api app POST /v1/memory/remember '{"step_id": "s1", "thread": "t1", "text": "Ann Lee moved to Lyon.",
  "entities": ["Ann Lee"], "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Lyon"}]}' > /dev/null
echo started
```

## Disk full and write freeze

**You see:** writes answer 503 with a message naming a freeze (`retryable: true`: the write was
**not** applied); `GET /healthz` answers `{"status":"frozen", "detail": ...}` saying why and which
store (no path: the route takes no key); `GET /readyz` answers 503; `/v1/admin/stats` shows `"frozen"`.
Reads still work. The node stopped writing after an I/O error or a checksum failure so that
nothing more is written to a disk that lost data.

**Check first** which it is. The detail says: a full disk is `No space left on device`; a failing
device or file system, or a checksum failure, is another matter (see [corrupted
file](#a-corrupted-file-or-a-failed-recovery)). One more case: a write whose log sync failed after
the commit was logged answers `504 outcome-unknown`: read before sending it again.

1. **Read the cause.** The path, the failed operation and the error are in the server's standard
   error, in `GET /v1/admin/check` (the `frozen` finding) and in `GET /v1/admin/stats` (`frozen`
   per tree), both with the admin key.
2. **Free space on the file system that holds the data directory**: old backups kept on the same disk,
   logs, other files. **Never delete anything inside the data directory**: tables, logs and
   manifests are the data. Or grow the volume. Compaction needs room, so free more than the minimum.
   A restart or `oliviadb unfreeze` first writes a copy of the logs it replays (up to the memtable
   budget; about 4 MiB for a small DL/I store): with less than that free the refusal names the bytes
   and the freeze stays.
3. **Check the storage** with the server stopped: `oliviadb check --server-dir DIR` (exit 0 clean, 3
   errors found, 1 warnings or could not run).
4. **Clean:** restart the server (the freeze is not kept across a restart; the next start replays the
   write-ahead log and says `recovered N commits ...`). **Not clean:** restore ([corrupted
   file](#a-corrupted-file-or-a-failed-recovery)).
5. On an HA pair the frozen node gives up the primary role and exits with status 3 once the standby
   has taken over; fix the disk and let the service manager start it: it returns as the standby
   ([high availability](high-availability.md#5-failover-failback-and-maintenance)).

**Verify:** `/healthz` is `{"status":"ok"}`, `/readyz` is 200, `/v1/admin/stats` says `"frozen":false`,
and one write succeeds. The example shows the healthy state you should get back to:

<!-- test: guide-rb-incident/02-freeze.sh -->
```sh
. ./env.sh
curl -fsS --cacert server.pem https://127.0.0.1:8443/healthz; echo
api ops GET /v1/admin/stats | python3 -c 'import json,sys; s=json.load(sys.stdin); print("frozen:", s["frozen"], [t["frozen"] for t in s["trees"]])'
```

```text
{"status":"ok"}
frozen: False [None, None, None]
```

A fuller account of the freeze: [operations, write freeze](../operations.md#write-freeze-what-to-do).
The alert for free space belongs in [monitoring](monitoring.md#4-alert-on-the-signals-that-matter),
before the disk fills.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, our OliviaDB server refuses writes ("frozen"). Read GET /healthz,
    GET /v1/admin/stats and the server's standard error, and tell me the cause (disk full, or an I/O or
    checksum error). Do not delete anything in the data directory. If it is a full disk, find what
    outside the data directory can be freed on that file system and list it for my approval. After
    the space is freed: stop the server, run oliviadb check --server-dir, and only if the result is
    clean start it, wait for /readyz and confirm /healthz is "ok" and one write works. If the
    check reports errors, stop and tell me; do not restore without my approval.
    ```

## A slow query or program

**You see:** requests that take longer than usual, timeouts at callers, a DL/I program that runs
long, a rise of `oliviadb_http_in_flight`.

**Check first** whether it is one caller or all: `oliviadb_http_requests_total` by route and status
(is it one route?), `oliviadb_http_in_flight`, the retry factor of transactions (hot keys), and the
host's CPU and disk.

1. **Log the slow requests.** Start the server with `OLIVIADB_SLOW_REQUEST_MS=50` (milliseconds; it is unset by
   default, `0` logs every instrumented request). Lines on standard error give the protocol, the
   operation class, the status and the elapsed microseconds, never the arguments:

    ```text
    oliviadb slow_request protocol=http operation=GET status=200 duration_us=912
    ```

   For DL/I programs, `OLIVIADB_DLI_TRACE=1` logs program frames and read-view requests (remove it
   when done).
2. **Find the hot keys.** Start with `OLIVIADB_HOT_PROFILE=1`, then `GET /v1/admin/hot?limit=10`
   (admin; default 10, maximum 100). Counts are approximate lower bounds from a bounded table,
   reset at restart, and key ids are opaque fingerprints.
3. **Explain one request.** Add `explain=plan` (a plan and statistics, no rows) or
   `explain=stats` (the reply and its statistics) to a read, for example `GET
   /v1/aggregates/Customer?limit=10&explain=plan`, with a key that has the `admin` scope and
   its normal read rights. For SQL, `EXPLAIN SELECT ...` and `EXPLAIN ANALYZE SELECT ...`
   ([observability](../observability.md#diagnose-one-request)).
4. **Look at what grew.** `GET /v1/admin/stats/types` (and the `oliviadb_type_*` metrics) show
   records and bytes per node type and index, and the growth per hour.
5. **Act on the cause:** a missing index or a scan in the plan means a schema change; a hot key
   means spreading it (see [lock waits](#lock-waits-and-conflicts)); a `memory_query` over its limit
   ends with SQLSTATE `54000` or `57014` (`memory_query.scan_rows`, `timeout_ms` in the
   configuration); a cache that misses means [capacity](capacity.md).

**Verify:** the slow log goes quiet for the route after the change, and `oliviadb_http_in_flight`
returns to its usual level. Remove `OLIVIADB_SLOW_REQUEST_MS=0` when you are done, it logs every request.

<!-- test: guide-rb-incident/03-slow.sh -->
```sh
. ./env.sh
api ops GET /v1/admin/stats > /dev/null
api ops GET '/v1/admin/hot?limit=5'; echo
grep -m2 'slow_request' server.log
```

```text
{"aggregates":[],"keys":[]}
oliviadb slow_request protocol=http operation=GET status=200 duration_us=912
oliviadb slow_request protocol=http operation=GET status=200 duration_us=1041
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, find why OliviaDB is slow for route R (or caller C). Restart staging
    (or, on production, ask me first) with OLIVIADB_SLOW_REQUEST_MS=50 and OLIVIADB_HOT_PROFILE=1, reproduce
    the slow request, and report: the slow_request lines, GET /v1/admin/hot, the plan from the same
    request with explain=plan, and the in-flight and retry-factor metrics. Say which cause it is
    (scan without an index, hot key, cache misses, a lock wait) and propose one change. Do not change
    the schema or the configuration without my approval, and switch both settings off when done.
    ```

## Lock waits and conflicts

**You see:** `409` (an insert whose key exists, or a conflicting write), `412` (a precondition failed:
another client changed the record between your read and your write), `429 rate-limited` (with
`Retry-After`), `503 busy` (the blocking pool is full: the work did not run), a rising retry factor,
a DL/I program that ends `U3310` (it waited for a lock longer than `programs.lock_timeout_s`).

**What they mean:**

| Status | Means | Send again? |
|---|---|---|
| 409 | the write conflicts with what is stored | only after reading: an insert sent again conflicts again |
| 412 | the record changed since you read it | read it again, apply your change, write again |
| 429 | a rate limit (`http_limits`) | after `Retry-After` |
| 503 `busy` | more than `max_blocking` requests were being worked on and you waited `blocking_wait_ms` (default 256 and 5 s) | yes: it did not run |
| 504 `outcome-unknown` | it may have been done | read first |

1. **See where it concentrates.** `oliviadb_http_requests_total` by route and status; the `transactions`
   object of `GET /v1/admin/stats` (`attempts` over `transactions` is the retry factor, `pessimistic_attempts`
   counts transactions that took locks after three failed optimistic attempts). A retry factor near 1
   is normal; a high one with `pessimistic_attempts` rising is a hot key.
2. **Find the key** with the hot profile of the [previous playbook](#a-slow-query-or-program).
3. **Spread the hot key:** several counters summed on read, one account per worker. Transactions
   that wait for the locks of a hot key are served in the order they came, so the wait of one is
   bounded by the holders ahead of it; the price of a hot key is latency, not errors ([limits](../limits.md),
   "Hot keys").
4. **For DL/I:** set `programs.lock_timeout_s` so that a program that waits too long ends `U3310`, backed out, rather than
   hanging; a stand-alone `oliviadb serve` waits 30 s by default (`--lock-wait MS`). A store has one opener at a time:
   `store DIR is open in process PID` names who holds it.
5. **Clients:** send 429 and 503 again after a short wait with jitter, never 409 or 504 blindly.

**Verify:** the retry factor falls and `409`/`412` counts stop rising for the route.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, find out why OliviaDB answers 409, 412 or 503 busy to route R. Read the
    status counts in /metrics, the transactions object in /v1/admin/stats (retry factor, pessimistic
    attempts), and /v1/admin/hot if OLIVIADB_HOT_PROFILE=1 is on. Say whether it is a hot key, a client
    that does not re-read after 412, or a full blocking pool (http_limits.max_blocking), and propose one
    change. Do not raise limits without my approval.
    ```

## A corrupted file or a failed recovery

**You see:** `oliviadb check` or `GET /v1/admin/check` reports findings with severity `error` (code
`storage`: a block fails its checksum, entries out of order, a count that differs from the manifest);
a read fails with a checksum error; the server does not start after a crash and names a file; a
`restore` says the backup is damaged. Every block also checks itself when it is read, so damage
shows up where it is read.

**Do not** repair, delete or edit files, and do not start the previous binaries on a directory the new
version has run on. The server replays its write-ahead log after a crash by itself and cuts a half
written last record; that is normal and logged. It cannot tell that from a log that lost its
end in some other way, which it may not report at all ([a log that lost its
end](../operations.md#lost-log-end)).

1. **Stop writing to it.** Take the node out of the load balancer; stop the server.
2. **Keep the directory as it is** for analysis (rename it; copy it if there is room).
3. **Find out what it is:** `oliviadb check --server-dir DIR` (exit 3 = errors) names the table
   (`ERROR memory/durable: table t-00000001.sst (level 0): block 0 at offset 0: corruption: ...`). A
   single bad block of an old table is still damage: the data in it is unreadable.
4. **Restore the newest good backup into a new directory** and check that:

<!-- test: guide-rb-incident/04-corrupt.sh -->
```sh
. ./env.sh
kill "$(cat oliviadb.pid)"
for i in $(seq 150); do kill -0 "$(cat oliviadb.pid)" 2>/dev/null || break; sleep 0.2; done
oliviadb backup --server-dir data --out good-backup > /dev/null
cp -r data damaged
f=$(ls damaged/memory/durable/t-*.sst 2>/dev/null | head -1 || true)
if [ -n "$f" ]; then
  chmod u+w "$f"; printf '\377\377\377\377' | dd of="$f" bs=1 seek=100 conv=notrunc 2>/dev/null
  oliviadb check --server-dir damaged > check.txt || [ $? = 2 ]
  grep -E '^(ERROR|result)' check.txt
else
  echo "no table in this copy yet (the data is in the write-ahead log); nothing to damage"
fi
oliviadb restore --backup good-backup --server-dir restored > restore.txt
tail -1 restore.txt
oliviadb check --server-dir restored > check.txt
tail -1 check.txt
```

```text
ERROR memory/durable: table t-00000001.sst (level 0): block 0 at offset 0: corruption: table: block checksum mismatch
result: errors
restored 3 key files and the master key into restored
result: clean
```

5. **Swap in:** `mv data data.damaged && mv restored data`, start, wait for `/readyz`, run `GET
   /v1/admin/check` and one read your application depends on. What was written after the backup is
   not in it: recover it from the application's source, or use [point-in-time
   recovery](pitr.md) if you had a baseline and sealed logs (then restore to the latest moment
   before the damage).
6. **Find the cause** (disk errors in the system log, a full disk, a bad memory module, a process that
   wrote into the directory) before the node is trusted again.
7. **On an HA pair**, the other node holds the data too; a node with a damaged disk is replaced, and a
   new or long-absent standby is sent a snapshot by the primary
   ([high availability](high-availability.md#5-failover-failback-and-maintenance)).

**The master key.** `key ...: does not open with the master key` means `master.key` is not the one
the keys were wrapped with. Find the right one before anything else: a server started with the wrong
one cannot read personal data.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, our OliviaDB data directory may be damaged. Stop the server with
    SIGTERM, rename the directory (do not edit or delete anything in it), run oliviadb check
    --server-dir on it and report every ERROR line. Then restore the newest backup into a new directory,
    check it (it must say clean), and start a server on it on another port to run GET /v1/admin/check and
    one known read. Do not swap it into place until I approve; when I do, move the old directory aside.
    Tell me how much was written after the backup (from the audit log's ts_ms) so I can decide about
    point-in-time recovery.
    ```

## A DL/I database damaged by a path insert

**You see:** `oliviadb check` (or `GET /v1/admin/check`) reports `ERROR bad-path-key ... root N of
database X holds a segment whose path key does not parse by the DBD: ... under the wrong parent`;
a DL/I program gets `AO` in such a record; `oliviadb extract` fails. Releases up to 0.6.10 did this
with a path insert that had command code `D` on the first SSA only, over three or more levels
([upgrade note](../upgrade-0.6.md)).

1. **Upgrade first**, so that no more is written. A damaged store opens as before.
2. **Back up** (`oliviadb backup`): the steps below change the database.
3. **Stop** whatever has the store open (the server, the programs). The repair is offline.
4. **List** what can be removed. Nothing is written:

    ```sh
    oliviadb check --store DIR --lib LIBDIR --remove-bad-paths --dry-run
    ```

    An HDAM, PHDAM or DEDB database opens only with its randomizing module: give the one that
    wrote it, as to the server, with `--randomizer NAME=LIB` or `OLIVIADB_DLI_RANDOMIZERS`
    ([the installation's randomizing routines](../operations.md#the-installations-randomizing-routines)).
    A database that is not read is named (`not read: database X: ...`), the counts are of the
    databases read, and the command ends with exit 3: it says nothing about that database. A
    module that does not place the roots where the store holds them is not the one that wrote
    it: then `--out` removes nothing at all.

    Each line names a database, a root (the N-th root that `GN` with the SSA of the root segment
    returns, counting from 1), the type the segment was stored as, its length and its key. Give
    `--map DBD=DIR` for databases in stores of their own, as for `check`.

5. **Remove** them:

    ```sh
    oliviadb check --store DIR --lib LIBDIR --remove-bad-paths --out removed.jsonl
    ```

    `removed.jsonl` is written and synced before the store is changed, is readable by its owner
    only, and is never overwritten. One line per removed segment: database, store, root, the
    type it was stored as, key, stored value and data, in hexadecimal. **It holds your data: keep
    it as you keep the database.** Each store is changed by one commit (a command that is stopped
    leaves a store as it was or repaired; run it again). The command then checks everything and
    must end `result: clean`; while a database is not read it ends with exit 3, and the other
    databases are repaired. Every other segment of the record can be read again, unload and
    reload work, and point-in-time recovery goes on: a version after the repair is repaired, one
    before it is as it was.

6. **Insert what is missing** from your source: of each damaged call the segments from the first
   level that was left out. A removed entry does not hold the segment of its `stored_as` type.
   Releases up to 0.6.10 cut the I/O area of such a call into the segments they stored, one after
   the other: each took the bytes that followed the one stored before it, as many as its own type
   has. The entries of one call are those whose keys begin with one another. When all levels have
   the same length, the first of them holds the data of the level below the last one stored whole,
   the second that of the level after it, and so on: a five-level insert with `D` on the first and
   third SSA stored level 1 whole, the data of level 2 as the third type and the data of level 3 as
   the fifth type. With different lengths an entry holds the next stretch of the I/O area of its
   type's length, which need not begin or end where a level does: take such data from your source.

The command removes nothing but segments stored under a parent of the wrong type; other damage
is left and reported. It leaves a **logical child or logical parent** (it has partners): for such
a record use a program instead: `GU` the root, `GNP` until it answers `AO` (segment types the
DBD declares after the damaged one cannot be read), `GHU` the root, `DLET`, sync point, and insert
the record again from what you read and your source. It refuses a store that is open, and a
store of a node of a high-availability pair (there, restore a backup on a single server, repair
that, and set the pair up again).

If you had [point-in-time recovery](pitr.md) or a backup from before the first damaged call, and
can apply what came after from your source, restoring is the other way.

## A certificate expired

**You see:** clients fail with `certificate has expired` (or `curl: (60)`), `openssl s_client` shows a
`notAfter` in the past, the HA nodes cannot talk to each other (cluster certificates).

**Check first:**

```sh
openssl x509 -noout -subject -enddate -in server.pem
```

`subject` is who the certificate is for and `enddate` its expiry.

1. **Get the new certificate** (chain and key) from your authority; the name or IP clients use must be in it.
2. **Replace `tls.cert` and `tls.key` together** (the files the configuration names). A key that does
   not match the certificate is refused and the old pair keeps serving.
3. **Send `SIGHUP`** to the server process (`kill -HUP PID`, `docker kill --signal=HUP NAME`). It
   reads the files again, without a restart, for every listener that uses TLS (HTTP, native, Redis).
   Connections already open keep the old certificate; new ones get the new one. A change of the
   *paths* in the configuration needs a restart.
4. **Verify** with the standard error (`TLS certificate reloaded from server.pem`; or `TLS certificate
   NOT reloaded, the old one stays` with the reason) and by comparing what is served:

<!-- test: guide-rb-incident/05-cert.sh -->
```sh
. ./env.sh
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS --cacert server.pem https://127.0.0.1:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done
serial() { openssl s_client -connect 127.0.0.1:8443 -servername localhost </dev/null 2>/dev/null | openssl x509 -noout -serial; }
before=$(serial); echo "before: $before"
# The new certificate (here a fresh self-signed one for the same names).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key.new -out server.pem.new 2>/dev/null
mv server.key.new server.key; mv server.pem.new server.pem
kill -HUP "$(cat oliviadb.pid)"
for i in $(seq 50); do grep -q 'TLS certificate reloaded' server.log && break; sleep 0.2; done
grep 'TLS certificate' server.log | tail -1
after=$(serial); echo "after:  $after"
test "$before" != "$after" && echo "the new certificate is served"
```

```text
before: serial=4B943296E1DD030E4D656A02A57FCA485825D690
oliviadb-server: TLS certificate reloaded from server.pem
after:  serial=52202D0312C531470EBD6BE4128990A4509FD80D
the new certificate is served
```

   (The example starts the server again because the previous playbook stopped it.)
5. **Clients that pinned the old certificate or its authority** must be given the new one.
6. **Alert before the next expiry** on `oliviadb_tls_cert_expires_in_seconds` in `/metrics` (the
   [monitoring runbook](monitoring.md) has the rule), and keep the date in your calendar.

For the HA pair's cluster certificates, rotation without a restart and revocation lists are **not
built** ([high availability, not built yet](../ha.md#not-built-yet)): replace them in a maintenance window,
one node at a time, with the failover of the [HA runbook](high-availability.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, our OliviaDB certificate expired or expires soon. Show me
    openssl x509 -noout -subject -enddate for the server's tls.cert. When I give you the new chain and
    key, check that they match (the public key of both), put them in place together with the same
    modes, send SIGHUP, and confirm "TLS certificate reloaded" in the standard error and that openssl
    s_client now shows the new serial and enddate. If it says NOT reloaded, put the old files back and
    tell me the reason. Never print the private key.
    ```

## A key rotation

**You see / when:** an API key may have leaked, a person or service no longer needs access, a key is
about to expire (`oliviadb_api_key_expires_in_seconds` below your threshold), or your schedule says so.

**Basics:** the server keeps the SHA-256 of each key in `api_keys` and never the key. A key is replaced by
adding the new one beside the old, **reloading** (no restart), moving the callers, removing the old one
and reloading again. A reload is `POST /v1/admin/reload` with an operator key, or `SIGHUP`. A file that does
not load is refused and the keys stay as they were, so a half-written file never locks callers out.

1. **A new key next to the old one**, then reload:

<!-- test: guide-rb-incident/06-rotate.sh -->
```sh
. ./env.sh
(umask 077; openssl rand -hex 24 > app-key.new)
python3 - <<'EOF'
import json, subprocess
c = json.load(open("config.json"))
new = subprocess.run(["oliviadb-server", "--hash-key", "-"], input=open("app-key.new").read(),
                     capture_output=True, text=True, check=True).stdout.strip()
old = next(k for k in c["api_keys"] if k["id"] == "app-1")
c["api_keys"].append(dict(old, id="app-2", sha256=new))
json.dump(c, open("config.json", "w"), indent=1)
EOF
api ops POST /v1/admin/reload
echo
curl -fsS --cacert server.pem -o /dev/null -w 'new key: %{http_code}\n' -H "Authorization: Bearer $(cat app-key.new)" https://127.0.0.1:8443/v1/memory/recall -X POST -H 'Content-Type: application/json' -d '{"query": "Ann", "budget": 50}'
# Move the callers; then remove the old key and reload again.
python3 - <<'EOF'
import json
c = json.load(open("config.json"))
c["api_keys"] = [k for k in c["api_keys"] if k["id"] != "app-1"]
json.dump(c, open("config.json", "w"), indent=1)
EOF
api ops POST /v1/admin/reload
echo
curl -sS --cacert server.pem -o /dev/null -w 'old key: %{http_code}\n' -H "Authorization: Bearer $(cat app-key)" https://127.0.0.1:8443/v1/memory/recall -X POST -H 'Content-Type: application/json' -d '{"query": "Ann", "budget": 50}'
mv app-key.new app-key
grep '"method":"RELOAD"' audit.log | tail -2
```

```text
{"api_keys":4,"added":["app-2"],"removed":[]}
new key: 200
{"api_keys":3,"added":[],"removed":["app-1"]}
old key: 401
{"added":["app-2"],"auth":"api_key",...,"method":"RELOAD","path":"api_keys",...}
```

2. **Verify** with the status codes above and with the audit log: each reload is one line, `"protocol":"admin","method":"RELOAD"`,
   naming who asked, and the ids of the keys `added` and `removed`; the audit log never holds key material.
   Calls under the old key appear with the key's `id`, so you see who still uses it before you remove it.
3. **A key that must die now (a leak):** remove it and reload at once. Sessions already authenticated on the
   native, Redis or SQL listener keep their identity until they close: restart the server to end those
   at once.
4. **A rotation that ends by itself:** give the old key an `expires` (RFC 3339); it is refused with 401
   after that moment, without a restart. Alert before it, on `oliviadb_api_key_expires_in_seconds`.
5. **Signing keys of an OAuth issuer** are rotated by the issuer: the server fetches the key set again when a
   token names an unknown `kid` (`jwks_url`), or when `jwks_file` changes. Alert on `oliviadb_jwks_expired == 1`.
6. **The master key cannot be rotated in place yet.** Protect it like the data: `oliviadb backup --server-dir`
   copies it into every backup ([what a backup gives its holder](../operations.md#backup-is-a-secret)). Per-tenant keys are destroyed by an erasure (next playbook), not rotated.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, rotate the OliviaDB API key for principal P. Generate a new key
    with openssl rand -hex 24 into a 0600 file (never print it), add it to api_keys with a new id and the
    same tenant, principal and profiles, reload with POST /v1/admin/reload, and check that the new key
    works. Read the audit log for the old key's id and tell me which callers still use it. Wait for my
    go-ahead, then remove the old key, reload, and confirm the old key now gets 401 and the audit log
    shows both reloads. If the key leaked, skip the wait.
    ```

## A person asks to be erased, or for their data

**You see:** a data subject exercises their right to erasure (GDPR article 17) or access and
portability (articles 15 and 20). Both are done by an **administrator**; an **erasure cannot be undone**,
so a second administrator confirms it.

**Basics:** everything the memory writes about a person is encrypted under that person's own key. Erasing
the person destroys the key first, so every copy (in the log, in tables, in backups that hold the data but
not an older copy of the key) becomes unreadable at once; then the records and their index entries are
deleted. The first request answers `202` with a confirmation link on the server (valid 15 minutes). Another
principal of the same tenant with the `admin` scope reads it (GET) and confirms it (POST); the requester then
repeats the request with the `request_state` it got, and the erasure runs.

1. **Identify the subject** by the name the memory knows them by (the entity), and record the request and
   its date (your legal record). Check what the memory holds with an export.
2. **Export** (articles 15 and 20): `POST /v1/admin/subjects/export` with `{"entity": "..."}` returns everything the
   memory holds about the person (facts, episodes, mentions, Mem0-compatible memories and agent-state
   documents that name them in `subject`). A subject the store does not hold is refused with 404.
3. **Erase:** the first request, the second administrator's confirmation, and the repeat with `request_state`:

<!-- test: guide-rb-incident/07-erase.sh -->
```sh
. ./env.sh
# The server is running again after the rotation playbook? Start it if not.
curl -fsS --cacert server.pem https://127.0.0.1:8443/readyz >/dev/null 2>&1 || {
  oliviadb-server --config config.json >> server.log 2>&1 & echo $! > oliviadb.pid
  for i in $(seq 150); do curl -fsS --cacert server.pem https://127.0.0.1:8443/readyz >/dev/null 2>&1 && break; sleep 0.2; done; }
field() { python3 -c 'import json,sys; v = json.load(sys.stdin)[sys.argv[1]]; print(v if isinstance(v, str) else json.dumps(v))' "$1"; }
# Something about Ann Lee to export and erase (the application wrote it).
api app POST /v1/memory/remember '{"step_id": "s2", "thread": "t1", "text": "Ann Lee moved to Paris.",
  "entities": ["Ann Lee"], "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Paris"}]}' > /dev/null
# 1. The data protection officer exports what is held.
api dpo POST /v1/admin/subjects/export '{"entity": "Ann Lee"}' > export.json
python3 -c 'import json; d=json.load(open("export.json")); print("export members:", sorted(d)[:6])'
# 2. The first erase request answers 202 with a confirmation link and a request state.
api dpo POST /v1/admin/subjects/erase '{"entity": "Ann Lee", "purge": true}' > erase.json || true
URL=$(python3 -c 'import json; print(json.load(open("erase.json"))["input_required"]["confirm"]["params"]["url"])')
# 3. A second administrator (not the requester) reads and confirms it.
curl -fsS --cacert server.pem -H "Authorization: Bearer $(cat sec-key)" "$URL" > /dev/null
curl -fsS --cacert server.pem -X POST -H "Authorization: Bearer $(cat sec-key)" "$URL" | field confirmed_by
# 4. The requester repeats the request with the state: now it is done.
RS=$(field request_state < erase.json)
api dpo POST /v1/admin/subjects/erase "{\"entity\": \"Ann Lee\", \"request_state\": \"$RS\"}" \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); print("key destroyed:", r["key_destroyed"]); print("not reached:", r.get("not_reached"))'
# 5. Memory has nothing about her any more.
test -z "$(api app POST /v1/memory/recall '{"query": "Where does Ann Lee live?", "budget": 300}' | field text)" && echo "recall: nothing"
```

```text
export members: ['aliases', 'claims', 'entity', 'episodes', ...]
security
key destroyed: True
not reached: [...]
recall: nothing
```

   | Part | Means |
   |---|---|
   | `entity` | the person's name as the memory knows them |
   | `purge: true` (first request) | also flush and fully compact the memory trees afterwards so that no live file still holds the records |
   | `request_state` | the token of the first answer; the repeat carries it so that the server knows the second administrator confirmed |
   | `confirmed_by` | the principal that confirmed; it must differ from the requester, otherwise 403 |

4. **Read `not_reached` in the answer.** It lists what the erasure did not and could not reach, so a request is never reported complete when it is not:
   exports and backups already taken, the **audit log** (an aggregate key such as an e-mail address stays readable in it), the change stream, and an
   index kept by an external vector store. Episodes that only name the person in free text are found only with the personal-data detector of the
   built-in models on (`"masker": true`); otherwise tag the person in `entities`. Agent-state documents are reached through a top-level `subject`
   field. [What an export and an erasure reach](../agent-memory.md#what-an-erasure-reaches) has the full table.
5. **Native aggregates** (a schema with `subject <root key>`) are erased with `POST /v1/admin/aggregates/erase` and `{"aggregate": "...",
   "subject": "..."}`, with the same two-administrator confirmation. It deletes the record, its index and reference entries in one transaction and
   destroys the key; reads as of an earlier version find nothing, and the change stream reports the nodes as deleted with `"erased": true`.
6. **Backups:** the key is destroyed in the live key store, so older backups that hold the data are unreadable **unless a backup of the keys
   taken before the erasure still holds that key.** Keep the backups no longer than your erasure promise allows (for example 30 days), and
   never restore keys from before an erasure (`--keys-from` of a point-in-time recovery takes the *current* keys for that reason).
   **High-availability pair:** the destroyed key remains, wrapped by the master key, in the database files of both nodes, with no time limit in this release; say so in your answer to the person.
7. **Logs:** ship the audit log to a store with the retention your promise allows, and choose keys that are not personal data (an opaque id).
8. **Answer the person** with what was done and what was not reached, from `not_reached`, and file your record.

**Verify:** the recall for the person returns nothing, the export of the person is refused with 404, and the audit log has the three lines of the
erasure (request, confirmation, repeat).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, handle a data subject request for "NAME" on our OliviaDB server.
    First export with POST /v1/admin/subjects/export using the DPO key and give me the file (do not paste
    personal data into chat). For an erasure: send the first request (purge true) with the DPO key, show me
    the confirmation link and stop. After a second administrator confirms it, repeat the request with the
    request_state, then check that recall returns nothing and the export now answers 404, and list
    not_reached verbatim so I can tell the person what was not covered. Never use the same principal
    for both administrators, and never restore keys from before the erasure.
    ```

## What can go wrong while you work

| You see | Cause | Do |
|---|---|---|
| the erase answer is 403 on confirm | the confirming principal is the requester, has no `admin`, or is in another tenant | a second administrator of the same tenant |
| confirm answers 404 | the link was used, unknown or older than 15 minutes | start the request again |
| the first erase request answers 404 | the store does not hold that subject | check the name; an export shows what is held |
| `POST /v1/admin/reload` answers 422 | the configuration file does not load | the keys stayed as they were: fix the JSON |
| `POST /v1/admin/reload` answers 409 | the server was not started from a file | restart with `--config` |
| after SIGHUP the log says `NOT reloaded` | the key does not match the certificate, or a file is unreadable | the old certificate keeps serving; fix the files and send SIGHUP again |

Stop the example server with `kill $(cat oliviadb.pid)`; the runner does it after the group.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, I give you a symptom: "SYMPTOM". Open docs/runbooks/incidents.md,
    pick the playbook that matches, and follow it step by step on our OliviaDB server. Read before you
    change: /healthz, /v1/admin/stats, the standard error and the audit log. Report what you found
    after each step and wait for my approval before anything that changes data, deletes a file, restores,
    erases or rotates a key. Never edit or delete files in the data directory.
    ```
