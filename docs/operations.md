<!-- SPDX-License-Identifier: Apache-2.0 -->
# Operations

Day-to-day tasks for the person who runs OliviaDB, one section each: when you need it, the
exact command, what it prints, and what to do when it fails. The first sections are about
`oliviadb-server` and its data directory; the later ones about DL/I stores. Sizing,
monitoring and upgrades at a glance: [Operate](operate.md).

| When | Task |
|---|---|
| a load balancer or Prometheus needs a target | [Monitor](#monitor) |
| you suspect damage, after a crash, before and after an upgrade | [Check the storage](#check-the-storage) |
| every night, and before any change | [Back up and restore](#back-up-and-restore) |
| updates and deletes leave old table files using space | [Reorganize storage online](#reorganize-storage-online) |
| a key leaked, a person left, a certificate expires | [Rotate keys and certificates](#rotate-keys-and-certificates) |
| someone asks who read or changed what | [The audit log](#the-audit-log) |
| writes are refused with "frozen" | [Write freeze](#write-freeze-what-to-do) |
| a new release | [Upgrade a version](#upgrade-a-version) |
| moving DL/I data, checking DL/I stores, DL/I call statistics | [DL/I stores](#dli-stores) |

Every command block below is run in CI, in order, in one directory (`tools/docs-snippets.py`,
group `guide-ops`), with the server on `127.0.0.1:8080` over plain HTTP to keep them short;
in production use TLS as in [run the server](run.md).

## A server to work on

An operator key (scopes `read`, `write` and `admin`; `admin` is what operator reports
need), a configuration with an audit log, two helper scripts the later steps use to start and
stop the server, and one fact in agent memory to protect:

<!-- test: guide-ops/01-start.sh -->
```sh
# An operator key (profiles read, write, admin): you keep the key, the server gets its hash.
(umask 077; openssl rand -hex 24 > ops-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data", "audit_log": "audit.log",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < ops-key)",
               "tenant": "acme", "principal": "ops", "scopes": ["read", "write", "admin"]}]}
EOF
# start.sh starts the server and waits until it is ready; stop.sh stops it.
cat > start.sh <<'EOF'
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server.log" >&2; exit 1
EOF
cat > stop.sh <<'EOF'
kill "$(cat oliviadb.pid)"
for i in $(seq 150); do kill -0 "$(cat oliviadb.pid)" 2>/dev/null || exit 0; sleep 0.2; done
echo "the server did not stop" >&2; exit 1
EOF
sh start.sh
# Something to protect: a fact in agent memory.
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/memory/remember -d '{"step_id": "s1", "thread": "t1",
  "text": "Ann Lee moved to Lyon.", "entities": ["Ann Lee"],
  "facts": [{"entity": "Ann Lee", "attr": "city", "value": "Lyon"}]}' > /dev/null
```

## Monitor

**When**: always. A load balancer asks `/readyz`, a supervisor `/healthz`, Prometheus scrapes
`/metrics`.

Keep the server's standard error in a persistent log (the example above sends it to
`server.log`). Fatal errors and Rust panics are reported there, with a backtrace for
panics. The release programs keep their symbol tables, so the backtrace (with `RUST_BACKTRACE=1`)
and a profiler such as `perf` show function names, not line numbers. Also have the supervisor record the process exit status or termination signal:
the process cannot write its own diagnostic when the OS stops it with `SIGKILL`.
SIGTERM and SIGINT start a **graceful shutdown** and end the process with status 128 plus the
signal number. SIGHUP is logged and reads the API keys and the TLS certificate again ([rotate keys](#rotate-keys-and-certificates)); it does
not end the server, so closing the terminal that started it is harmless, and SIGPIPE is ignored, so a log pipe whose reader has gone away does not end it.

When writes stall or reads wait, the engine's gauges say why; [normal values and what to do](runbooks/capacity.md#2-disk-and-compaction).

With asynchronous or vector indexes, alert on `oliviadb_index_lag_seconds` above 60 for 5
minutes (the shipped `alerts.yml` does): [what to do](runbooks/capacity.md#7-asynchronous-indexes-that-fall-behind).

### Shutting down: SIGTERM drains

On SIGTERM or SIGINT the server stops taking new work and finishes what it has started:

1. **New requests are refused** with `503`, type `shutting-down`, `retryable: true` and
   `Retry-After: 1` (the native protocol's ERROR 503 the same). The request was refused before it
   started, so it was not done: a client sends it again, to this node when it is back or to another
   (`docs/network-api.md`, Errors). `/readyz` answers 503 from then on, so that a load balancer
   stops sending; `/healthz` still answers 200.
2. **Requests in work finish.** The server waits up to `shutdown_grace_ms` (configuration key,
   default 30 000) for them. A request that only reads, and a stream, is cut when the time is up
   (a stream resumes from its last position). **A request that may write is waited for however
   long it takes**, the commit it is in is done or not, and the process never exits in the middle
   of one; the wait is bounded by the store's own lock and sync timeouts, and the log says every
   second what it waits for. A supervisor's `SIGKILL` after its own timeout remains the last
   resort and is as safe as a crash (the log recovers the store).
3. **What arrived at the end is answered.** A request already sent on a connection the server
   holds when the requests in work are done is not yet read; if the process exited then, the
   connection would be dropped and the client could not tell whether the request was done (an
   outcome unknown). The server therefore goes on answering for up to `shutdown_linger_ms`
   (default 2 000): each request that arrives gets its 503 `shutting-down` (not done, with
   `connection: close` over HTTP), and a change stream (`GET /v1/changes`, a watch's events, the
   native `WATCH`) ends cleanly with the same problem, as an `error` event and then the end of the
   body over HTTP, as an ERROR frame on the native protocol, so that the client resumes from the
   last position it holds. It stops waiting when every connection is closed, or when no request
   was refused for 0.3 s and no stream is open.
4. **The process exits** with 128 plus the signal number, and logs `exiting: every request
   finished` or how many reads were cut, and how the connections ended. A second signal during
   the drain or the wait ends it at once.

Set the supervisor's stop timeout above `shutdown_grace_ms` plus `shutdown_linger_ms` (Kubernetes: `terminationGracePeriodSeconds`,
systemd: `TimeoutStopSec`).

The Redis-protocol facade and the SQL projection are drained with the network API, by the same
count: a command or a statement that has started is in work until it ends (a write is waited for
however long it takes), and one that starts after the signal is refused and not run (`TRYAGAIN`
for the Redis-protocol facade, SQLSTATE `57P03` for SQL; a client may send it again, to this
node when it is back or to another). An open connection stays open until the process exits.
The HA node binary runs the same drain on its listener (`HaListener::drain`): a standby has
nothing in work and answers at once, a primary finishes what it has before it gives up the role.
The DL/I server is a separate process with its own shutdown (`docs/ha.md`).

<!-- test: guide-ops/02-health.sh -->
```sh
curl -fsS http://127.0.0.1:8080/healthz; echo
curl -fsS http://127.0.0.1:8080/readyz; echo
curl -fsS -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/metrics | grep '^oliviadb_http_requests_total'
```

```text
{"status":"ok"}
{"status":"ok"}
oliviadb_http_requests_total{route="/healthz",status="200"} 1
oliviadb_http_requests_total{route="/readyz",status="200"} 2
oliviadb_http_requests_total{route="/v1/memory/remember",status="200"} 1
```

* `/healthz` and `/readyz` need no key. On a single server both answer as soon as it
  listens; on an HA node `/readyz` is 503 unless the node is the primary and its storage is
  not frozen ([high availability](ha.md)).
* `/metrics` needs a key with the `admin` scope (403 otherwise). It gives
  `oliviadb_http_requests_total` by route and status, `oliviadb_http_in_flight`, and the
  transaction counters `oliviadb_txn_commits_total`, `oliviadb_txn_attempts_total`,
  `oliviadb_txn_pessimistic_total` (labels `records="one"|"several"`),
  `oliviadb_txn_records_total` and `oliviadb_txn_refused_total` (`status="403"|"413"`),
  `oliviadb_storage_frozen` (1 while a storage error has frozen the node's writes), and with `pitr_archive` configured the `oliviadb_pitr_archive_*` series (`oliviadb_pitr_archive_lag_seconds`: seconds since the last good seal, ship and upload; see [point-in-time recovery](runbooks/pitr.md#let-the-server-do-it-on-a-timer)).
* **Alert on**: `/readyz` failing; a rising share of 5xx statuses; `"frozen": true` in
  `/v1/admin/stats` (below) or `oliviadb_storage_frozen` at 1; disk space of the data directory.
* **If it fails**: no answer at all means the process is down or not listening: read its
  standard error (the server prints why it stopped or did not start: a configuration
  error, a store held by another process, a port in use).

## Check the storage

**When**: after a crash or a disk incident, before and after an upgrade, and on a schedule
(weekly is plenty: every block also checks itself when it is read).

<!-- test: guide-ops/03-check.sh -->
```sh
curl -fsS -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/check > check.json
grep -q '"result":"clean"' check.json && echo "storage check: clean"
curl -fsS -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/stats > stats.json
grep -q '"frozen":false' stats.json && echo "writes: not frozen"
```

```text
storage check: clean
writes: not frozen
```

`GET /v1/admin/check` reads every block of every tree at one version, beside the running
server, and answers the report of `oliviadb check` (`result`: `clean`, or the findings with
their codes, listed in "Reference: integrity check" below). `GET /v1/admin/stats` gives per
tree its commits, bytes logged, flushed and compacted, last version, block cache hits and
misses, and `frozen`. On a server with a `dli` section the check also reads every DL/I database (its `databases`
member, with the record locality) and holds the DL/I system while it runs.

**The server does not start**: that is when a check matters most, and `GET /v1/admin/check`
needs a running server. `oliviadb check --server-dir DIR` checks the data directory without it:
every table of the three trees read in full (block checksums, entry order, the manifest's
counts), every key against the master key, and the format mark. Exit 0 clean, 3 errors found,
1 warnings or it could not run. A directory that holds data and no format mark (`memory/FORMAT`)
is a warning: the server does not start on it until `oliviadb upgrade` has run.

```sh
oliviadb check --server-dir data
```

```text
tree memory/durable: 0 tables, 0 blocks, 25 entries, last version 117729148226568192
tree memory/session: 0 tables, 0 blocks, 1 entries, last version 117729148213460992
tree memory/state: 0 tables, 0 blocks, 0 entries, last version 0
keys: 3 files (0 destroyed)
format: written by 0.5.5, format 2
result: clean
```

It opens each tree as the server would at its start (a directory left by a crash replays its
log), so run it with the server stopped; with a server running it fails with `in use`.
`--online` checks a copy taken beside the running server instead. `--json` prints the report
of `GET /v1/admin/check`. Do not point `oliviadb check --store` at one of the three trees: that
check is for DL/I stores, and it refuses a server's tree with a pointer to this command.

**If it fails**: findings with severity `error` mean damaged data. Stop writing to it
(take the server out of the load balancer), keep the directory as it is for analysis,
restore the last good backup into a new directory (next section) and check that. When a
file named by the manifest (a level table, the manifest itself, or an active WAL log) is
missing or unreadable, the server's start, `oliviadb backup` and `oliviadb check` list every
missing or unreadable file with its store directory and level, note that a power loss on a
version before 0.6.6 can leave a manifest pointing at a lost file, and direct you to restore
from a backup (`oliviadb restore`).
There is no salvage command that copies what is still readable into a new store: without a
backup, keep the directory as it is and ask for help.

## How long history is kept

The server releases replaced versions of agent state, aggregates and agent memory once they are
older than `history` in its configuration; current values are never released. The default is 30
days, the smallest value `1d`, and `all` keeps everything. One value covers every kind, or give one
per kind:

```json
{"history": "90d"}
{"history": {"memory": "30d", "state": "1d", "aggregates": "1y"}}
```

Agent state and aggregates are stored together, so that store keeps the longer of the two, and the
longest `history` of the aggregates in the schema if that is longer. The server prints what is kept
at its start:

```text
oliviadb-server history kept: memory 30d, state 1y (because of aggregates), aggregates 1y, dli all (not released)
```

DL/I databases keep every version whatever `dli` says: every replace and delete adds to their
disk use, by about the segment's length and 20 bytes for each `REPL` (100,000 replaces of 200
records of 200 bytes, each committed, took 22 MB; the records themselves 45 KB). `oliviadb reorg`
gives none of it back. A `dli` value other than `all` in the per-kind form has no effect; the server starts with
a warning, and 0.8.0 will refuse it. To recover the space, stop the programs that write, extract
each database with `oliviadb extract`, load the extracts into a new store with `oliviadb load`, and
serve that store ([extract and load](dli-quickstart.md#6-extract-and-load)): it has the size of
the data again.

Releasing a version does not shrink the files by itself. The space of released versions is taken
back when later writes cause the tables to be merged; on a server with few writes, `oliviadb reorg`
rewrites the tables ([reorganize storage online](#reorganize-storage-online)).

A new data directory holds nothing older than itself: an `as_of` read of aggregates from before
its creation is 410 with `oldest_version`, from the first request on.

### Change the setting

A start with another `history` than the data directory was last run with says what that does, before
anything is released:

```text
oliviadb-server history shortened: agent memory from 30d to 7d: from 2026-12-27T09:00:00.000000Z on, versions replaced before 2026-12-20T09:00:00.000000Z are released, and later ones as they get older than 7d
oliviadb-server history lengthened: agent memory from 7d to 30d: what was released does not come back
```

A shorter setting waits 24 hours; set it back within that time and nothing is lost. A longer one
brings nothing back: only what is still there is now kept longer. `/v1/admin/stats` shows the windows
in force and, while nothing is released, `released_from`.

What a short `history` changes and what it does not:

* An `as_of` read, a change-stream position or an export of a version older than the versions kept is
  refused (410 `gone`; SQL: `22023`), never answered with a newer one. A consumer of a change stream
  that stops for longer than `history` starts again from a current position.
* Current values, and `known_at` and `valid_at` of agent memory, are answered as before: claims are
  records, not replaced versions.
* Erasing a data subject does not depend on the setting.
* A point-in-time restore uses its baseline and logs, not the history the server keeps.
* In a high-availability pair the primary decides what is released and the standby follows: give both
  nodes the same setting, so that a failover does not change it.

A release round runs every 10 minutes. Releasing waits:

* 7 days on the first start on an existing data directory without `history.state` (an upgrade, a
  restore);
* 24 hours after you shortened `history` (making it longer again brings nothing back);
* 24 hours after the server was stopped for more than a day;
* for as long as the wall clock jumped by more than an hour or went backwards.

The server logs why nothing is released. It keeps these times in `history.state` in the data
directory. A damaged file stops releasing and does not stop the server; removing it starts the
7-day wait.

## Back up and restore

**When**: every night, before an upgrade, before any manual change to the data directory.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/backup.svg"

<figcaption>One command copies the trees while the server runs, then the keys and the master key; a restore goes to a new directory, which the server is started on</figcaption>
</figure>

The server's data directory holds three trees (`memory/durable`, `memory/session`,
`memory/state`: agent memory, agent state and native aggregates; the **native aggregates, the
business data of a ledger, are in `memory/state`**, so a server that uses no agent memory still
has its data there, and the report names it), the per-tenant keys
(`memory/keys`) and the master key (`master.key`) that wraps them. `oliviadb backup
--server-dir` takes all of it in one command while the server writes: the trees consistent
at one version, then the keys (so every key the copied data needs is in the backup), then
the master key; it checks that every key opens with that master key:

A restored directory has no record of when its history was last released (`history.state` is
not in a backup), so a server started on it releases no old versions for the first 7 days.

<!-- test: guide-ops/04-backup.sh -->
```sh
oliviadb backup --server-dir data --out backup
```

```text
tree data/memory/durable (agent memory, durable) -> backup/0: 0 tables, 25 entries, last version 117729148226568192
tree data/memory/session (agent memory, session) -> backup/1: 0 tables, 1 entries, last version 117729148213460992
tree data/memory/state (native aggregates and agent state) -> backup/2: 0 tables, 0 entries, last version 0
keys -> backup/keys: 3 files (0 destroyed); master key -> backup/master.key
backup of data at version 117729148231155711 in 2 ms
```

The backup is checked as it is taken (`BACKUP.json` records its version and any problem; a
backup with problems is refused by `restore`). Keep it on another disk or site.

**A backup of a server opens everything in it**: encrypt it and restrict who reads and writes it
([what a backup gives its holder](#backup-is-a-secret)).

A backup is **a copy**: it shares no file with the live data, so putting it next to `data`
on the same file system (as above) is not a risk of one damaged file spoiling both. It still
shares the disk, so keep a second one elsewhere. For a fast local snapshot, `--link` makes
hard links to the tables instead of copying them; a linked backup shares its blocks with the
live data and protects against nothing that damages those files.

**Restore** into a new directory (`oliviadb restore --server-dir` refuses one that exists),
then stop the server, put the copy in place and start:

<!-- test: guide-ops/05-restore.sh -->
```sh
oliviadb restore --backup backup --server-dir restored
# Put the restored copy in place of the server's directory and start on it.
sh stop.sh
mv data data.old && mv restored data
sh start.sh
curl -fsS -H "Authorization: Bearer $(cat ops-key)" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/v1/memory/recall -d '{"query": "Where does Ann Lee live?", "budget": 200}' \
  | grep -o 'Ann Lee location: Lyon'
```

```text
restored restored/memory/durable at version 117729148231155711 (0 newer versions left out)
restored restored/memory/session at version 117729148231155711 (0 newer versions left out)
restored restored/memory/state at version 117729148231155711 (0 newer versions left out)
restored 3 key files and the master key into restored
Ann Lee location: Lyon
```

The backup and the restored directory keep the keys readable by their owner only (files 0600
in directories 0700, whatever the umask). Run the backup as the server's user, so the copies
belong to it.

`--at VERSION` restores an older version than the backup's, as far as the trees kept
history. A version older than everything in the backup gives an empty store, and `restore`
warns of it.

`restore` reads what it restores (every block's checksum, entry order, the counts of the
manifest) and fails when the backup was damaged after it was taken (`... the backup is
damaged: table t-00000014.sst ...: block checksum mismatch`), leaving nothing behind. A
directory without `BACKUP.json` is refused as an incomplete backup.

* **The keys and erasure.** Erasing a data subject destroys its key, which makes every copy
  of its data unreadable, in backups too, as long as no backup of the keys still holds that
  key. Keep the keys' backups no longer than your erasure promise allows (for example 30
  days), and the master key apart from the data, readable only by the operators.
* **If it fails**: `the copy failed its check` names the tree or the key and the problem. A
  tree's problem: the source has damage; check it (previous section) and use an older backup.
  `key ...: does not open with the master key`: `master.key` in the data directory is not the
  one the keys were wrapped with (it was replaced); find the right one before anything else,
  as a server started with the wrong one cannot read personal data. `... exists` on restore:
  restore into a new directory. `not a server's data directory`: `--server-dir` names the
  server's `dir` (in the container image `/data/state`).
* **Trees only**: `oliviadb backup --store DIR [--map NAME=DIR]...` copies stores without
  keys (DL/I stores, below); `oliviadb restore --store` restores them. A tree of a server's data
  directory (`memory/state`) restored this way is not a server's data directory: its agent state and
  the records of data subjects are sealed under keys that did not come with it, and the server
  refuses to start on it. Use `backup --server-dir` for a server. If only the tree was taken,
  restore it to `NEWDIR/memory/state`, which also writes the format mark (`memory/FORMAT`), copy
  that server's `master.key` to `NEWDIR/master.key` and its `memory/keys` to `NEWDIR/memory/keys`,
  and write the line `state` to `NEWDIR/memory/TREES`; the other trees start empty.
* **To recover a point after a backup**, take a recovery baseline and retain its log, below.
  Ordinary backups do not retain the log.

### What a backup gives its holder { #backup-is-a-secret }

!!! danger "A backup of a server reads as the server does"
    * **Whoever holds a backup of a server directory can read all of it.** It holds `master.key`,
      every tenant's keys and every tenant's data. A server of one's own, started on a restore of
      it with any API key configured for the same tenant and principal names, serves that data:
      the API keys are not in a backup and are not needed. There is no backup of one tenant.
    * Keep backups on **encrypted storage that only operators can read**. No setting keeps the
      master key outside the server directory or out of the backup. To store them apart, move
      `master.key` out of the backup directory after it is taken and put it back before a restore
      (without it `restore` refuses).
    * **`BACKUP.json` is not signed.** Its checksums find damage, not intent: someone who can
      write the backup can change the data and the list together. A backup whose list of files is
      gone restores with a **warning and exit 0**. Restore only backups from a place that only you
      can write, and read the warnings of a restore.

## After a stop that did not flush

A server killed (`kill -9`, a power cut) holds commits in its write-ahead log that no flush has
written to tables yet. The next start replays them before it serves, and says so on standard
error: `oliviadb-server: recovered N commits from the write-ahead log after a stop that did not
flush`, with `; M bytes at the end of TREE/wal-NNNNNNNN.log were not a complete record and were
cut` when a log did not end in a whole record. After a crash or power cut that is normally an
unfinished write, whose writer never got an answer; if the medium or a copy damaged the file,
acknowledged writes may be among those bytes. A start that finds nothing to replay prints no
such line.

A start that is refused before it serves anything (a configuration, schema, TLS or port error)
ends as an orderly stop, so the next start reports no recovery.

A log that a flush had retired and that is still there, in a tree without `RETAIN-WAL`, is
reported and kept: a stop just after a flush can leave one behind; if point-in-time recovery was
on for the directory, such logs are its history and the marker is lost.

**A log that lost its end is not noticed.** On a single server, if the end of a log is lost
after the server was killed (the file shortened or emptied from outside, or a disk that lost data
it had confirmed), the next start cannot tell it from a write that never finished: it opens
without those writes and may say nothing. An archive protects, and an HA pair only as far as
[its page says](ha.md#lost-log-end). An archive
([point-in-time recovery](runbooks/pitr.md)) gives back the writes that had reached it, up to the
last `pitr archive` or `pitr ship`, and no later ones.
{: #lost-log-end }

Until a flush has written them to tables, the write-ahead log is the only copy a single server
has of the latest commits. A log is emptied, for example, by a copy or a restore that made the
file and not its contents, or by a file system repair that set its length to zero; `oliviadb
check` finds nothing wrong then, because an empty log is what a log looks like before its first
write. Nothing on disk says yet how much of a log had been synced, so there is nothing to compare
with. After an orderly stop the server has such a record and refuses to start (see [A log or
manifest damaged after an orderly stop](#damaged-after-stop)), and a DL/I store after an orderly
close. If the machine or its disk had a fault and the last writes matter, compare the sizes of the
`wal-*.log` files with a copy made before anything else touched them, and restore from a backup if
one was shortened or emptied.

**A missing or emptied tree is refused.** The memory directory of a server lists the trees it
holds (`memory/TREES`). When one of them is gone, or its directory is empty, the server does not
make a new one: it refuses to start and names it. A directory written by an earlier version has
no list yet; there the `durable` tree is expected once it has data keys, and the `state` tree once
there are keys of agent state or of aggregates' subjects. A tree that lost only its `CURRENT` is
named with the files left in it. Every tree, and the DL/I store, is checked before the start writes
to any of them, so a refused start leaves the files as they were. Restore
from a backup. To start the tree empty and lose its data, list the other trees in
`memory/TREES`, one name a line.

**Releases up to 0.6.5 could lose files at a power loss** (or a kernel crash): tables written by
a background flush, a compaction or a bulk load were synced but their names were not
([fsync(2)](https://man7.org/linux/man-pages/man2/fsync.2.html)). A store damaged that way does
not start and `oliviadb check` and `backup` fail on it with `No such file or directory`; no tool
repairs it, restore it from a backup (and replay the recovery log, if you keep one). Upgrade to
0.6.6 to close the gap.

After an orderly stop (SIGTERM or SIGINT, once the requests in work finished: see "Shutting
down" above) the replay is routine and is not reported: the server leaves a file,
`clean-shutdown`, in the data directory, and the next start removes it before it serves, so
a later `kill -9` is not taken for that stop. The file holds the version that stopped and the
time. At the next start the server warns on standard error when another version stopped last
(`the last orderly stop was by version X; this is Y`), and when files of the data directory
changed after the stop (`files of the data directory changed after the last orderly stop`: a
server of another version, which 0.4.0 and earlier could not refuse for a newer format, or a
tool such as `reorg` or `restore`, ran on it); run `oliviadb check --server-dir DIR` after such a
warning. An incomplete last record (`bytes_cut`) is reported whatever the marker says. The
zero-filled space a preallocated log ends in (below) is not an incomplete record and is not
counted in it.

The recovery line also says when there is no marker: it was an unclean stop, or a server of an older version (0.5.x) started on the directory after the orderly stop and removed the marker, even if that start then failed. A start of an older version on a directory of a newer one therefore leaves the next start with no version to name: the recovery line is all it prints.

**Preallocated write-ahead logs.** The logs of agent memory, agent state and the DL/I stores
keep 4 MiB of zero-filled space ahead of the data they hold, so that a log sync persists the
data and not also a new file length: a sync point of a DL/I program (an `ISRT`, or a `GHU` and
`REPL`, then the sync point) costs one file sync, and a window that includes a log switch adds
at most 4 file syncs per flush. The zeros are not data: recovery over a stale zero tail reads
up to the last complete record. Count the 4 MiB per log in the disk you plan.

## Recover to a point in time

Use `oliviadb pitr` when you need to undo a bad batch without losing everything
since the last backup. Start **before** the incident: stop the database briefly,
take a baseline, then restart it with an engine that keeps its write-ahead logs
(WALs). Stop it again to seal a log archive. You can restore any retained version
from the baseline through the last seal, even if compaction removed that history
from the live database. The restored copy is separate from the live database.

<figure markdown="span">
--8<-- "docs/assets/diagrams/pitr.svg"
<figcaption>The baseline and sealed log are the inputs to recovery. The reference is independent of both.</figcaption>
</figure>

!!! agent "Ask your agent"
    Using the oliviadb-operate skill, list every OliviaDB tree and mapped store
    we need to recover. Plan maintenance windows for the baseline and log seals.
    Rehearse restoring a version before a bad write, and compare the result with
    a reference copy taken at that version. Do not replace the live database.

### Rehearse with synthetic data

This example uses one DL/I tree so it needs no running server. The first seal
gives us a version to record and an independent physical reference. The second
seal includes another write, which the recovery leaves out.

<!-- test: guide-pitr/lib/PARTS.dbd -->
```text
         DBD   NAME=PARTS,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=2
         FIELD NAME=(ID,SEQ,U),BYTES=2,START=1
         DBDGEN
         FINISH
         END
```

<!-- test: guide-pitr/01-recover.sh -->
```sh
load_part() {
    printf '%s\n' '{"oliviadb_extract":1,"dbd":"PARTS"}' \
        "{\"dbd\":\"PARTS\",\"segment\":\"PART\",\"data\":\"x:$1\"}" |
        oliviadb load --store live --lib lib --ascii
}

load_part 3031
oliviadb pitr begin --store live --out baseline

load_part 3032
seal=$(oliviadb pitr archive --store live --backup baseline --out log-at-reference)
version=$(printf '%s\n' "$seal" | awk '/^archived through version / {sub(/:$/, "", $4); print $4}')
test -n "$version"
oliviadb backup --store live --out reference-backup
oliviadb restore --backup reference-backup --store reference

load_part 3033
oliviadb pitr archive --store live --backup baseline --out log
oliviadb pitr restore --backup baseline --log log --at "$version" --out recovered
oliviadb pitr verify --restored recovered --store reference
oliviadb pitr end --store live --backup baseline
```

`verify` reports the number of records that match in all stores or exits with
an error. A reference is optional for disaster recovery but essential for a
rehearsal. Check the application separately before switching service to the
recovered data. The example's recovered tree is in `recovered/dli/0`.

### Seal a cut on the running server

`oliviadb pitr archive` needs stopped stores. To name a recovery version without stopping the
server, call `POST /v1/admin/pitr/seal` with an admin key (no body, no parameters). The server
takes the newest version any of its three trees has issued (or the end of the last completed
millisecond) and, in each tree under its write lock, writes an empty synced batch at that version
when the tree has not reached it. The answer is `{"version": "...", "trees": [{"tree": "memory/durable",
"wal_sequence": "..."}, ...]}`: every commit up to `version` is in the write-ahead logs of all trees,
and every later commit is at a later version. Use the version as the `--at` target after the archive
is taken; the answer is the recovery point objective you can state without a stop (the cut is
only as old as the last call). The retained log files are then copied to the archive by
`oliviadb pitr ship` while the server runs (see
[point-in-time recovery](runbooks/pitr.md#without-stopping-the-server-ship-the-log-continuously));
DL/I trees are not sealed by this call.

The baseline itself is taken on the running server by `POST /v1/admin/pitr/begin` with
`{"out": "/absolute/new/directory"}` (admin; the directory must not exist and must be outside the
server directory). It answers the baseline version and, per tree, the active log and the version
the tree was taken at; see [point-in-time recovery](runbooks/pitr.md).

### Switches and operating limits

| Switch | What it selects |
|---|---|
| `--server-dir DIR` | All three server trees: durable memory, session memory, and state with native aggregates. |
| `--store DIR [--map DBD=DIR]...` | A DL/I system and each mapped store. Combine with `--server-dir` to cover both. Use the same mapping at every cut. |
| `--out DIR` | New baseline, archive or restored directory. The parent must exist. |
| `--backup BASE`, `--log LOG` | The paired baseline and an archive sealed from it. Archive directories are cumulative, not chained. |
| `--at VERSION` | Exact HLC version, as printed by the tool. |
| `--s3 s3://BUCKET[/PREFIX]`, `--s3-endpoint URL`, `--s3-region R` | On `ship` and `fetch`: the S3-compatible object store of the continuous archive (credentials in `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`). An `http://` endpoint on another host needs `--s3-allow-http`. |
| `--timestamp-ms MS` | Inclusive Unix epoch milliseconds (UTC), on the recorded HLC. Give this or `--at`, not both. |
| `--keys-from DIR` | For server restore only, separately kept, **current** key state in the server directory layout. Never restore pre-erasure keys. |
| `--restored DIR` | On `verify`, the result of `pitr restore`. The other switches identify the stopped reference. |

Stop all owners of the listed trees for `begin`, `archive` and `end`; these
operations use local filesystem access, not an admin API. Keep application
configuration and schemas separately. For a combined restore, server trees
go under `NEW/memory`; inspect `NEW/RECOVERY.json` for the mapped DL/I tree
ordinals under `NEW/dli` and point the server configuration at those trees.
The procedure is for single-node storage and does not restore cluster control state.

**What recovery point you get.** `pitr begin`, `pitr archive` and `pitr end` open the trees
themselves, so they cannot run while a server or program holds them: the log archive is sealed
with the server stopped. A restore reaches the last seal, not any moment before a failure: the
recovery point objective is the interval between the maintenance windows in which you seal
(commits made after the last seal are in the live logs only, and are lost with the disk).
Seal as often as that objective needs: with the server stopped (`pitr archive`), or on the running
server, which names a cut with `POST /v1/admin/pitr/seal` and ships the logs with `oliviadb pitr ship`
([Seal a cut on the running server](#seal-a-cut-on-the-running-server)).

Two messages:

* `pitr verify` answers `store N differs from the reference at version V` (exit code 3) when the
  restored store and the reference differ. The reference must be a stopped copy of the store as
  it was at the cut `V`; a reference taken **later** than the cut, such as the live directory of
  a server that kept running, always differs. When the reference holds versions newer than the
  cut, the message says so (`the reference holds versions up to N, newer than the cut V`).
* `pitr archive` after `pitr end` says that WAL retention is not on for the tree and to run
  `pitr begin` for a new baseline: `pitr end` turned retention off.

Allow disk space for **all** WAL writes since the baseline, not just the data
that is still live. That includes offline sorted loads (`oliviadb load` in its
default or `--sorted` mode): while WAL retention is active, a sorted bulk load
still builds sorted tables straight into the bottom level (avoiding memtable and
compaction amplification) and streams the loaded entries in bounded-memory WAL
records (up to 4 MiB each) into a dedicated retained log generation before one
manifest edit installs the tables and advances the log number past it. Later
opens skip that log, while `pitr archive` and `pitr restore` replay it like any
other commit; multi-version historical bulk rebuilds are refused until `pitr end`.
Online bulk loads (`oliviadb bulk load`, `oliviadb import`) and online
reorganization (`oliviadb reorg`) already use the ordinary WAL and table paths.
The archive is checked and sealed; copies of live WAL files
are not a substitute. `pitr end` lets the next normal open retire logs already
in tables. Keep the baseline and at least one sealed archive on separate
storage under your usual access and retention policy. The recovery point after a
source disk failure is no later than the last successful seal.

**Sizing a rehearsal.** A local release build on an M3 Max archived 134.5 MB of
synthetic WAL at 169 MB/s (5.9 s/GB) and restored it at 122 MB/s (8.2 s/GB).
The test uses 32,768 records of 4 KiB in 256 batches and verifies them after
timing. These are rates from a sub-GB sample, not guarantees; measure with your
stores, backup disk and batch sizes. Reproduce with
`cargo test --release -p oliviadb-ops --test pitr recover_wal_throughput -- --ignored --nocapture`.

## Reorganize storage online

Use `oliviadb reorg` to rewrite the server's data tables after heavy updates or
deletes. Reads and writes continue while the rewrite runs. The job covers
native aggregates, memory and state, and the same server's configured DL/I
stores. It leaves the history policy and retention settings unchanged.

<figure markdown="span">
--8<-- "docs/assets/diagrams/reorg.svg"
<figcaption>New writes still use the ordinary write path. The manifest switches to the replacement only when it is on disk.</figcaption>
</figure>

!!! agent "Ask your agent"
    Using the oliviadb-operate skill, check the free disk and recent write stalls.
    If there's room for a second copy of the largest tree, request one online
    reorg. Record its job ID and the installed table bytes before and after each
    tree. Check every error row and don't advance the history watermark to make
    the numbers smaller.

### Start and check a job

On the server host, set `native_socket` in the server configuration. Pipe an
operator API key from your approved credential source into standard input. Don't
put it in the command line. The following example starts an isolated test server
with a **synthetic** key and checks the same job the CLI started:

<!-- test: guide-reorg/01-rewrite.sh -->
```sh
hash=$(printf '%s' guide-operator-only | openssl dgst -sha256 -r | cut -d' ' -f1)
cat > config.json <<EOF
{"listen":"127.0.0.1:0","native_socket":"reorg.sock","dir":"demo",
 "api_keys":[{"sha256":"$hash","tenant":"test","principal":"operator","scopes": ["admin"]}]}
EOF
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 100); do [ -S reorg.sock ] && break; sleep 0.1; done
test -S reorg.sock
printf '%s\n' guide-operator-only | oliviadb reorg --native-socket reorg.sock
for i in $(seq 100); do
    report=$(printf '%s\n' guide-operator-only | oliviadb reorg --native-socket reorg.sock --status --id 1)
    printf '%s\n' "$report" | grep -q '"state":"complete"' && break
    sleep 0.1
done
printf '%s\n' "$report" | grep -q '"state":"complete"'
printf '%s\n' "$report" | grep -q '"tree":"memory/state"'
```

The first command returns a JSON report with `state: "running"`; it doesn't wait
for the rewrite. The second reports progress for job `1` on this fresh server.
Use the actual ID the first command returns on an existing server.

| Switch | What it does |
|---|---|
| `--native-socket FILE` | Connects to the local native Unix socket of `oliviadb-server`. A server of the same user or of root is sent the request and the key wherever the socket is. A server of another user is too, unless a directory above the socket (or above where a link to it leads) is writable by everyone, with the sticky bit (as `/tmp`) or without: then nothing is sent. |
| `--status` | Reads the latest job rather than starting a new one. |
| `--id ID` | With `--status`, requires the latest report to match this job ID. |

For a remote operator, use the native `ADMIN_REORG` request, MCP
`admin_reorg_start` / `admin_reorg_status`, or HTTP `POST /v1/admin/reorg` /
`GET /v1/admin/reorg?id=ID` over TLS. All require the `admin` scope.
Only one job can run at a time. If the start is refused because a job is
running, inspect that job. The job and status are not retained across restarts.

### Read the space report

The byte fields count installed sorted table files, not total disk use:
WALs, active memtables, separate index files and temporary output aren't counted.
Later flushes can increase the after size. The totals cover successful trees;
a `failed` report names any failed tree and the CLI exits 3. Already-published
trees stay published. Alternate storage backends must be maintained separately.

Plan for output files alongside the input files until each tree publishes.
One tree rewrites at a time; ordinary flush limits can still cause write stalls
during heavy traffic. Run reorg off peak if write latency matters.

**Zero padding in table files.** Tables are written page-aligned on purpose: a block
starts at a multiple of 4096 bytes and is kept with its filter in one unit, so a cold point
lookup reads the pages it needs and no more: the index partition is resolved once, a resident
data block is searched without reading a cold filter, and when both are cold the Bloom filter
is read first so a key it rules out (a cold miss) costs only the filter's bytes and no data
block read (measured by `cold_point_lookup` on 65,536 keys of 512 B values, 1 MiB cache,
1,024 spread lookups: 4 KiB blocks read 4,014.8 B/lookup on cold hits vs 356.6 B/lookup on
cold misses; 16 KiB blocks read 15,915.4 B/lookup on cold hits vs 269.0 B/lookup on cold
misses; before the fix both hits and misses read ~4,000 B at 4 KiB and ~16.3 KB at 16 KiB).
The bytes between a block's end and the next
page are zeros that no reader looks at. How much of a file that is depends on the entries:
a block that does not fill its pages (large values, few entries per block) leaves more.
The review behind issue #296 measured 1.5 % to 45 % of zero runs of 64 bytes or more in
tables of 6 to 8.5 MB. Count the padding in the installed table bytes when you size a disk.
`oliviadb reorg` rewrites with the same layout, so it does not return the padding; it
returns the space of dead entries and old versions only.

**Block cache and retired tables.** When a compaction retires a table, the block cache
tracks a per-table 64-bit shard bitmask and a per-table index of cached block numbers in each
shard, so `forget_table` locks only the shards holding that table's blocks (0 shards for a
cold table) and visits only that table's cached slots, independent of cache size (measured by
`cache_forget` across 5 runs at 64 MiB / 1 GiB / 8 GiB of cache, up to 2.4M cached slots:
cold 0-block drops median 0.02 / 0.03 / 0.02 us, 4-block drops median 0.78 / 1.48 / 1.53 us,
and end-to-end `Db::compact_all` median 0.84 / 0.79 / 0.76 ms).

**Open table files.** The node's cache of open table files is sharded by path (power-of-two,
up to 64 cache-line-padded shards, one lock each) with an O(1) intrusive doubly-linked LRU:
a hit moves the slot to the head in O(1), a miss evicts the tail in O(1) without scanning
descriptors, and both `Vfs::open` and evicted/forgotten `VFile` drops run outside the shard
lock. Concurrent requests for the same cold file coalesce onto one open (with unwind cleanup
on panic), and per-path invalidation ensures a file forgotten while being opened is neither
cached nor allowed to block a newer generation's open. Measured by `fd_cache` (5 runs,
lock-free `FastVfs`, 64 / 1,024 / 4,096 descriptors): cold misses median 206.4 / 211.6 /
245.2 ns (max 267.8 / 217.9 / 249.2 ns), warm misses median 204.1 / 228.2 / 224.3 ns,
single-thread hits median 55.2 / 55.1 / 55.7 ns, and 4-thread hits median 145.0 / 110.3 /
92.6 ns.

**Picking and installing a compaction.** Each tree keeps the bytes of every level as tables
come and go, finds the tables a compaction overlaps in the next level by binary search (levels
above 0 are sorted and do not overlap), and installs the result by replacing that run of the
level's catalog in one splice, not by a scan, a `retain` and a sort. A level's catalog holds
two pointers per table. Measured by `catalog_cost` in `db.rs` with 10,000 / 100,000 / 1,000,000
tables in each of two levels: checking the size of a level 50 us / 762 us / 20.6 ms before, 0.2 /
0.2 / 0.9 us after; finding the overlap 32 us / 4.8 ms / 46.5 ms before, 0.5 / 0.4 / 0.5 us after;
install 757 us / 13.4 ms / 203 ms before (retain and sort), 16 us / 0.6 ms / 12 ms after (four
splices, so about 3 ms for one at a million tables: the move of the pointers behind the run,
which still grows linearly with the level but with a small constant).

**Sizing a rewrite.** An M3 Max release-mode test rewrote 136.5 MB of installed
tables to 34.1 MB in 0.130 seconds (1,050 MB/s of input, 0.95 s/GB). The local
input was warm: four generations of 32,768 synthetic 1 KiB values, with the
watermark set before the job and verification outside the timing. This is not
a cold-disk or mixed-traffic estimate. Reproduce with
`cargo test --release -p oliviadb-core --test reorg reorg_throughput -- --ignored --nocapture`.

## Export and load data in bulk

Use `oliviadb bulk` to move whole types of native aggregates, or segment types and whole
hierarchies of a DL/I database, in and out as NDJSON, CSV, tabular CSV (export only), Parquet or `ims-unload` files.
An export is a consistent snapshot taken through the operator's own grants: what the access
profile or view PSB hides stays out of the files and what it masks is masked in them. A load
goes through the ordinary insert rules. Both can be interrupted and started again with the
same command. `oliviadb bulk`, `convert` included, needs Linux or macOS: on Windows it is
refused (`bulk needs a native Unix socket`).

<figure markdown="span">
--8<-- "docs/assets/diagrams/bulk.svg"
<figcaption>The top row is an export, the bottom a load. The server applies grants and checkpoints; the command moves files.</figcaption>
</figure>

!!! agent "Ask your agent"
    Using the oliviadb-operate skill, export the type listing I name to Parquet with the
    operator profile, then load the files into a staging server under a fresh job name.
    Report the record counts of both sides and say which masks are in the files. If a run is
    interrupted, run the same command again and don't delete the output directory.

A bulk file has two columns or members: `path`, the schema path of one record, and
`fields`, its fields as JSON. CSV has the header `path,fields`; Parquet has two required
UTF-8 columns of those names and is ZSTD compressed. The access profile of the operator's
principal needs `list` and `consistency ..., as_of allowed` to export, and `insert` with a
`txn scope cross max 256 records` to load. The API key needs the `admin` scope in
addition, plus `read` to export and `write` to load.

<!-- test: guide-bulk/shelf.olv -->
```text
schema shelf version 1
aggregate Book {
  key id: string(6)
  title: string(30)
  isbn: string(20)
  child Chapter [n: int32] { heading: string(30) }
}
profile ops for service "operator" {
  list Book scan
  get Book/{id}
  insert Book
  list Book/{id}/Chapter
  get Book/{id}/Chapter/{n}
  insert Book/{id}/Chapter
  consistency strong, as_of allowed
  txn scope cross max 256 records on (Book)
  mask Book.isbn partial(4)
}
```

The example starts an isolated server with a **synthetic** key, loads three books from an
NDJSON file, exports them to Parquet, and shows that loading that export under a new job
name fails because the books exist:

<!-- test: guide-bulk/01-bulk.sh -->
```sh
hash=$(printf '%s' guide-operator-only | openssl dgst -sha256 -r | cut -d' ' -f1)
cat > config.json <<EOF
{"listen":"127.0.0.1:0","native_socket":"bulk.sock","dir":"demo","schema":"shelf.olv",
 "api_keys":[{"sha256":"$hash","tenant":"test","principal":"operator","scopes": ["admin","read","write"]}]}
EOF
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 100); do [ -S bulk.sock ] && break; sleep 0.1; done
test -S bulk.sock
key() { printf '%s\n' guide-operator-only; }
cat > books.ndjson <<'DATA'
{"path":"Book/B00001","fields":{"title":"Dune","isbn":"9780441172719"}}
{"path":"Book/B00002","fields":{"title":"Emma","isbn":"9780141439587"}}
{"path":"Book/B00003","fields":{"title":"Ulysses","isbn":"9780199535675"}}
DATA
key | oliviadb bulk load --native-socket bulk.sock --job seed --format ndjson --in books.ndjson
key | oliviadb bulk export --native-socket bulk.sock --kind aggregate --path Book --format parquet --out out
grep -q '"complete": true' out/MANIFEST.json
grep -q '"records": 3' out/MANIFEST.json
key | oliviadb bulk export --native-socket bulk.sock --kind aggregate --path Book --format parquet --out out > again.json
grep -q 'complete as of version' again.json
printf '%s\n' '{"path":"Book/B00004","fields":{"title":"Kim","isbn":"9780140621655"}}' 'not json' > bad.ndjson
if key | oliviadb bulk load --native-socket bulk.sock --job bad --format ndjson --in bad.ndjson 2> bad.err; then exit 1; fi
grep -q 'line 2, column 2' bad.err
if key | oliviadb bulk load --native-socket bulk.sock --job again --format parquet --in out; then exit 1; fi
key | oliviadb bulk export --native-socket bulk.sock --kind aggregate --path Book --format ndjson --out out-json
grep -q '"isbn":"[*]*2719"' out-json/part-000000.ndjson
```

`--path` names one listing (`Book`, or `Customer/C1/Account` for the children of one parent). A `*` in the
place of a key (`Customer/*/Account`) exports that listing under every parent, in key order. `--tree` exports the
listing and every descendant of each record in it: `--path Customer --tree` is whole customers, each record followed
by its children, type by type. Both read at one version, page by page, and resume like a plain listing (the cursor is
the path of the last record). A `*` anywhere else (in a type name, or a path that ends in a key) is refused with 400.
`oliviadb export --tree` over HTTPS reads the same data as nested JSON.

`--format csv-table` writes tables for BI tools: a column `path` and one column per field (sorted), a row per record,
and one file per record type in each part (`part-000000.Chapter.csv`; the manifest lists each file with its `type`
and `columns`). Strings are as they are, numbers and booleans as JSON writes them, a missing field or null is an
empty cell, an array or an object is its JSON text. A field that no record of a part carries has no column in that
part's file. It is an export format: a `csv-table` export is not loaded back (the types would be lost); use `csv`,
`ndjson` or `parquet` for a round trip.

<!-- test: guide-bulk/02-tree.sh -->
```sh
key() { printf '%s\n' guide-operator-only; }
cat > chapters.ndjson <<'DATA'
{"path":"Book/B00001/Chapter/1","fields":{"heading":"Arrakis"}}
{"path":"Book/B00001/Chapter/2","fields":{"heading":"Muad'Dib"}}
{"path":"Book/B00002/Chapter/1","fields":{"heading":"Highbury"}}
DATA
key | oliviadb bulk load --native-socket bulk.sock --job chapters --format ndjson --in chapters.ndjson
key | oliviadb bulk export --native-socket bulk.sock --kind aggregate --path 'Book/*/Chapter' --format ndjson --out out-wild
grep -q '"records": 3' out-wild/MANIFEST.json
key | oliviadb bulk export --native-socket bulk.sock --kind aggregate --path Book --tree --format csv-table --out out-tree
grep -q '"records": 6' out-tree/MANIFEST.json
test "$(head -1 out-tree/part-000000.Chapter.csv)" = "path,heading"
grep -q '^Book/B00001/Chapter/2,Muad' out-tree/part-000000.Chapter.csv
if key | oliviadb bulk export --native-socket bulk.sock --kind aggregate --path 'Book/*' --format ndjson --out out-bad; then exit 1; fi
```

Each command prints one JSON report with the record count and the time it took. Run an
export command again with the same `--out` and it resumes: the manifest holds the finished
parts, the snapshot version and the cursor. On a finished export it reports `fetched_now: 0` and a
`note`: the export is complete as of that version, and a new snapshot needs a new directory. A bad
row of an NDJSON file stops a load with the line of the file.

| Switch | What it does |
|---|---|
| `--native-socket FILE` | The local native Unix socket of `oliviadb-server`. The API key comes from standard input. |
| `--kind aggregate\|dli` | What `--path` (export) or `--in` (load) names. On load, defaults to `dli` for `--format ims-unload` and `aggregate` otherwise. |
| `--path LISTING\|DBD` | Export: a type listing (`Book`, `Customer/C1/Order`, `PARTDB/PART`), or for `kind=dli` a whole database (`PARTDB`) in hierarchic pre-order. |
| `--format ndjson\|csv\|csv-table\|parquet\|ims-unload` | The file format. `ims-unload` uses OliviaDB's portable segment unload format (`spec/unload-format.md`) and requires `--kind dli` and `--dbd FILE`. |
| `--tree` | Export, `--kind aggregate`: also every descendant of each record of the listing. |
| `--dbd FILE` | DBDGEN source file whose `FIELD` layouts map between `ims-unload` segment bytes and bulk records (used with `--format ims-unload` and `bulk convert`). |
| `--runtime ebcdic\|ascii-be\|ascii-le` | Character set and binary byte order for `--format ims-unload` and `bulk convert` (default `ebcdic`). |
| `--high-values refuse\|keep\|keep:SEGMENT.FIELD,...` | `bulk convert` writing `ims-unload`, and `bulk load --format ims-unload`: whether a character field that is X'FF' throughout keeps its bytes when the character set changes (default `refuse`). See [converting the representation](mainframe/data.md#3-convert-the-representation-ascii-programs-only). |
| `--out DIR\|FILE` | Export: the directory for `part-NNNNNN` files and `MANIFEST.json` (must be new, or hold the export being continued). Convert: the output file, replaced only when the conversion succeeded: it is written beside it and renamed, so a failed one leaves no file, or the old one. |
| `--as-of VERSION` | Export: assert the snapshot version of a continued export. |
| `--part-records N` | Export: records per file (default 4096). A crash loses at most one part. For `ims-unload`, cuts fall on level-1 root boundaries so every `.unl` part is standalone. |
| `--job NAME` | Load: names the checkpoint. One name, one input. |
| `--in FILE\|DIR` | Load: a file, or the directory of an export, checked against its manifest. Convert: the input file. |
| `--from`, `--to` | Convert (`oliviadb bulk convert`): `ims-unload` to `ndjson`, or `ndjson` to `ims-unload`. |

The files hold database data in clear text (masked as the profile or view PSB masks it), so
keep them under the same policy as a backup. An export is not a backup: use `oliviadb backup`
for a copy that restores exactly and `oliviadb pitr` for a point in time. A key part that the
profile hides or masks makes the export refuse, because the path would not load back. A load
stops at the first batch the server refuses and says why; nothing of that batch is stored. For
offline DL/I loads without a running server, continue to use `oliviadb load`.

### DL/I databases and `ims-unload` { #bulk-dli-ims-unload }

For served DL/I databases (`--kind dli`), `--format ims-unload` layers OliviaDB's portable
segment unload format (`spec/unload-format.md`: `HDBUNL01` written; `HDBUNL01` and `HDBUNL02`
read, with `HDBUNL02` layout digests verified) on top of the bulk routes using the `FIELD`
layouts of `--dbd`. Every `.unl` part starts at a level-1 root segment and ends with `0x00`,
so a part exported by `oliviadb bulk export` can be loaded back either through `oliviadb bulk
load` or through `oliviadb_import` / `System::import_database`, and converted offline with
`oliviadb bulk convert`.

Rights and masks come from the operator's view PSB:

* **Export** requires a view PSB with read `PROCOPT` (`G`, `O`, `P` or `A`) on the exported
  segments, unmasked and unhidden sequence keys (403 otherwise), and applies `SENSEG`,
  `SENFLD`, `MASK` and `ROWS`. Passing `--path DBD` exports the whole database in hierarchic
  pre-order with twin ordinals (`~01`, `~02`, ...).
* **Load** requires `admin` + `write` on the key, `PROCOPT` `I` or `A` on each inserted
  segment, full segment visibility (no `SENFLD` or `PROCOPT=K` hiding fields and no `MASK` on
  any field of the segment), and `ROWS` predicates satisfied by the record and its lineage
  (403 otherwise). Missing parents, existing segments or out-of-order twins fail the batch
  with 409 and leave the checkpoint untouched.
* **Masked values in `ims-unload`:** character (`TYPE=C`) masks that fit within the DBD
  field width (such as `HOW=(PARTIAL,2)` on a 12-byte description) are written as masked
  characters; masked numeric/hex fields or masked strings wider than the field are refused
  naming the segment and field rather than truncated or filled with zeros.
* **Open points (formats not in core):** proprietary source-system binary unload layouts
  (HD Reorganization Unload, HISAM/SHISAM data sets and DEDB DBT unloads) are not documented
  in core `docs/` or `spec/` and are not read or written by `--format ims-unload`; use
  OliviaDB Enterprise `oliviadb-migrate load --format` for those files (see "Reference: IMS
  unloads" below). Variable-length segments require a 2-byte `TYPE=H` length field at
  `START=1` when encoding from bulk JSON fields.

!!! agent "Ask your agent"
    Using the oliviadb-operate skill, export the DL/I database I name with `--kind dli` and
    `--format ims-unload --dbd FILE`, verify every part in `MANIFEST.json`, and load it into
    a staging server under a fresh `--job` name. Report segment counts, whether any fields are
    masked, and re-run the same command without deleting `--out` if interrupted.

<!-- test: guide-bulk-ims/lib/PARTDB.dbd -->
```text
         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=24
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         FIELD NAME=PRICE,BYTES=4,START=21,TYPE=P
         SEGM  NAME=NOTE,PARENT=PART,BYTES=10
         FIELD NAME=TEXT,BYTES=10,START=1,TYPE=C
         DBDGEN
         FINISH
         END
```

<!-- test: guide-bulk-ims/ops.psb -->
```text
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=NOTE,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=OPSVIEW
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
```

<!-- test: guide-bulk-ims/01-bulk-ims.sh -->
```sh
hash=$(printf '%s' guide-dli-operator | openssl dgst -sha256 -r | cut -d' ' -f1)
cat > config.json <<EOF
{"listen":"127.0.0.1:0","native_socket":"dli-bulk.sock","dir":"demo",
 "dli":{"store":"dli/system","library":"lib","runtime":"ebcdic","views":{"test":{"operator":"ops.psb"}}},
 "api_keys":[{"sha256":"$hash","tenant":"test","principal":"operator","scopes": ["admin","read","write"]}]}
EOF
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 100); do [ -S dli-bulk.sock ] && break; sleep 0.1; done
test -S dli-bulk.sock
key() { printf '%s\n' guide-dli-operator; }
cat > parts.ndjson <<'DATA'
{"path":"PARTDB/PART/P001","fields":{"PARTNO":"P001","DESC":"WIDGET","PRICE":"1250"}}
{"path":"PARTDB/PART/P001/NOTE/~01","fields":{"TEXT":"FIRST"}}
{"path":"PARTDB/PART/P001/NOTE/~02","fields":{"TEXT":"SECOND"}}
{"path":"PARTDB/PART/P002","fields":{"PARTNO":"P002","DESC":"GADGET","PRICE":"990"}}
DATA
key | oliviadb bulk load --native-socket dli-bulk.sock --kind dli --job seed --format ndjson --in parts.ndjson
key | oliviadb bulk export --native-socket dli-bulk.sock --kind dli --path PARTDB --format ims-unload --dbd lib/PARTDB.dbd --part-records 2 --out unl-out
grep -q '"complete": true' unl-out/MANIFEST.json
grep -q '"format": "ims-unload"' unl-out/MANIFEST.json
grep -q '"records": 4' unl-out/MANIFEST.json
test -f unl-out/part-000000.unl && test -f unl-out/part-000001.unl
oliviadb bulk convert --dbd lib/PARTDB.dbd --from ims-unload --to ndjson --in unl-out/part-000000.unl --out part0.ndjson
grep -q 'PARTDB/PART/P001/NOTE/~02' part0.ndjson
if key | oliviadb bulk load --native-socket dli-bulk.sock --job again --format ims-unload --dbd lib/PARTDB.dbd --in unl-out; then exit 1; fi
```

**Sizing a rehearsal.** A local release build on an M3 Max loaded 40,000 aggregate records of about 285 bytes (11.4 MB of JSON) in batches
of 256 in 1.6 s (7.1 MB/s, 140 s/GB: each batch is one durable commit) and exported them in pages of
256 in 0.31 s (36.5 MB/s, 27 s/GB), on one native connection without file formats. Reproduce with
`cargo test --release -p oliviadb-server --test bulk bulk_throughput -- --ignored --nocapture`.

For DL/I hierarchies (40,000 segments: 10,000 roots each with 1 keyed child and 2 unkeyed twins,
3.66 MB NDJSON / 1.02 MB `HDBUNL01`), the same local release build measured:

* `ndjson` to `ims-unload`: 88.4 MB/s of NDJSON (24.6 MB/s of `HDBUNL01`) in 0.041 s;
* `ims-unload` to `ndjson`: 96.1 MB/s of NDJSON (26.8 MB/s of `HDBUNL01`) in 0.038 s;
* whole-database DL/I bulk export (pages of 256): 21.7 MB/s (46.0 s/GB) in 0.17 s;
* DL/I bulk load into a mapped store (batches of 256, 2PC commit per batch between system catalog and mapped store): 0.5 MB/s (1,937 s/GB) in 7.09 s;
* DL/I bulk load of a long twin chain under one parent (1 root + 4,000 unkeyed twins, 0.296 MB NDJSON, batches of 256 into a mapped store): before carrying the last twin position per parent (quadratic rescan): 0.11–0.13 MB/s (2.23–2.61 s); after (linear, one initial scan per parent): 0.56–0.61 MB/s (0.49–0.53 s), limited by the 16 2PC batch commits.

These are rates from sub-GB local samples, not guarantees. Reproduce the DL/I measurements with
`cargo test --release -p oliviadb-server --test dli_bulk dli_bulk_throughput -- --ignored --nocapture`
and `cargo test --release -p oliviadb-server --test dli_bulk dli_bulk_long_twin_chain_throughput -- --ignored --nocapture`.
Rates depend on record size, masks, store mapping and transaction limits, so measure with your own data.

For remote use over HTTP or HTTPS with ordinary profile keys (no `admin` scope, no
`txn scope cross` and no local Unix socket), use `oliviadb export` and `oliviadb import`:

```sh
export OLIVIADB_KEY=...   # or --key-file FILE
oliviadb export --server https://localhost:8443 --ca oliviadb-ca.pem --aggregate Customer --tree --out customers.ndjson
oliviadb import --server https://localhost:8443 --ca oliviadb-ca.pem --in customers.ndjson --mode put --parallel 8 --resume customers.resume
```

* `oliviadb export`, `oliviadb bulk convert` and `oliviadb layouts copybook` replace an `--out` file
  that exists only when the new one is whole, and warn that they did; give `--force` to say you mean
  it (0.8.0 will require it).
* `oliviadb export --server URL --aggregate TYPE [--tree] [--as-of VERSION] --out FILE [--force] [--key-file FILE] [--ca FILE] [--page N] [--concurrency N] [--json]`
  writes one aggregate per line in the HTTP API's JSON form (`--out -` writes NDJSON to standard
  output), pinned to a single snapshot version (`--as-of`, or the first page's version). Because
  export pins a snapshot, the caller's access profile must allow snapshot reads (`as_of allowed`,
  e.g. `consistency strong, as_of allowed`); otherwise the server refuses the export with `403`. With
  `--tree` each line carries the full visible subtree; trees cut by the server's 1,000-node tree
  budget are continued automatically at the same version. Grants, `rows` predicates and `mask`
  rules apply as for any API caller, so a masked field is exported masked: a file exported through
  a masking profile is not a backup, and importing it with `--mode put` would write the masked values.
* `oliviadb import --server URL --in FILE [--mode insert|put] [--parallel N] [--resume FILE] [--key-file FILE] [--ca FILE] [--json]`
  imports flat or `--tree` NDJSON lines, each line as its own aggregate-scoped transaction
  (`insert` refuses existing nodes with 409; `put` upserts where the profile grants `insert` and
  `update`). `--parallel N` (1 to 64) runs bounded concurrent workers. Refused lines (403, 409,
  422, malformed JSON) do not stop the rest of the file: every refusal is reported with its
  1-based line number, path, status and detail, and the command exits with code 3 if any line was
  refused. Passing `--resume FILE` checks the input's SHA-256 and mode, records each committed
  line number, and skips committed lines on re-run without marking refused lines done.

`oliviadb export` writes no end mark: `import` loads a file that was cut short as if it were whole and
exits 0. Compare the number `export` printed (`exported N records`) with the number `import` prints
(`imported N of N records`). Where the file is stored or moved before the load, use
`oliviadb bulk export` and load the directory with `bulk load --in DIR`: it checks every part against
`MANIFEST.json` (a missing, cut or changed part is refused). A single part file given to `--in` is not
checked.

**Limits and 429 / 503 back-off.** Remote bulk imports and exports are bounded by the server's
configured `http_limits` (`max_connections`, `max_requests_per_second`, `max_body_bytes` default
4 MiB, `max_blocking`), `native_limits` (for clients over the native protocol) and `txn_limits`
(`max_bytes` default 4 MiB per transaction; one aggregate tree counts as one record under
`txn scope aggregate`). Raise `--parallel` gradually while watching for `429` (rate limit) or
`503` (overloaded / draining) answers. Both `oliviadb export` and `oliviadb import` — and client
bulk loops — retry `429`, `502`, `503` and `504` with exponential back-off (starting at 200 ms,
doubling up to 30 s, and honoring any `Retry-After` header). Never retry `409` or `422`.

For remote admin batches over the bulk routes, call `ADMIN_BULK` natively, MCP `admin_bulk_export`,
`admin_bulk_load_status` and `admin_bulk_load_batch`, or HTTP `GET /v1/admin/bulk/export` and
`GET` / `POST /v1/admin/bulk/load`. A bulk admin page is at most 256 records or 512 KiB.

A DL/I bulk load (`kind=dli`) syncs the log after every batch. Each sync is the cost of the file
system's flush (about 6 ms for a full flush on macOS, less on a server's SSD), so a load of many
small batches is bound by it. A batch sent with `"sync": false` is committed and counted in the job's
`next` without the sync (the reply says `"durable": false`); send `sync` true on every Nth batch and
on the last to sync once per N. A crash loses the unsynced end of the log together with the
checkpoints in it, so after a restart read `next` again with `GET` and resume from it. Only a
database in the system store (no `dli.databases` entry for it) skips syncs; a database in a store
of its own is always synced. Measured on 40,000 segments in batches of 256 (`dli_bulk_sync_every_throughput`):
0.83 MB/s for a database in a store of its own, 3.7 MB/s in the system store with every batch synced,
and 10.1, 18.2 and 21.7 MB/s with one sync every 4, 16 and 64 batches.

## Count what the database holds

Use `oliviadb stats --native-socket FILE` to see how many records and bytes each node type and
each index of the native aggregates holds, how fast they grow, and what agent state, the
change journal and the layout registry use. The same numbers are gauges on `/metrics` and
in the OpenTelemetry meter, so a dashboard can chart them without scanning anything at
scrape time.

<figure markdown="span">
--8<-- "docs/assets/diagrams/typestats.svg"
<figcaption>One pass over a snapshot of the state tree feeds the report, the Prometheus gauges and the OpenTelemetry meter.</figcaption>
</figure>

!!! agent "Ask your agent"
    Using the oliviadb-operate skill, take a fresh sample of type statistics, list the five
    node types with the highest `growth_bytes_per_hour` and the five indexes that use the
    most bytes, and say which of them you could remove or change in the schema. Note the
    `scan_ms` of the sample and don't refresh more than once a minute.

The example loads two books, takes a sample and reads the counts:

<!-- test: guide-stats/shelf.olv -->
```text
schema shelf version 1
aggregate Book {
  key id: string(6)
  title: string(30)
}
profile ops for service "operator" {
  list Book scan
  insert Book
  txn scope cross max 16 records on (Book)
}
```

<!-- test: guide-stats/01-stats.sh -->
```sh
hash=$(printf '%s' guide-operator-only | openssl dgst -sha256 -r | cut -d' ' -f1)
cat > config.json <<EOF
{"listen":"127.0.0.1:0","native_socket":"stats.sock","dir":"demo","schema":"shelf.olv","type_stats_interval_secs":0,
 "api_keys":[{"sha256":"$hash","tenant":"test","principal":"operator","scopes": ["admin","write"]}]}
EOF
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 100); do [ -S stats.sock ] && break; sleep 0.1; done
test -S stats.sock
key() { printf '%s\n' guide-operator-only; }
cat > books.ndjson <<'DATA'
{"path":"Book/B00001","fields":{"title":"Dune"}}
{"path":"Book/B00002","fields":{"title":"Emma"}}
DATA
key | oliviadb bulk load --native-socket stats.sock --job seed --format ndjson --in books.ndjson
key | oliviadb stats --native-socket stats.sock --refresh --json > stats.json
grep -q '"type":"Book"' stats.json
grep -q '"records":2' stats.json
key | oliviadb stats --native-socket stats.sock > stats.txt
grep -q 'Node types' stats.txt
```

The default output is a table; `--json` prints the report the API returns. Without
`--refresh` the command shows the latest sample, and takes one only if there is none.

| Switch | What it does |
|---|---|
| `--native-socket FILE` | The local native Unix socket of `oliviadb-server`; the API key comes from standard input. |
| `--refresh` | Take a new sample with a pass over the state tree before answering. |
| `--json` | Print the report as JSON. |

**What the numbers are.** Counts and bytes are logical: the stored key and value sizes at one
snapshot, not file sizes, and they include every version a read can still see in that
snapshot only once. Growth is the change between the oldest and latest of the last 288
samples the server keeps in memory, so it restarts when the server does; with the default
5-minute interval that is 24 hours. Set `type_stats_interval_secs` (0 turns sampling off)
in the server configuration. A pass reads the whole state tree: its time, `scan_ms`, grows
with the data, so measure it before shortening the interval.

| Metric | Labels |
|---|---|
| `oliviadb_type_records`, `oliviadb_type_bytes` | `tenant`, `aggregate`, `type` |
| `oliviadb_index_entries`, `oliviadb_index_bytes` | `tenant`, `kind`, `name` |
| `oliviadb_system_bytes` | `class` |
| `oliviadb_type_stats_age_seconds` | none |

Chart growth with `deriv(oliviadb_type_bytes[1h])`. Alert when
`oliviadb_type_stats_age_seconds` is more than three intervals. For remote use,
call `GET /v1/admin/stats/types`, `ADMIN_STATS` with path `types`, or MCP `admin_type_stats`.
Statistics of DL/I stores come from `oliviadb stats --server`.

## Index advice

**When**: reads got slower as the data grew, or you want to know which indexes the schema
pays for in vain (every write to a type maintains each of its indexes, read or not).

The server counts, per query shape, how many records a read examined and how many it
returned, and per index how often a lookup read it. A shape is a node type and the *names*
of the fields a `where` (or a SQL equality) tested, never a value. From these counters
`GET /v1/admin/index-advice` and `oliviadb indexes advise` report three lists:

* **missing**: shapes that went over records to find few, most wasted work first (examined
  minus returned). Each has a ready-to-paste `index ... on ...` line when no index serves
  it. When an index already starts with the tested fields, the action is `use_lookup`: ask
  that index with `GET /v1/lookup/<index>` instead of a listing with `where`, which always
  examines the records of the type. Equalities come first in the suggested index, then the
  other tested fields; conditions under `or` or `not` are not counted, one index cannot serve them.
* **unused**: indexes no lookup (HTTP, native, MCP or SQL equality) read since the server
  started. A unique index is a constraint and is never listed.
* **redundant**: an index whose fields another index of the same type begins with; the longer
  one serves every lookup of the shorter.

!!! agent "Ask your agent"
    Using the oliviadb-operate skill, read the index advice after a representative day of
    traffic (not right after a restart: the counters start empty). For each `missing`
    entry, say which request it came from and whether `use_lookup` or a new index fits, then
    propose the `.olv` change, and run `oliviadb schema plan` on it before applying. Don't
    drop an `unused` index before you know the workload has run a full business cycle.

The example loads three customers, lists those in Paris with a `where`, and reads the advice:

<!-- test: guide-advice/shelf.olv -->
```text
schema shelf version 1
aggregate Customer {
  key id: string(6)
  name: string(20)
  city: string(20)
}
index customer_by_name on Customer(name)
profile ops for service "operator" {
  list Customer limit 50
  insert Customer
  lookup customer_by_name -> Customer
  txn scope cross max 16 records on (Customer)
}
```

<!-- test: guide-advice/01-advise.sh -->
```sh
hash=$(printf '%s' guide-operator-only | openssl dgst -sha256 -r | cut -d' ' -f1)
cat > config.json <<EOF
{"listen":"127.0.0.1:18431","native_socket":"advice.sock","dir":"demo","schema":"shelf.olv","type_stats_interval_secs":0,
 "api_keys":[{"sha256":"$hash","tenant":"test","principal":"operator","scopes": ["admin","read","write"]}]}
EOF
oliviadb-server --config config.json > server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 100); do [ -S advice.sock ] && break; sleep 0.1; done
test -S advice.sock
key() { printf '%s\n' guide-operator-only; }
cat > customers.ndjson <<'DATA'
{"path":"Customer/C00001","fields":{"name":"Ada","city":"Paris"}}
{"path":"Customer/C00002","fields":{"name":"Bob","city":"Rome"}}
{"path":"Customer/C00003","fields":{"name":"Cy","city":"Rome"}}
DATA
key | oliviadb bulk load --native-socket advice.sock --job seed --format ndjson --in customers.ndjson
curl -fsS -G -H "Authorization: Bearer $(key)" --data-urlencode 'where={"city":"Paris"}' \
  --data-urlencode 'limit=50' http://127.0.0.1:18431/v1/aggregates/Customer > /dev/null
key | oliviadb indexes advise --native-socket advice.sock --min-examined 1 --json > advice.json
grep -q 'index customer_by_city on Customer(city)' advice.json
key | oliviadb indexes advise --native-socket advice.sock --min-examined 1 > advice.txt
grep -q 'Unused indexes' advice.txt
```

The default output is a table; `--json` prints what the API returns. With the default
`--min-examined 100` a shape appears only once its reads have examined that many records.

| Switch | What it does |
|---|---|
| `--native-socket FILE` | The local native Unix socket of `oliviadb-server`; the API key (scope `admin`) comes from standard input. |
| `--min-examined N` | Leave out scanning shapes that examined fewer than N records in all (default 100). |
| `--json` | Print the report as JSON. |

**What the numbers are.** The counters live in the server's memory and start empty when it
starts, so `observed_ms` says how long they have been collecting; an index that looks unused
after an hour may be read once a month. At most 1024 shapes are kept: further new shapes are
counted in `shapes_dropped`. A SQL statement counts when its equalities name fields of one
node type; it is advised with calls only (`examined` is not known there). For remote use call
`GET /v1/admin/index-advice`, `ADMIN_STATS` with path `index-advice`, or MCP
`admin_index_advice`; all need the `admin` scope.

## Rotate keys and certificates

An `admin` key works for the whole server, whatever its tenant: it sees every tenant's names and record counts,
takes backup baselines and reloads the keys. Never give one to a tenant or an agent
([the list](identity-access.md#admin-keys)).

**When**: a key may have leaked, a person or service no longer needs access, a certificate
nears its expiry, or on your regular schedule.

**What a reload reads.** `SIGHUP` and `POST /v1/admin/reload` are the same reload: the API
keys, the TLS certificate of every listener, the users of the SQL listener (`sql.users`), and
the audit log is opened again. The route answers with the parts it read again
(`"reloaded": ["api_keys", "tls_certificate", "sql_users", "audit_log"]`). Keys, certificate
and users are checked first: when one does not load, all three stay as they were.

**API keys.** The server keeps the hashes of the keys in `api_keys` (never the keys: `oliviadb-server
--hash-key` makes the hash, and a key is compared by its hash, without stopping at the first
difference). A key is replaced by adding the new one beside the old, **reloading** (no restart),
moving the callers, then removing the old one and reloading again. Reload is `POST /v1/admin/reload`
with an operator key (scope `admin`) or `SIGHUP` to the server process
(`docker kill --signal=HUP NAME` in a container); both read `api_keys` of the configuration file,
and of its `identities_file` when it names one, again, and the users of the SQL listener
(`sql.users`):

<!-- test: guide-ops/06-rotate.sh -->
```sh
# A new key next to the old one; reload; move the callers; remove the old one; reload.
(umask 077; openssl rand -hex 24 > ops-key.new)
python3 - <<'EOF'
import json, subprocess
c = json.load(open("config.json"))
new = subprocess.run(["oliviadb-server", "--hash-key", "-"], input=open("ops-key.new").read(),
                     capture_output=True, text=True, check=True).stdout.strip()
c["api_keys"].append(dict(c["api_keys"][0], sha256=new))
json.dump(c, open("config.json", "w"), indent=1)
EOF
curl -fsS -o /dev/null -X POST -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/reload
curl -fsS -o /dev/null -w 'new key: %{http_code}\n' -H "Authorization: Bearer $(cat ops-key.new)" http://127.0.0.1:8080/v1/admin/stats
python3 - <<'EOF'
import json
c = json.load(open("config.json"))
c["api_keys"] = c["api_keys"][1:]
json.dump(c, open("config.json", "w"), indent=1)
EOF
curl -fsS -o /dev/null -X POST -H "Authorization: Bearer $(cat ops-key.new)" http://127.0.0.1:8080/v1/admin/reload
curl -sS -o /dev/null -w 'old key: %{http_code}\n' -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/stats
mv ops-key.new ops-key
```

```text
new key: 200
old key: 401
```

A reload reads the file and checks it first: a file that does not load (invalid JSON, two keys with
one `id`, an `expires` that is not a timestamp) is refused (`POST` answers 422; `SIGHUP` logs
`refused, the keys stay as they were`) and the keys, the certificate and the SQL users stay as they were, so a half-written file
never locks callers out. A key removed is refused from the next request on, on every protocol: a native or Redis
connection that authenticated with it before is answered 401 (native `P12`, Redis `NOAUTH`) and
closed, and its native change streams and HTTP event streams end with the same 401 (a final
`ERROR` frame, an `error` event); the check is repeated every quarter of a second. The same
holds for a key that reaches its `expires`, and for a token past its `exp` (plus the 60 s leeway) or
whose signing key left the key set. A session of the SQL listener keeps its identity until it
closes (restart the server to end those at once). Listeners, schema,
`dli`, `mcp_data` and the rest need a restart, and the reload names each section of the file that
changed since the start in `restart_needed` (also in its log line). A file with a `jwt` block and
no `api_keys` is an empty list of keys, not a file that does not load. A key sent wrongly is answered 401 after a growing pause
per address.

Each reload is one line of the audit log, `"protocol": "admin", "method": "RELOAD"`, with who
asked (`key`, the id of the operator's key; none for `SIGHUP`), `source`, and the ids of the
keys `added` and `removed`: a key without an `id` is named `sha256:` and 8 hex digits of its
stored digest. The audit log never holds key material.

**Expiry in the metrics.** `GET /metrics` (admin) has `oliviadb_api_key_expires_in_seconds{key="ID"}`
for each key with an `expires` (negative once it has expired), `oliviadb_api_keys` (keys in
force) and `oliviadb_api_key_reloads_total{result="ok|refused"}`. Alert before a key expires, for
example on `oliviadb_api_key_expires_in_seconds < 14 * 86400`. At start and at each reload the
server also warns on standard error, naming by `id` the keys that expire within 14 days or
already have.

**Lock order.** Memory takes its three locks in a fixed order (recall index, durable tree, session
tree). A call that would take one out of order is a bug that could deadlock; a debug build panics
there, a release build does not crash the thread (a panic under a lock would poison it for the
other calls) but counts it in `oliviadb_lock_order_breaches_total` and logs the first one on standard
error. The counter is 0 on a healthy node: alert on any increase and report it.

**A rotation that ends by itself.** Give each key an `id` and the old one an `expires`
(RFC 3339): `{"id": "2026-q3", "sha256": "…", "expires": "2026-12-31T00:00:00Z", …}` beside
`{"id": "2026-q4", "sha256": "…", …}`. Both work until the expiry, then the old one is
refused with 401 (`API key 2026-q3 expired`) without a restart; remove it at the next
restart. The audit log names the key by its `id` (`"key": "2026-q4"`), never by the key, so
you see which callers still use the old one. Ids are unique; an `expires` that is not a
timestamp stops the server from starting (spec `server-limits.md` 10). Generate keys with
`openssl rand -hex 24` or longer: the configuration holds only their SHA-256, which is safe
for random keys and not for words a person chose.

**JWT signing keys.** The issuer's key set is read from a file or fetched from its URL
(`jwt` in the configuration; one of the two):

| Setting | Meaning |
|---|---|
| `jwks_file` | a file read again when a second has passed since it was last read: writing a new key set into it rotates or revokes keys without a restart |
| `jwks_url` | the issuer's JWKS URL (RFC 7517), `https://` (`http://` only to a loopback address); fetched at start and then in the background |
| `jwks_refresh_s` (3600) | how often to fetch when the response says nothing about its freshness |
| `jwks_min_refresh_s` (30), `jwks_max_refresh_s` (86400) | the bounds of the interval the response's `Cache-Control: max-age` asks for (RFC 9111) |
| `jwks_max_stale_s` (86400) | how long the last good key set serves when fetches fail; after that every token is refused (401) until a fetch succeeds |
| `jwks_ca_file` | extra trusted certificate authorities for the issuer's HTTPS |

A token that names a `kid` the set does not hold makes the server fetch again at once (at most
once per `jwks_min_refresh_s`), so the issuer's rotation takes effect without a restart and long
before the cache lifetime runs out; that first token is refused, the next one is checked against
the new set. A failed fetch is logged and retried (after `jwks_min_refresh_s`, doubling); the
last good set keeps serving until `jwks_max_stale_s` after it was fetched, then the server fails
closed. While no set was ever fetched (the issuer was not reachable since the start), a token
is answered 503, retryable: it was not judged. A start does not fail for want of the issuer.
`oliviadb_jwks_fetches_total{result}`, `oliviadb_jwks_keys`, `oliviadb_jwks_age_seconds`
and `oliviadb_jwks_expired` (1 while tokens are refused for want of a set) are in `/metrics`: alert on
`oliviadb_jwks_expired == 1`. A reload (above) fetches at once.

<a id="revoking-jwks"></a>**Revoking with `jwks_url`.** An answer with no keys (`{"keys":[]}`) is not applied: it is logged
and counted as a failed fetch, and the last good set keeps serving for up to `jwks_max_stale_s`,
also across `POST /v1/admin/reload` and `SIGHUP`. To revoke a key, have the issuer publish a set
without it that still holds another key: it is applied at the next fetch, and a reload fetches at
once. To revoke every key, publish a set that holds only a new key, or restart the server: it then
has no earlier set and refuses every token (503) until the issuer answers with keys.

**TLS certificates** (`tls.cert`, `tls.key`; in the image `/data/tls`): read at start and again
on `SIGHUP` or `POST /v1/admin/reload`, with no restart. Put the new files in place (replace the key and the certificate
together), send `SIGHUP` (`docker kill --signal=HUP NAME` in a container) or call the route with
an operator key (where no signal can be sent, as in a Kubernetes pod), and look for
`TLS certificate reloaded` in the log; connections already open keep the old certificate,
new ones get the new one, on every listener of `oliviadb-server` that uses TLS (HTTP, native, Redis,
SQL). `oliviadb-ha-node` (the listeners for clients, not the certificates between the nodes) and
`oliviadb-agent-server` read theirs again in the same way. `oliviadb-sql-server` reads its certificate at
start only: restart it (do not send it `SIGHUP`, which ends it). A pair of files that does not
load, or whose key does not match the certificate, is logged as `TLS certificate NOT reloaded,
the old one stays` and the server keeps serving the old one. A new certificate that is not for a
name the one before was for is accepted, and `oliviadb-server` logs a warning that names it. Check with `openssl s_client
-connect HOST:8443` that the new certificate is served. A change of the file *paths* in the configuration still needs a restart. For HA nodes' mutual TLS certificates see [high availability](ha.md).

**The master key** (`master.key`) wraps every tenant's keys. It cannot be rotated in place
yet; protect it as you protect the data. `oliviadb backup --server-dir` copies it into every
backup, so a backup is as secret as the key ([what a backup gives its holder](#backup-is-a-secret)).

**A lost or damaged data key** (a file of `memory/keys`, or `master.key`) is reported by name by
the server at its start and by `GET /v1/admin/check`. The requests that need it are refused
(`the data key file <file> is missing` or `does not open under the master key`): a caller is told
no file name and no path, because the name of a key file says whose key it is. It is not an erasure: an erasure leaves a `.destroyed`
file beside the key's name and reads then answer without the erased data. Put the file back from
a backup of the data directory (`keys/`, `master.key`); nothing was changed in the meantime.

## Sockets and other accounts

The server's Unix sockets, `native_socket` and `dli.programs.unix`, are 0600 whatever the umask:
only the server's user connects. To let another account in (a tool that runs `reorg`, `bulk` or
`stats`, a DL/I batch program), name a group:

```json
{"native_socket": "/run/oliviadb/native.sock", "native_socket_group": 4200,
 "dli": {"store": "...", "library": "...", "programs": {"unix": "/run/oliviadb/dli.sock", "unix_group": 4200, "grants": {}}}}
```

The value is a numeric group id (`getent group NAME`). The socket is then 0660 and that group's.
The server's user must be a member of the group, else the server does not start. The account that
connects must be a member too and must be able to search the directories above the socket (for
example a directory of mode 0750 and the same group). A connection still authenticates with an API
key or a token.

## The audit log

**When**: someone asks who read or changed what, and as evidence for a review.

With `"audit_log": "FILE"` in the configuration (or `"stdout"`, for standard output; in the image
[`OLIVIADB_AUDIT_LOG`](docker.md#every-variable)) the server appends one JSON line per
request: the time (`ts_ms`), `protocol`, `tenant`, `principal`, `user` (see below), `auth` (how the
caller authenticated), `key` (the API key's `id`, when it has one), `method`, `path`, `status` and the caller's `traceparent`. Refused
requests are logged too, with `null` identity when the credential did not authenticate:

`user` is the `sub` of the caller's token when it differs from the principal, else `null`. The
principal of a token is `act.sub` when it has one, else `client_id`, else `azp`, else `sub`. So a
user who signs in through an application is logged as that application's `principal` with the
user's `user`; with an API key there is no `user` (unless a service sends the end user's token,
[on behalf of](network-api.md#on-behalf-of-an-end-user)). The field decides no access.

**Who can read it.** The server creates the log with mode 0600, whatever the umask. A log shipper
that runs as another account needs the file made before the server starts, for a group it is in (a
file that is there keeps its mode), or has to run as the server's user:

```sh
install -m 0640 -g loggers /dev/null audit.log
```

A rotation that renames the file brings a new 0600 file: rotate with `copytruncate`, or make the new
file the same way before the server opens it again.

**When the log cannot be written.** A line that fails to write or flush (a full disk, a closed
pipe), and a file that is gone (the path of `audit_log` no longer names the file the server has
open: it was deleted or renamed; compared at most once a second), is counted, never dropped silently: `audit.write_errors` and
`audit.failing` in `GET /v1/admin/stats`, `oliviadb_audit_write_errors_total` in `/metrics`, and one
`ERROR: the audit log cannot be written` line on standard error (at most one in ten seconds).
`"audit_fail"` in the configuration says what the server does meanwhile: `"open"` (the default)
serves on, so a full audit disk does not take the service down, and you alert on the counter;
`"closed"` refuses every request (HTTP 503 `audit-unavailable`, retryable; an error frame on the native protocol, `TRYAGAIN` on the Redis protocol, SQLSTATE 57P03 on the SQL projection) from the
moment a write failed until the log can be written again, for deployments where an unaudited request is worse than none.
`/metrics` and `GET /v1/admin/stats` stay readable. While closed, one request a second
writes a probe line (`"protocol": "audit"`, `"method": "PROBE"`) to see whether the log works again. The request
whose line failed was already served, and its line is lost. `"audit_fail": "closed"` needs `audit_log`.
Under `"closed"`, `GET /readyz` is 503 (`audit-unavailable`, retryable) from the first failed write until the log can
be written again, so a load balancer takes the node out; it probes the log like a request does. Each entry is
written with one `write` call; when a write fails, the next entry starts on a new line, so a line cut by a full
volume stays one unparsable fragment and is not glued to the entry after it.

**Rotating the log.** With `oliviadb-server`, rename the file and then send `SIGHUP`, which opens
the path of `audit_log` again. A logrotate entry:

```text
/var/audit/audit.log {
    daily
    rotate 90
    compress
    delaycompress
    postrotate
        pidof oliviadb-server | xargs -r kill -HUP
    endscript
}
```

No record is lost between the rename and the signal: each is written to the renamed file
(`delaycompress` leaves that file alone until the next rotation). From about a second after the
rename those writes also count as failures (`audit.write_errors`), and under
`"audit_fail": "closed"` requests are refused until the signal, so send it from the rotation itself.
The other way is logrotate's `copytruncate`, which needs no signal; logrotate's manual says that
some lines may be lost between its copy and its truncation. Windows has no `SIGHUP`: use
`copytruncate`, or restart the server. A pipe, a device or `/dev/stdout` as `audit_log` is not
watched.

The Enterprise processes (`oliviadb-ha-node`, `oliviadb-agent-server`) do not open the audit log
again: rotate their logs with `copytruncate`. `SIGHUP` does not end them.

| `protocol` | What a line is |
|---|---|
| `http` | an HTTP request: `method` and `path` as sent |
| `mcp` | a `POST /mcp` request: an `mcp` array with, per JSON-RPC message, the `rpc` method, the `tool` of a `tools/call` and the arguments that name data (`path`, `paths`, `index`, `namespace`, `namespace_prefix`, `aggregate`), and how the message ended: `"isError": true` when a tool answered with a tool error (a refusal, a replayed or foreign confirmation), `"error": CODE` for a JSON-RPC error, neither for a call that worked (the HTTP `status` is 200 for all of them). Values are never logged |
| `native` | a request of the native binary protocol: its `method` and `path` as the HTTP routes name them; also the event lines of the native aggregate API (`event` `txn`, `proposal.submit`, `proposal.approve`, ...) when the request came over the native protocol (the same events of a request that came over HTTP, `POST /v1/proposals` for one, say `http`) |
| `http` (event `memory.view`) | the operator's view of an agent's memory: who, whom, the tool, `teams` and `teams_from`, `rows` (the rows of the answer) |
| `admin` | a reload of the API keys (`method` `RELOAD`, `path` `api_keys`): `source` (`SIGHUP` or the route), `added` and `removed` as key ids, status 200, or 422 with the `error` when the file did not load |
| `resp`, `dli` | a command of the Redis-protocol facade, a call of the DL/I server |
| `sql` | a login of the SQL projection (`method` `SQL LOGIN`, `path` the user asked for, `sqlstate` `28P01` and status 401 when it failed, with the `peer` address) and each statement (`method` `SQL SELECT`, `INSERT`, ..., `path` the tables it names, `tables`, `sqlstate` `ok` or the error's, `sql_user`). The statement text and its parameters are not logged: they can hold personal data |

A request refused for its key (401) carries `key`: the `id` of an API key of this server that
has expired, or `sha256:` and 8 hex digits of the hash of an unknown key (never the key), so
the observation operations.md suggests during a rotation, who still uses the old key, can be
made from the log.

**Erased subjects in the log.** Erasing a data subject destroys its key and its data, not
the text of what was written about it earlier: the aggregate key of a request (`path`
`Customer/C1`), a tool's `path` or `namespace`, an SQL table's name and the key of the
`delete ... erased: true` event of the change stream stay as they were written. When the key
of an aggregate is an e-mail address or a document number, it stays readable in the audit log
and in the change stream's history until you rotate or delete those files; choose keys that
are not personal data (an opaque id), or ship the log to a store with the retention your
erasure promise allows.

<!-- test: guide-ops/07-audit.sh -->
```sh
tail -n 1 audit.log
```

```text
{"auth":null,"key":null,"method":"GET","path":"/v1/admin/stats","principal":null,"protocol":"http","status":401,"tenant":null,"traceparent":null,"ts_ms":1796404239674,"user":null}
```

Transactions that write several records add a line of their own, and profiles in observe
mode a line per call they would have refused. An operator's look at another principal's memory
(`/v1/admin/memory/view/...`, profile `memory_audit`; [agent memory](agent-memory.md#looking-at-an-agents-memory-operators))
adds a line `"event": "memory.view"` per access, with `observed`, `tool`, `teams`, `status` and `rows`. Ship the file to your log system and rotate it
with its tools (`copytruncate`: the server keeps the file open).

## A damaged file

**When**: the start, the server's log or `GET /v1/admin/check` names a table
(`table N slot ...: ... (file durable/t-....sst)`), a data key file (`keys/...`) or `master.key`;
a request that meets the fault is answered without the file's name.

1. A table: the node has stopped writing (below). Stop the server, run `oliviadb check` and
   restore from a backup.
2. A data key file: put it back from a backup of the data directory (`keys/`). Until then the
   records it protects show `[unreadable: ...]` in listings and searches of agent memory, and reads
   of one record, of agent state and of native aggregates that reach them fail. Nothing was
   changed, and no new key is made in its place.
3. `master.key`: put it back from a backup of the data directory or from where you keep it.

After a key file could not be read (permissions, an I/O error) when the server started, restart the
server once it can be read again, so that the person's name is shown again in agent memory;
repaired in 0.7.0.

### One record of an aggregate with a lost key

The key of one subject's record is the file the message names (`keys/<hex>`). Until it is back,
what needs it answers 503 with `retryable: false`, naming the file: reading or writing the record
or a child of it, and any listing, SQL scan or search of its aggregate whose key range reaches it.
The same holds for a write of agent memory or agent state that needs a lost or damaged key. The
server names missing and damaged keys at its start (the first 20, and how many more), and
`/v1/admin/check` lists them; finding them costs one lookup for each thread and for each record of
a subject aggregate, so a start of a large store takes longer by that. `oliviadb check` of a stopped
server does not have the schema, and does not list the keys of native records that are missing.
Other records read and write as before. This is known
behaviour: such a listing does not answer with the rest.

* **Find the record.** The file name is the hex form of `n:<tenant>:<aggregate>:<key>`:
  `echo <hex> | xxd -r -p`. A very long key has a hashed name (`#...`), which does not say which.
* **Read around it** while the file is being fetched: `?to=<the key before it>` for what sorts
  before, `?after=<its key>` for what sorts after.
* **Put the key back** from a backup: copy its `keys/<hex>` into `memory/keys` of the data directory
  (mode 0600). No restart is needed, and nothing has to be restored besides this one file.
* **Give the record up.** Erase its subject (`POST /v1/admin/aggregates/erase`, confirmed by a
  second operator): the erasure does not need the key. It is an erasure like any other; a backup of
  the keys taken earlier still holds this key until that backup is destroyed.

## Write freeze: what to do

**When**: writes are refused with a message naming a freeze, `/v1/admin/stats` shows
`"frozen": true`, or the DL/I server printed a freeze line. The node stopped writing after
an I/O error or a checksum failure, so nothing more is written to a disk that lost data;
reads go on.

1. Read the cause. `GET /healthz` (`"status":"frozen"`) says why (disk full, a failed write or
   sync, a checksum failure) and which store (memory, aggregates and state, DL/I), without a path,
   because it takes no key. The path, the failed operation and the error are on the server's
   standard error, in `GET /v1/admin/check` and in `/v1/admin/stats` (`frozen` per tree) or `oliviadb status --server ADDR`
   for the DL/I server. `/readyz` answers 503 while frozen, so a load balancer that checks it
   stops sending write traffic; `GET /v1/admin/check` reports a `frozen` warning.
2. Fix the disk (space, the device, the file system). Clearing needs room of its own: a copy of
   the logs that are replayed, up to the memtable budget (about 4 MiB for a small DL/I store); the
   refusal names the bytes.
3. Check the storage (above). Clean: restart the server (the freeze is not kept across a
   restart), or for the DL/I server `oliviadb unfreeze --server unix:SOCKET`
   ([who may](#dli-server-operator)). Not clean: restore.

**What callers see.** Every write, the one that met the error included, answers 503
`retryable` (agent memory, native aggregates, native protocol `ERROR 503`): it was not applied,
and the caller sends it again after the freeze is cleared or on another node. A write whose log
sync failed after it was logged answers 504 `outcome-unknown`: read before sending it again.
`oliviadb-server` has no unfreeze command (`oliviadb unfreeze` talks to the DL/I server only
and says so): restart it after fixing the cause.

**A full disk under the key directory (not a freeze).** A write that needs a new data key (the
first write of a thread or subject) creates a file in `keys/`. When that fails (a full disk), only
such writes fail: they answer 503 `retryable` with a text that says the disk is full and names
no path; writes to threads that already have their key go on. The server writes one line to
standard error with the file and the cause, at most once a minute. While the directory does not
take a write, `GET /healthz` says `"status":"frozen"` with the detail "writes that need a new
data key fail", `/readyz` answers 503, `oliviadb_storage_frozen` is 1 and `GET /v1/admin/check`
has a `key-write-failing` warning with the file and the cause. Unlike a freeze this ends without a restart: the
server tries the directory again every five seconds while it is held (one small file, written
and removed), and the first write that works ends it too. Free space; a load balancer that
checks `/readyz` sends traffic again by itself.

Details: "Reference: write freeze" below.

## Upgrade a version

**When**: a new release. Read its notes ([release notes](release-notes.md)) first.

1. Back up (above).
2. Stop the server, replace the binaries (or the image), start it.
3. Check: `/readyz`, `GET /v1/admin/check`, and one read your applications depend on.

Table compression (`compression` in the configuration, or `OLIVIADB_TABLE_COMPRESSION`) is a one-way
step for older releases: 0.6.0 cannot open a store that holds a compressed table
([rolling back](upgrade-0.6.md#rolling-back-from-061-with-lz4-tables)).

Releases keep the network API (`/v1/`) and the C ABI compatible
([compatibility](spec/COMPATIBILITY.md)). When a release needs a step of its own, the
server refuses to start and names it: for example a recall index built by an older release,
or built with another embedder, is refused naming `oliviadb-server memory-index build` or
`memory-index reindex --config FILE` (run with the server stopped).

**If it fails, restore the backup you took in step 1** (`oliviadb restore --server-dir NEWDIR`)
and start the previous binaries on that copy. Do not start the previous binaries on the
directory the new version has run on: a version can write data an older one reads wrongly
without noticing. (Version 0.3 on a directory written by 0.4 with a multi-valued attribute
closed one of its values.)

The memory directory therefore carries a format mark, `memory/FORMAT`: the format level, the
version that wrote it and the optional features its data uses (`multi-valued attributes` once
a tenant declared an attribute `many`; `alias links and derived_from` from the first fact written
under an alias of an entity, or the first episode or state document with `derived_from`). A version that does not know the level or a feature
refuses to start on the directory and names the version to use:

```text
data/memory was written by 0.5.5 (format 3); this is 0.5.0 (format 2) and does not know that
format: start 0.5.5 or a newer version, or restore the backup taken before the upgrade
```

From 0.5.0 the level is 2: a version that opens a directory written at a lower level (or by
another version) rewrites the mark with its own level and name, keeping the features, so the
mark always names the version that ran on the directory last. 0.5.0 may write optional fields'
layouts in aggregates, which an earlier build misreads; a build whose level is lower than the
directory's refuses it at start, names the version that wrote it, and `oliviadb check
--server-dir` reports it.

0.4.0 and earlier wrote no mark and cannot refuse. So the server does not raise the level of a
directory without a mark (or below level 2) by starting on it: it refuses and names the commands.
`oliviadb upgrade --server-dir DIR --backup BACKUPDIR` takes a backup and raises the level offline;
a start with `--upgrade-format` (`"upgrade_format": true`) does the same at that start, and refuses
to start when the backup cannot be made: [Upgrading to 0.5.0](upgrade-0.5.md).

The mark is a file of one node. Each feature is also a record in the trees that hold such data, so
a copy of the trees brings it along: a standby writes its own mark before it applies or
acknowledges the first such record, and opening a directory adds the features its trees hold.
A 0.6 standby does not know these records: use aliases and `derived_from` only once both nodes of
a pair run 0.7, and do not start 0.6 on a node of such a pair again.

The mark is part of a server backup and of its restore. For a rollback to 0.4.0 or earlier the
pre-upgrade backup is the only protection.

## DL/I stores

DL/I databases live in stores of their own, opened by one process at a time: a DL/I batch
program, `oliviadb-server` (its `dli` section) or the DL/I server `oliviadb serve`. The
`oliviadb` command works on them:

| Task | Command | Details |
|---|---|---|
| remove what a path insert of 0.6.10 or earlier misplaced | `oliviadb check --store DIR --lib DIR --remove-bad-paths (--dry-run \| --out FILE)` (offline) | [runbook](runbooks/incidents.md#a-dli-database-damaged-by-a-path-insert) |
| check a store | `oliviadb check --store DIR --lib DIR [--online] [--ascii]` | "Reference: integrity check" below; a run is on [the DL/I start page](dli-quickstart.md#5-read-the-results-and-check-the-store) |
| back up and restore | `oliviadb backup --server-dir DIR --out DIR` (a server), `--store DIR [--map DBD=DIR]...` (stores); `oliviadb restore` | "Reference: backup and restore" below |
| extract and load | `oliviadb extract ... --out FILE`, `oliviadb load ... --in FILE` | [the DL/I start page](dli-quickstart.md#6-extract-and-load) |
| load an IMS unload | `oliviadb-migrate load --format hd ...` (Enterprise) | "Reference: IMS unloads" below |
| DL/I call statistics | `oliviadb stats --server ADDR [--json]`, with `--reset` [by the operator](#dli-server-operator) | "Reference: statistics" below |

`--online` reads a copy beside the store's opener; without it the store must be free. Exit
codes: 0 done (check: clean), 1 the command failed or found warnings (`status`: frozen), 2 wrong
usage, 3 refused or errors found (also a `--store` that is missing or holds no store).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write scripts/backup.sh for our OliviaDB server in
    /srv/oliviadb: oliviadb backup --server-dir into a dated directory on /backup, keeping
    30 days, followed each time by oliviadb restore --backup DIR --verify-only. Then test it: restore last night's backup
    into a scratch directory, start a server on it on another port, and run GET
    /v1/admin/check against it.
    ```

## Reference: the `oliviadb` command

The `oliviadb` command (crate `open/crates/oliviadb-ops`, Apache-2.0) holds the utilities a
DBA needs on the first day: an online integrity check, online backup and restore, a text
extract and load, and the DL/I server with its statistics and write-freeze commands. The
engine parts (table scrub, write freeze) are in the open `oliviadb-core`.

```text
oliviadb check   --store DIR [--map DBD=DIR]... --lib DIR... [--at VERSION] [--online] [--json] [--ascii]
oliviadb check   --server-dir DIR [--online] [--json]
oliviadb backup  --store DIR [--map DBD=DIR]... --out DIR [--link] [--json]
oliviadb backup  --server-dir DIR --out DIR [--link] [--json]
oliviadb restore --backup DIR --store DIR [--map DBD=DIR]... [--at VERSION] [--lib DIR... [--ascii]]
oliviadb restore --backup DIR --server-dir NEWDIR [--at VERSION] [--accept-incomplete]
oliviadb restore --backup DIR --verify-only
oliviadb pitr    begin|archive|restore|verify|end (see Recover to a point in time)
oliviadb reorg   --native-socket FILE [--status [--id ID]]
oliviadb bulk    export|load|convert --native-socket FILE ... (see Export and load data in bulk)
oliviadb export  --server URL --aggregate TYPE [--tree] [--as-of VERSION] --out FILE [--force] [--key-file FILE] [--ca FILE] [--page N] [--concurrency N] [--json]
oliviadb import  --server URL --in FILE [--mode insert|put] [--parallel N] [--resume FILE] [--key-file FILE] [--ca FILE] [--json]
oliviadb stats   --native-socket FILE [--refresh] [--json]
oliviadb extract --store DIR [--map DBD=DIR]... --lib DIR... --dbd NAME [--at VERSION] [--online] [--out FILE]
oliviadb load    --store DIR [--map DBD=DIR]... --lib DIR... [--in FILE] [--ascii] [--replace [--allow-empty]]
            [--format text|F --dbd NAME [--lrecl N] [--overflow FILE --overflow-lrecl N]]
oliviadb apply   --store DIR [--map DBD=DIR]... --lib DIR... --in FILE [--format ims-changes] [--after SOURCE_TIME] [--ascii]
oliviadb serve   --store DIR [--map DBD=DIR]... --lib DIR... [--listen ADDR] [--local SOCKET [--local-allow-uid UID]... [--local-group GID]] [--ascii] [--lock-wait MS]
            [--allow-remote-unauthenticated] [--max-connections N] [--tcp-admin] [--pitr-dir DIR]
            [--schema FILE [--environment production|staging] [--audit FILE]]
oliviadb stats   --server ADDR|unix:SOCKET [--json] [--reset]
oliviadb status  --server ADDR|unix:SOCKET
oliviadb unfreeze --server unix:SOCKET
oliviadb schema  check FILE... | fmt FILE [--write] | json FILE
oliviadb schema  export --lib DIR... [--name NAME] [--json]
oliviadb schema  plan FILE --against STORE|FILE [--lib DIR...] [--json]
oliviadb schema  apply FILE --store DIR [--lib DIR...]
oliviadb codegen FILE --lang rust|ts|python|java|openapi --out DIR [--profile NAME] [--api 1|2] [--package NAME]
oliviadb profile check FILE [--profile NAME]
oliviadb layouts list|show ID|copybook ID --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--json] [--out FILE|-]
oliviadb layouts copybook --from FILE|- [--out FILE|-] [--force]
```

Without `--lib`, `restore` puts the files back and reads no DL/I data; for a store that holds
DL/I databases it says so (`DL/I databases not checked: give --lib`) and still exits 0.

`oliviadb --version` (or `-V`) prints `oliviadb X.Y.Z (commit ID, release build)` and exits 0;
`oliviadb-server --version` (or `-V`) and the other programs print the same after their name. The
version is the second word. `ID` is twelve characters of the commit built, with `-dirty` for a
changed checkout, or `unknown` for a build that could not tell (an image build is told with
`--build-arg OLIVIADB_REVISION`). The servers write the same line when they start, and
`GET /v1/capabilities` gives it under `server`.

`oliviadb --help` (or `-h`) prints the complete usage with exit code 0; `oliviadb COMMAND
--help` (for example `oliviadb backup --help`) prints the lines of that command, a line for
each flag they use, and the exit codes.

`oliviadb dli COMMAND ...` is `oliviadb COMMAND ...` for `serve`, `status`, `stats`, `unfreeze`,
`check`, `load`, `extract`, `apply`, `backup` and `restore`: the commands of the DL/I system and
its server, whose `--server ADDR` is the address of `oliviadb serve`, not the URL of
`oliviadb-server` that `export`, `import` and `migrate` take. `oliviadb schema client` is
`oliviadb codegen` with `--profile` required.

`--store` is a DL/I system's directory, `--map` a database kept in a store of its own (as
`System::map_database`), `--lib` a directory of DBDGEN and PSBGEN sources (`*.dbd`,
`*.psb`; DBDs are not kept in the store). `--ascii` selects ASCII data (NULLVAL characters,
the server's call encoding); EBCDIC is the default.

**One opener per store.** A store has one opener at a time, across processes (the store lock,
`spec/storage-format.md`, "Store lock": an advisory lock on the store's `LOCK` file, which
holds the opener's process id). A command, a DL/I program, `oliviadb serve` or
`oliviadb-server` (its `dli` section) that finds a store held fails at once with `store DIR is
open in process PID`; it does not wait. The lock goes with its process, a killed one too, so
a crash leaves no lock to clear. `check`, `extract` and `backup` with `--online` read a copy
and run beside the store's opener; without `--online` they need the store free.

Exit codes (one table across all OliviaDB binaries):
{: #exit-codes }

| Code | Meaning |
|---|---|
| `0` | Done (`check`: clean, or information only) |
| `1` | Failure (I/O, server unreachable, runtime error, `check` found warnings, `status` found the node write-frozen) |
| `2` | Wrong usage or unknown name on the command line (unknown command, flag or `--profile` name, missing argument, an option that takes one value given twice) |
| `3` | Refused: a path given on the command line is missing or holds no store, backup, baseline or log where the command needs one (nothing is created), or a check refuses (`schema`/`profile check` error, breaking plan or `--fail-on-lost-access`, `schema export`/`import-ddl` refusal, `load` or `import` refused by the data, `check` found errors, `restore`/`pitr verify` difference, `dev` refused in production) |
| `4` | `migrate` stopped at a schema/data step boundary, or `apply` found mismatches |
| `5` | `restore` done, but something needs you: `--accept-incomplete` restored a backup that differs from what was written, so data may be missing (the warnings say what); or `restore --lib` restored the data faithfully and it is damaged as the backup is (the text names the database; [runbook](runbooks/incidents.md)) |

## Reference: integrity check (`oliviadb check`) { #integrity-check-oliviadb-check }

Read-only, at one version (an MVCC snapshot). `--online` first takes a snapshot of the
live stores (the backup's copy, below, into a temporary directory) and checks it, so it
runs beside a server or on a standby without touching their files; without it the stores
are opened directly and must not be in use. `--at` checks the databases as of an older
version (above the GC watermark). The report is text, or one JSON object with `--json`:
`version`, `result`, `exit_code`, per store its tables, blocks, entries and last version,
per database its segments, index entries and logical-link entries, and `findings`, each
with `severity`, `code`, `store`, `database`, `key` (the stored key, hexadecimal) and
`message`. At most 100 findings per code and database are listed, the rest counted
(`suppressed`).

| code | severity | what |
|---|---|---|
| `storage` | error | a table's block, index partition or filter partition fails its checksum, entries out of order, a block's last entry differs from its index, entry count, key range or newest version differs from the manifest, tables of a level overlap, a table newer than the tree's last version (`Db::check`, `Table::scrub`: every block read from the file, around the cache) |
| `frozen` | warning | the node's writes are frozen (below) |
| `key-write-failing` | warning | the key directory does not take a file (a full disk): writes that need a new data key fail; ends by itself ([a full disk under the key directory](#write-freeze-what-to-do)) |
| `index-conflict` | warning | two records have one value of a `unique` index that an earlier release did not build; the index answers with one of them until the other is changed or deleted. The message names both ([indexes](indexes.md#an-index-added-by-an-earlier-release)) |
| `unknown-namespace` | error | data under a namespace the store's catalog does not name |
| `schema` | warning | the deployed schema records two fields of one type under one number, which `schema apply` of 0.7.0 could write; the message names the field and a free number. Put that number on the field, raise the schema version and apply it (`check --server-dir` only) |
| `state-too-deep` | warning | an agent state document stored by 0.6.10 or earlier is nested too deeply to be read; the message names its tenant, namespace, key and scope (`*`: the tenant's), and for a shared document the principal that wrote it (the finding has no stored key). The document is listed with `"unreadable": "too-deep"`: take it out with `state_get` (`value_text`), then delete it or write it again ([agent state](agent-memory.md)) |
| `dli-access` | info, warning | in `GET /v1/admin/check` only (the server knows the keys): an entry of `dli.views` or `dli.programs.grants` without a tenant, `info` when it is bound to the one tenant its API keys name, `warning` when it grants nothing; `warning` for an entry for a tenant that no API key and no `jwt.default_tenant` names (`info` with a `jwt` block), `info` for an API key whose principal is named for other tenants only; `warning` also for an API key that is granted a PSB that can change data and has no `write` scope ([DL/I quick start](dli-quickstart.md#grants-and-scopes)). 0.6.11 to 0.6.13 named the finding `dli-tenant` |
| `unit-not-backed-out` | error | a DL/I unit of work of several stores was refused, but this store's part stayed and its records were written again since (0.6.8 and earlier: `unfreeze` without a restart, then writes). The finding names the unit id, the store, the affected database(s) (`database` in `--json`), the record count and the other stores of the system; `oliviadb serve` and `oliviadb-server` also warn at start for each marker. The later writes are kept; compare the databases of the unit and repair them. The finding stays |
| `dbd-changed` | warning | the DBD source differs from the one the database's namespace was assigned for |
| `database-unusable` | error | the database cannot be opened by its DBD |
| `bad-path-key` | error | a path key does not parse by the DBD (a component that is not a child of the one before, a type the DBD lacks). The message names the database and the root (counted from 1 in database order); every such segment is listed, without a limit. See [a database damaged by a path insert](runbooks/incidents.md#a-dli-database-damaged-by-a-path-insert) |
| `orphan` | error | a segment whose parent (any ancestor) is not stored; every segment under a missing ancestor is reported |
| `key-mismatch` | error | the sequence field in the data differs from the key in the path key |
| `bad-length` | error | a fixed-length segment not of its DBD length; a variable-length one shorter than its size field or longer than its maximum |
| `unknown-layout` | error | a version names a layout number the registry does not hold |
| `index-missing`, `index-extra`, `index-wrong-target` | error | secondary indexes both ways: the entries every source segment needs (by the index's search and subsequence fields, NULLVAL suppression) against the stored ones |
| `link-missing`, `link-extra` | error | logical children's entries under their logical parents both ways (a child kept for its logical path after a physical delete, and a child logically deleted, count as needing theirs) |
| `logical-parent-missing` | error | a logical child whose logical parent's key does not resolve or whose parent is not stored |
| `pair-missing` | error | physical pairing: a logical child A under X pointing to P without the paired B under P pointing to X |
| `pair-one-sided` | info | the same where the paired type's delete rule is L (one side is deleted alone) |
| `mapping` | info | only in `GET /v1/admin/check`: a segment whose copybook in `dli.mapping` is shorter than the segment; the bytes past its end are in no field ([the length of the record](dli-codegen.md#copybooks)) |
| `locality-order` | info | a child type that begins on average a block or more into its record because an earlier sibling type with its dependents takes a block or more of every record ([storage layout](storage-layout.md#whole-record-reads-check-the-locality-order-the-types)) |

Each database in the report also carries `locality`: the stored bytes of its records against the block size
(`record_bytes_mean`, `record_bytes_max`, `records_over_one_block`, `records_by_blocks_needed`) and, per segment type, its
segments, bytes and mean offset in the record (`types`).

Evidence: faults injected into checked databases are reported with their code and key: an index entry removed, an extra one, one pointing elsewhere, a root
deleted under its dependents (one orphan per dependent), a changed sequence field, an
unknown layout number, an unknown namespace, a removed logical-link entry, a deleted
logical parent. The table scrub and checksum detection: `oliviadb-core/tests/freeze.rs` (a
flipped bit in a data block, a damaged index).

`check` does not cover: HSAM, SHSAM, GSAM and MSDB data sets, DEDB subset pointers and
sequential dependents, HALDB partition boundaries against the partition definitions,
version headers' variant numbers against the layout's variants, the write-ahead log's
records beyond what opening the store replays.

## Reference: backup and restore (`oliviadb backup`, `oliviadb restore`) { #backup-and-restore-oliviadb-backup-oliviadb-restore }

`oliviadb backup` copies each store while its owner keeps writing, without asking it: tables
never change once written and are copied (with `--link`: hard-linked, copied where links are
impossible; a linked backup shares its files with the live store), the
manifest and logs only grow and their bytes are copied (a record cut by the copy is a torn
tail, dropped when the copy is opened). When the owner replaces what is being copied (a
compaction removes a table the copied manifest names, a flush retires the log the copy
needs, the manifest is rotated), the copy is redone, keeping the tables already copied (at
most 100 attempts). The copy is then opened, recovered like a store after a crash, and
checked (`Db::check`); `BACKUP.json` records the backup's version, each store's last
version and GC watermark, and the problems the check found (a backup with problems is
refused by `restore`). `BACKUP.json` also lists every file of the backup with its length and
SHA-256; it is written last, after the files are on disk, so an interrupted backup has none.
`restore` compares the files with the list before it creates anything: a missing, additional,
shorter or changed file is exit 3 with the file named (and for a key file, what could not be read
without it), and no target is made. It then reads every restored store in full (`Db::check`)
and compares its last version and entry count with what the backup recorded. A directory without
`BACKUP.json` is refused as an incomplete backup.

`oliviadb restore --backup DIR --verify-only` does the comparison and restores nothing.
`--accept-incomplete` restores a backup that differs, as far as it goes, and prints what differs;
use it only when no good backup exists. It then exits 5, not 0, when something differed, so a
script can tell a whole restore from one with data missing. A backup whose list of files was
removed or names a file twice is refused like any other that differs; a store backup made by 0.6.8
without its list cannot be told from one of 0.6.7.

Consistency is at a version: a store's copy holds every commit up to its last version and
none after it. Every commit acknowledged before the backup started is in it; a commit in
flight may be (as after a crash). With several stores (mapped databases) the copies are
taken one after the other, so the backup's version is the time the backup started (the
hybrid logical clock's milliseconds) and `restore` cuts every store there; units of work
across stores are made whole by the stores' recovery of interrupted multi-store commits.

With `--server-dir DIR` the stores are the server's three trees (`DIR/memory/durable`,
`session`, `state`, in that order); after them the key directory (`DIR/memory/keys`: each
key wrapped by the master key, and the tombstones of keys an erasure destroyed) and
`DIR/master.key` are copied into `keys/` and `master.key` of the backup, files 0600 in a
directory 0700. The keys are copied after the trees, so the backup holds every key the
copied records were sealed with; a key created meanwhile is there unused, and a key an
erasure destroyed meanwhile stays destroyed (its tombstone is copied). Every copied key is
opened with the copied master key, and one that does not open is a problem of the backup.
`BACKUP.json` names the backup a server's (`server`: the trees and the number of key
files). `oliviadb restore --server-dir NEWDIR` refuses any other backup, checks the key
files and the master key (regular files, 32 bytes) before it writes, restores the trees
into `NEWDIR/memory/...` and the keys and master key beside them (0600 in 0700
directories), and removes `NEWDIR` again when a step fails. Evidence
(`oliviadb-ops/tests/server_backup.rs`): a backup taken while agent memory keeps writing
restores into a directory memory opens with the restored master key, reading every fact
acknowledged before the backup started (personal data included, sealed with the subjects'
keys); a key that does not open with the master key, a symbolic link among the keys, a
missing master key, an existing target and a backup of stores are refused.

`oliviadb restore` puts the copies in new directories (tables hard-linked, logs and manifest
copied) at the backup's version or, with `--at`, at an older one: a store with versions
above the cut is rebuilt from its versions up to it (every key's history as far as the
store kept it, so `--at` must not be below a copy's GC watermark). With `--lib` the
restored databases are verified: `oliviadb check`, then each database's JSON export equal to
the backup's at the restored version.

Evidence (`oliviadb-ops/tests/backup.rs`): five backups taken under a writer that commits,
flushes and compacts continuously hold exactly the commits a model of the acknowledged
commits has at the backup's version; restores at the backup's version and 50 commits
earlier give the model's state at those versions; two stores restored at the backup's
start hold each store's model state there; a flipped bit in a source table is found by the
backup's check and the restore refuses it.

### Backups made by 0.6.7 or earlier { #older-backups }

They list no files, and those versions restored some damaged or incomplete backups without an
error: a removed or shortened write-ahead log, `CURRENT` or manifest gave an older or empty store
with exit 0. 0.6.8 restores them with a warning, compares each store's last version and entry
count with `BACKUP.json`, and checks the number of key files and that each opens with the master
key; a difference is exit 3. That is not a full verification. What to do now: take a new backup
with 0.6.8; for an old backup you need to keep, restore it with 0.6.8 into a scratch directory and
keep the output; do not delete the last backup you have verified.

`backup` keeps no write-ahead log; recovery to a point between backups is
[`oliviadb pitr`](#recover-to-a-point-in-time). Not built: incremental backups, a cut that streams (the rebuild holds the store's
versions in memory).

## Reference: text extract and load (`oliviadb extract`, `oliviadb load`) { #text-extract-and-load-oliviadb-extract-oliviadb-load }

The extract is the JSON export (`spec/schema.md` 4.6) as lines: a header
`{"dbd":..,"oliviadb_extract":1,"version":".."}`, each layout's definition on a line of its own
(`{"layout":"sha256:..","definition":{..}}`) before the first record that uses it, then
one line per database record, its segments nested, each decoded by the layout its writer
recorded (else the segment type's default at that version). It is lossless: a segment
whose fields do not give back its bytes exactly (bytes outside every field, a sign or zone
the encoder writes differently) also carries `data` (`x:` and hexadecimal), and one whose
length differs from its DBD's carries `length`; a segment without a layout carries only
`data`. Decimal values are written as JSON numbers with their scale.

`oliviadb load` registers the layouts the extract defines (one already held keeps its number),
builds each segment's data from its fields by its layout (character fields padded with
blanks, packed and zoned decimal and binary from the numbers; bytes outside every field
filled with the layout's blank) or takes `data`, and loads the database like an unload:
keys rebuilt from the data, secondary indexes and logical-relationship entries rebuilt,
every segment recording its layout and variant.

`oliviadb load` streams the text extract in chunks (`--chunk N`, default 50,000 segments) so memory
stays bounded. `--chunk` belongs to the text format: the readers of the other formats (`--format
hd|hisam|shisam|dedb`, below) take the whole input file into memory, so `--chunk` with them is refused
with an error, and the memory they need is the file's size and a few copies of it. For databases without secondary indexes or logical relationships, the text load defaults
to `--sorted`, writing key-ordered tables straight into the bottom level in one manifest edit
(refusing out-of-order input and leaving the database unchanged); pass `--unsorted` for
ordinary batched commits. When WAL retention for point-in-time recovery (`oliviadb pitr begin`)
is active on the store, a sorted load still writes bottom-level tables directly and also
streams the loaded entries into a dedicated retained WAL generation in bounded-memory chunks
before the manifest edit publishes the tables, so PITR recovers the load exactly without
replaying it into memory on later opens. Limits: field values must fit their fields (an error
names the field).

**Replacing a database that holds data.** `oliviadb load` refuses an extract whose keys overlap the keys the store already holds (the message names the segment key already stored and points to `--replace`; exit 3, a refusal by the data).
`--key-order ebcdic` (with `--ascii`, into an empty database) makes the database keep its
keys in the order of code page 037: see [Keep the EBCDIC
order](mainframe/target.md#keep-the-ebcdic-order).

`oliviadb load --replace` (text format) puts the extract in place of the database's contents,
all or nothing: the whole extract is read and checked with the database untouched, then the old
segments, their index entries and the new ones are written as one commit, so a refused extract
(a bad line, an out-of-order record) leaves the old contents, and a crash leaves either the old
or the new. An extract with no segment (the header line alone, as a failed export leaves) is
refused with exit 3 unless `--allow-empty` is given. An extract cut off between two records is not
recognised: the format has no end mark, so check the export's exit status. It takes no `--chunk`, `--sorted` or `--unsorted`. The price is memory: the extract
and the old keys are held at once, so size the host for the largest database you replace
(a review replacing 40,000 segments with 4,000,000 peaked at 3.3 GB). Where that does not fit,
empty the store and use the chunked load.

## Reference: IMS unloads (`oliviadb-migrate load --format`) { #ims-unloads-and-data-sets-oliviadb-migrate-load-format }

`oliviadb load` reads OliviaDB's own text format (`--format text`, the default) in every build,
and the open build also reads the portable unload format (`--format ims-unload --dbd NAME`,
`spec/unload-format.md`); other formats are read by the build's readers (`oliviadb_dli::ingest`),
which the open `oliviadb` command does not have (it refuses them).

`--format ims-unload` does not replace: a key range that already holds segments is refused. It
holds every segment to the length the DBD gives (fixed `BYTES=`, or for a variable-length
segment what its size field says, up to the maximum and reaching the sequence field) before
anything is written, refusing a mismatch with exit 3 and naming the segment number, segment
name and both lengths. It takes `--sorted` and `--unsorted` as the text format does (`--unsorted`
for a file that is not in the key order of its representation, such as an EBCDIC unload converted
to ASCII), and it refuses `--replace`, `--allow-empty`, `--chunk`, `--lrecl`, `--overflow` and
`--overflow-lrecl` (exit 2). The text format refuses `--dbd`, `--lrecl`, `--overflow`,
`--overflow-lrecl`, and `--allow-empty` without `--replace`.

`oliviadb apply --store DIR --lib DIR --in FILE` applies committed changes of a source system
from a portable change file (`spec/change-file-format.md`, the only format of the open build,
`ims-changes`): one OliviaDB commit per unit of work, the position reached kept in the store (a
file applied again, or continued, skips what the store has), `--after T` leaving out the units
committed at or before source time T (the unload's). Exit 0; 4 when a change found the copy
different from the source (the count is printed); 3 when the file is refused, naming its line.
An ISRT or REPL whose data is not as long as the segment (for a variable-length segment, as long
as its size field says and at most the maximum), or a change whose `ckey` does not match the
length of the segment's parents' keys (empty for a root), ends the run with exit 1, naming the
segment and both lengths: its unit of work is not applied, the units before it stay applied.
The runbook's [changes since the unload](mainframe/data.md#changes-since-the-unload-a-short-freeze)
shows it with an unload. The enterprise command `oliviadb-migrate` (crate
`oliviadb-dli-migrate`) is `oliviadb` with the IMS readers: `oliviadb-migrate load --format FORMAT --dbd
NAME --in FILE` (FORMAT `hd`, `hisam`, `shisam` or `dedb`) replaces database NAME with the
contents of an IMS file (library: `oliviadb_dli_migrate`, trait `Migrate` on `System`). Keys, secondary
indexes and logical-relationship entries are rebuilt as by the unload reload; versions get
the default layout (`spec/schema.md` 4.6). The command prints the segments and roots
loaded, the segments dropped as deleted and the control records skipped.

The load is one unit: a refused input leaves the store as it was (exit 3). Two rules decide what
is refused before anything is written:

* **An input without a segment does not empty a database.** An empty file, an HD unload of a
  header and a trailer alone, or data of another format that yields no segment is refused when
  the database holds segments. `--replace --allow-empty` does it, as with `oliviadb load`;
  `--allow-empty` without `--replace` is a usage error (exit 2). An input with segments replaces
  the database with or without `--replace`.
* **A record of another length than the DBD's.** The HD reader holds a fixed-length segment to
  `BYTES=`, and a variable-length one to the length its size field gives, up to the maximum of
  `BYTES=`; the error names the record's byte position, the segment and both lengths. A HISAM
  chain pointer that is not the start of a logical record of the overflow data set
  (`--overflow-lrecl`) is refused too.

`hd`, `hisam` and `shisam` expect their input in hierarchic key order (`--sorted`, the default)
and refuse an input out of order or with a repeated unique key, naming the segment; `--unsorted`
loads it in any order.

Every command of `oliviadb-migrate` (`check`, `extract` and the others, not only `load`) reads
DEDB, MSDB and HALDB databases.

| format | input | from |
|---|---|---|
| `hd` | an HD Reorganization Unload data set with its RDWs | the record layout [below](#the-hd-unload-records-the-reader-takes) |
| `hisam` | `--in`: the primary data set's logical records, `--lrecl` bytes each; `--overflow`: the overflow data set, the logical record at RBA r being bytes r to r + `--overflow-lrecl` | IMS 13 Database Administration (SC19-3652-04), "How a HISAM record is stored", Figure 25, "Deleting segments", "Bits in the delete byte" |
| `shisam` | the KSDS's records, `--lrecl` bytes each | the same manual, "SHISAM databases" |
| `dedb` | the unloaded segment records (DBT format) with their RDWs | IMS High Performance Fast Path Utilities User's Guide (SC27-9536-28), "Unloaded segment records layout", Tables 207-213 |

#### The HD unload records the reader takes

The file holds variable-length records, each with its record descriptor word (2 bytes of length,
which counts the descriptor, and 2 bytes of zero), one segment per record in hierarchic
sequence. After the descriptor:

| Offset | Bytes | Field |
|---|---|---|
| 0 | 1 | segment code: the segment's number in the DBD, from 1; 0 marks a header or trailer record, which is skipped |
| 1 | 1 | flags (not read) |
| 2 | 2 | offset of the segment data, counted from the segment code |
| 4 | 2 | length of the segment data (of a variable-length segment, its LL included) |
| 6 | 8 | segment name, padded with blanks, in the character set of the data (code page 037, or ASCII with `--ascii`); it must be the name of that segment code |
| given by offset 2 | given by offset 4 | the segment data |

Numbers are big-endian. Other bytes of a record are not read.

A HISAM data set is read logical record by logical record: the 4-byte pointer to the
next logical record of the database record (an RBA in the overflow data set, zeros in the
last), the segments (segment code, delete byte, data; a variable-length segment's length
from its size field), segment code 0. A segment marked deleted (delete byte X'80') is
dropped with its dependents, a database record marked deleted (X'40') whole; the root
with a key of all X'FF' that ends the database is skipped. A DEDB unload is sorted by its
records' sort key part (area, RAP, root key, segment code and sequence number per level),
as the reload's sort step does, so the file may come in any order; sequential dependents
keep their entry sequence, and the subset pointers each segment's USRPFLG2 marks are set.

Refused, each with an error naming it: the HISAM Reorganization Unload utility's output
(the manuals do not lay out its header and statistics records), HISAM segments in
logical relationships, a HISAM delete byte with bits other than 0 to 2, DEDB records in
the TFMT format, with SDEP=PHYSICAL, compressed, or with insert limit counts, and any
record whose fields contradict the DBD (segment code, level, parent, length, root key).

Evidence: hand-built HISAM chains, deleted segments and DEDB unloads with their DL/I
results derived by hand, and every refusal (in OliviaDB Enterprise, which holds the
readers).

## Reference: write freeze { #write-freeze }

After an I/O error on a log, table or manifest (append or sync), or a block read back that
fails its checksum, the node stops writing: every tree of the node (every store of a DL/I
system, all trees of an HA node) refuses writes with `Error::Poisoned`, which is
retryable; reads go on. A failed sync is not retried: after a failed fsync a later
successful one does not prove the data reached the disk, so the files are not written
again until someone has looked at them. The first cause is kept (`Freeze`: kind `write`,
`sync` or `checksum`, the file and error, the time, the number of errors since).

* The DL/I server prints one loud line on standard error when it freezes and answers every
  sync point with a refusal marked `retryable` and `frozen` (the unit of work is backed
  out); `oliviadb status` shows the freeze (and exits 1); `oliviadb check` reports it.
* Agent memory refuses writes with `Unavailable` (the network API: 503, retryable: not
  done); recall
  goes on, without keeping the record of the pack it returns (feedback on such a pack finds
  nothing).
* Clearing: after checking the storage (`oliviadb check --online`), [the operator's](#dli-server-operator) `oliviadb unfreeze` reopens every
  store whose own write failed (its log's tail is recovered like a crash's and written anew,
  see ["What a restart may trust"](#after-a-failed-sync): the commit
  whose sync failed may or may not be there; agent memory told its caller the outcome
  is unknown: `Unconfirmed`, 504 on the network API), completes or undoes, in every store, a DL/I
  unit of work of several stores that the failure interrupted, and then lifts the freeze. Until
  that unit is completed or undone, reads show the data as before it. If a store cannot be
  reopened or recovered the freeze stays and the command can be run again.
  What a DL/I commit point is told: "not committed (it is backed out)" only when no restart can
  show it committed. If the log sync of the commit failed, the answer is "outcome unknown" (504
  on the network, SQLSTATE 40003, LOST from the C ABI's sync and term): read before you repeat it,
  or ask for the session's outcome once the freeze is lifted or the server restarted. Free the
  space on a full volume before a restart: with the volume still full the server may not start,
  or start and refuse every program call. `Db::reopen`,
  `Node::clear_freeze` and `System::clear_freeze` are the API.

Evidence: `oliviadb-core/tests/freeze.rs` (a failed log sync, a failed table write freezing a
second tree of the node, a checksum failure, each with the simulator's fault injection;
clearing and reopening), `oliviadb-ops/tests/server.rs` (writes failing under the server:
retryable refusals, `status`, reads, `unfreeze`, the failed units of work absent),
`oliviadb-memory/tests/freeze.rs`. The deterministic simulators run with read corruption and
write and sync errors and now freeze on each.

On an HA pair a frozen primary gives up its role: it stops renewing its lease and
heartbeating, the standby takes over within about the lease, and the frozen node stops
once it has lost the role (`docs/ha-internals.md`, "A primary whose storage freezes").

Open: the freeze is not persisted (a restart starts unfrozen, after recovery).

### What a restart may trust { #after-a-failed-sync }

After a failed fsync Linux may mark the pages it could not write as clean: they can still be
read, and a later fsync of the file reports success without writing them
([PostgreSQL wiki, "Fsync Errors"](https://wiki.postgresql.org/wiki/Fsync_Errors);
[Rebello et al., USENIX ATC 2020](https://www.usenix.org/conference/atc20/presentation/rebello)).
So every open of a tree (a restart, `unfreeze`) writes `CURRENT`, the manifest and each log
it replays anew, as new files that replace the old ones once they and their directory are
synced, before it uses what they say or removes anything; the HA log does the same with its
newest segment. An open therefore needs free space for one copy of the largest of these files
(the logs hold what is not yet in tables: about the memtable budget); earlier versions started
on a full disk. If the copy cannot be written the open fails, names the file and the bytes it
needs, and serves nothing; the records are as they were. Free the space (not by removing files
of the store) and start again. This is
tested with a simulated disk that keeps unwritten bytes readable and loses them at a power
cut (`oliviadb-core/tests/failed_sync_restart.rs`), and on a Linux kernel with a device that
fails writes (`tools/linux/failed-sync-dm.py`: ext4 without a journal).

#### A store left with a hole in a log { #store-with-a-hole }

Versions before 0.6.8 synced what they read and appended to it. After a failed sync, a
restart, further commits and a power loss, such a store does not open: `damaged record at
offset N followed by valid records` (of a `wal` or of the `manifest`). `oliviadb check`
reports the same, and `pitr archive` takes nothing from a damaged log. Nothing skips the
hole. The way out is a restore: the baseline with the archived log
(`oliviadb pitr restore --backup BASE --log LOG --at VERSION --out NEW`, VERSION the last one
the archive covers) brings back what was committed up to the last `pitr archive` or `pitr
ship`; without those, the last backup. What was committed after that is not recovered by any
command. Tested on a DL/I store (`oliviadb-ops/tests/damaged_log_way_out.rs`).

The same refusal can follow an ordinary power cut, with no failed sync before it: several
commits were waiting for one sync (group commit, the memory trees under concurrent writes), and
the disk kept a later one of them and not an earlier one. None of these had been acknowledged.
The store cannot tell this from damage to the medium in the middle of acknowledged commits, so it
refuses and changes nothing, and you cannot be certain either. In this order:

1. Copy the whole data directory, and keep the copy.
2. Restore: from the backup (or the baseline and archived log), or, for a node of a replicated
   pair, rebuild it from the other node.
3. Only without either: cut the log at the offset the message names. It names the file too:
   `truncate -s N .../wal-00000003.log` for `damaged record at offset N`. If there are logs with
   a higher number in the same directory, move them out of it. Then run `oliviadb check`
   (`--server-dir DIR` for a server) and start. If the server had been stopped in order, both
   still refuse ("it held N bytes of records and holds M ... since the last orderly stop"):
   remove `clean-shutdown` from the data directory (you have the copy; for a DL/I store, `CLOSED`
   from the store directory) and run them again.
   Everything from the offset on is lost. If the cause was a power cut on a sound disk, what
   is behind the hole was never acknowledged; if the medium is damaged, acknowledged commits may
   be among it, and nothing reports which.

Do not cut a `manifest` this way.

### A log or manifest damaged after an orderly stop { #damaged-after-stop }

After a crash an incomplete last record of a log is normal: an unfinished write, and the
start cuts it. After an orderly stop it cannot happen, so the server writes into its
`clean-shutdown` marker what each tree held (the manifest and the logs, with the length of their
records). The next start and `oliviadb check --server-dir` compare: a file that is shorter,
damaged or gone is reported with the tree and the file name, the server does not start, and
nothing is changed. The message names the file, the bytes it held and holds and, for a log, the
last version up to which it is whole. Then:

1. Restore from a backup, or put the file back.
2. Without one, open what is left and lose the rest: copy the data directory, remove
   `clean-shutdown` and start. A damaged log is cut after its last whole record (what 0.6.7 did
   without saying so). A shortened manifest loses the tables it no longer names.
3. If the start still refuses (a manifest with no record, or a damaged record with whole records
   after it), only a backup has the data. Moving the tree's directory away starts that tree empty.

The same comparison is made before any other program writes such a directory:
`oliviadb schema apply`, `migrate`, `load`, `apply`, `serve`, `check --remove-bad-paths`,
`pitr` (`begin`, `archive`, `ship`, `verify`, `end`), `backup`, `upgrade`,
`oliviadb-server memory-index` and `oliviadb-mcp --dir`. Each refuses with the message above
and leaves the files as they are, and the way on is the same (for a rescue of a stopped
directory without opening it, make a plain file copy). After a crash there is no marker, and
they recover a torn last record as the server does.

If you replaced a tree yourself (a copy of one tree over the directory), remove `clean-shutdown`.

**A table that is gone or unreadable.** The open and `check` name each one with what the manifest
says it held: its level, its number of entries and the newest version in it. Its first and last
key are shown only by `oliviadb check --show-keys`: keys can be names or account numbers, so no
message carries them unasked.
Nothing is changed. In this order:

1. Copy the whole data directory, and keep the copy.
2. Put the file back, or restore from a backup (with a baseline and an archived log,
   `oliviadb pitr restore` brings back what was committed up to the last archive); for a node of a
   replicated pair, rebuild it from the other node.
3. Without any of these the store stays closed: no command opens it without the table, and the
   manifest is not to be edited. Keep the copy. To serve again with that data lost, move the whole
   tree (of a server) or store directory aside, which starts it empty, and load it again from where
   the data came from; the level, entries and versions in the message say how much it held.

**Before you send output to somebody.** Keys and field values can be names, account numbers or
card numbers. The messages of `check`, `load` and the server say where a record is and leave them
out unless the command is given `--show-keys`; what can still hold them is the output of
`check`, `load` and `bulk convert` with `--show-keys`, the data that `extract` and `export` write, errors a
server returns to the caller who sent the key, and the audit log.

**The marker itself.** It is written whole or not at all. When it cannot be used, the start and
`check --server-dir` say that the length of the logs could not be compared:

* **Empty**: 0.6 could leave such a file when the disk was full at the stop.
* **Anything else that cannot be read** (not JSON, no version): no version writes it, so it is damage.

In both cases `check` reports an error (exit 3) and the server does not start. Restore from a backup;
or copy the data directory, remove `clean-shutdown` and start, which cuts a damaged log after its
last whole record. 0.5 wrote the marker empty: a directory that 0.5 wrote last is taken as before.
A marker that is absent means a stop that was not orderly, or an older version.

This covers a stop by SIGTERM or SIGINT of `oliviadb-server` with no failed write; after a crash
there is no record to compare with. A manifest with no complete record is refused in every case.

**DL/I stores** (the DL/I server's, `dli.store` of `oliviadb-server`, embedded stores) keep the
same record in each store directory, in the file `CLOSED`: it is written when a run that wrote
closes the store (`oliviadb_close` with the last program ended, a command that ends, a DL/I server
stopped by SIGTERM or SIGINT). Every open checks it, also one that only reads, as do
`oliviadb check --store` and `backup`, and refuses, naming the file, when a log or the manifest
holds less than it did. A run that wrote nothing leaves
the record as it is (it makes one where there is none, unless it only reads), and a run that was killed leaves
the earlier record, which stays true. A program that ends without closing the database leaves no
record of its writes. Restore from a backup; or copy the store directory, remove `CLOSED` and open
it again, which cuts a damaged log after its last whole record. Stores last written by 0.6 have no
record until 0.7.0 or later has opened them for writing and closed them in order; [Upgrading to
0.7](upgrade-0.7.md#first-close-record) says how to make one at once. A store directory replaced as a whole by an
older copy of itself, `CLOSED` and all, is an older state, not damage, and is not detected.

## Reference: statistics (`oliviadb stats`) { #statistics-oliviadb-stats }

Every DL/I call is counted per program (PSB), PCB (`IO`, or its number and database) and
function: the number of calls, the status codes they ended with (`WAIT` for a call that
had to wait for a lock and was repeated), and the latency (a histogram with four buckets
per power of two: percentiles are the upper bound of their bucket, at most 25 % above the
true value; the maximum and mean are exact). Programs scheduled are counted per PSB.
`oliviadb stats --server ADDR` prints a table, `--json` the server's answer (`programs` with
`rows`: `pcb`, `func`, `calls`, `status`, `latency_us` with `p50`, `p95`, `p99`, `max`,
`mean`; also `block_cache` hits and misses and `frozen`); `--reset` starts afresh. In a
process that embeds OliviaDB the counters are `System::stats`.

Evidence: `oliviadb-dli` unit tests (every value in exactly one bucket; percentiles of a known
distribution within their bound), `oliviadb-ops/tests/server.rs` (the counts and statuses of the
calls a test made, over the network and in the CLI's table).

Open: time spent waiting for locks, block reads per call (cache or disk), OpenTelemetry
export, the counters in the C ABI and the Java binding (the Spring starter's
`oliviadb.dli.calls` counts calls on the Java side).

## Reference: the DL/I server (`oliviadb serve`) { #the-dli-server-oliviadb-serve }

`--listen` takes `ADDR:PORT` (`--listen 127.0.0.1:7000`). Without it the server listens on
`127.0.0.1` on a port the system picks, and prints it (`listening on 127.0.0.1:PORT`).

One DL/I system per process; clients connect over TCP and each connection schedules one
program. The protocol is one JSON object per line each way (I/O areas, SSAs and PCB masks
in hexadecimal): `hello` (the client's session id; the answer names the server's run),
`schedule`, `call` (function, PCB number, 0 for the I/O PCB, I/O area, SSAs; the answer
carries the status code, the I/O area and the PCB mask), `sync` and `term` (with the
client's sequence number of the unit of work), `rollback`, `outcome`, `status`, `stats`,
`unfreeze`, `pitr_begin`. A call that has to wait for a lock waits up to `--lock-wait` (30 s by default),
then is refused retryably. The Rust client is `oliviadb_ops::client::Client`.

### Who can reach it over TCP { #dli-server-tcp }

**The protocol has no authentication and no TLS.** Whoever can open a TCP connection to
`--listen` can schedule any PSB of `--lib`, so read and change every database, and run every
request above except [the operator's](#dli-server-operator). So:

* `--listen` takes a loopback address (the default is `127.0.0.1`). Any other address,
  `0.0.0.0` and `::` included, or a host name that resolves to one, stops the server at start
  (exit code 3). On the loopback address every user of the host can connect; where that is
  too much, serve local programs on `--local` ([the local call path](#the-local-call-path)),
  which checks user ids.
* Programs on other machines connect to `oliviadb-server` (its `dli` section, with
  `programs`), which authenticates them by key and serves TLS.
* `--allow-remote-unauthenticated` lets `oliviadb serve` listen off loopback anyway, for a
  network that only trusted programs reach; it says so on standard error at start.

What one connection can take is limited:

| Limit | Value | When it is reached |
|---|---|---|
| Request line | 4 MiB (4,194,304 bytes), the newline included | an answer with `ok` false, and the connection is closed: its unit of work is backed out |
| Open TCP connections | 1024 (`--max-connections N`) | one more gets an answer with `ok` false and `retryable` true, and is closed |
| Time to the first request | 60 s from the connection's start | the connection is closed; after its first request a connection may stay idle |

Hexadecimal doubles binary areas on the line, so a call's I/O area and SSAs together can be
close to 2 MiB; a path call over 15 levels of 32 KiB segments takes about a quarter of the line.

### The operator's requests { #dli-server-operator }

`unfreeze`, `pitr_begin` and a reset of the statistics (`stats --reset`) are taken only from
the server's own user on the [local socket](#the-local-call-path): start the server with
`--local SOCKET` and give the commands `--server unix:SOCKET`, as that user (in a container,
`docker exec` as the image's user). Users and groups admitted with `--local-allow-uid` and
`--local-group` are programs' users: they call DL/I and do not make these requests.

`pitr begin` through the server makes its baseline only in a new directory below
`--pitr-dir DIR`; without `--pitr-dir` the server makes none. A path with `..`, a relative path
and a link that leads out of the directory are refused.

```sh
oliviadb serve --store /data/dli --lib /data/lib --local /run/oliviadb/serve.sock --pitr-dir /backup/dli
oliviadb unfreeze --server unix:/run/oliviadb/serve.sock
oliviadb pitr begin --server unix:/run/oliviadb/serve.sock --out /backup/dli/2026-12-24
```

`--tcp-admin` takes these requests over TCP as before, from anyone who can connect; the server
says so at start. It is there for one release, to move scripts over, and goes away in 0.8.0.

On Windows there is no Unix socket: the operator's requests are taken only with `--tcp-admin`.
Without it, and from 0.8.0 on, a write freeze is lifted by restarting the server, and a
baseline is taken with `pitr begin --store DIR` while the server is stopped.

Every connection may still ask for `status`, `stats` and `outcome`. They tell it the run's id
and process id, the uptime, the latest version, the number of sessions, a freeze with its error
and the file it happened on, the block cache, and per PSB, PCB and function the call counts,
status codes and latencies; no segment data and no keys.

### The installation's randomizing routines

HDAM, PHDAM and DEDB root order is the installation's randomizing routine's
(`docs/integration.md`, "HDAM and PHDAM root order"). `--randomizer NAME=LIB` (repeatable)
loads one from a shared library that exports

```c
int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len,
                        const oliviadb_rmname *rm, uint32_t *block, uint32_t *anchor);
```

(`ctx` is NULL; `rm` holds the RMNAME= anchor points per block, blocks and bytes; return 0
with the relative block number and the anchor point, both from 1, or non-zero for a failure,
which gives the call AO). `NAME` is the module name DBDs give in RMNAME=, or `*` for every
module not named; `LIB` may be `OLVHASH1`, OliviaDB's own module (`--randomizer '*=OLVHASH1'`
accepts OliviaDB's root order for every module not registered). Give the one that
wrote the databases: the module is compared with what the store holds when a database is opened
([below](#a-module-that-did-not-write-the-database)). A database whose DBD names a
module that is registered neither by name nor as `*` is refused when a program is scheduled
(before any call), and the error names the module. The server does not start when a library cannot be
loaded or does not export the function.

The offline commands that open DL/I databases (`check`, `extract`, `load`, `apply`, `layouts`,
`restore --lib`) take the same option, and read `OLIVIADB_DLI_RANDOMIZERS`
(`NAME=LIB,NAME=LIB`; the command line's come after it). A store does not name the module that
wrote it, but its keys hold each root's block and anchor point. `check` and the repair compare
every root with the module given; `extract`, `load` and `apply` compare the first 1,000 roots of
each database. A module that places one elsewhere is refused and nothing is changed. An empty
database records nothing about a module, so the first load into it takes whatever is given:
give there the module the server is given. Evidence: `oliviadb-ops/tests/randomizer_lib.rs` (the order of an
unqualified GN follows the routine: block, anchor point, then key).

#### A module that did not write the database

`serve`, the server, `oliviadb-dlirun` and programs on the client library or embedded engine
compare the first 1,000 roots of a database when they open it. When the module given places one
elsewhere than the store holds it, or fails on its key, that database is refused:

```text
database X: randomizing module Y does not place the roots where the store holds them (...):
it is not the module that wrote the database, or the DBD's RMNAME= parameters changed since; the
database is not opened and nothing was written: register the module that wrote it (...) or restore
the DBD's RMNAME= parameters
```

Nothing is written, and programs of other databases run. Do one of these: give the module that
wrote the database; or restore the DBD's `RMNAME=` parameters; or, to change them, unload with the
old DBD and module and load into an empty database with the new ones. `oliviadb check
--randomizer NAME=LIB` compares every root: an exit of 3 with `database-unusable` names the
database, and `empty, nothing to compare` says that it has no roots. The comparison reads at most
1,000 keys, so it does not grow with the database.

### The local call path

Programs on the server's node can skip TCP: `oliviadb serve --local SOCKET` listens on
a Unix socket, and a program that attaches there makes its calls through a shared-memory
call slot (`oliviadb-shm`), as the design's process model has it: the program never maps
the server's data, only its own slot, so a bad pointer in the program cannot touch the
buffer pool, and the PSB is checked in the server.

With `--local` the server opens no TCP port unless `--listen` is given as well: the TCP
protocol has no authentication, so a port would let any local account pass by the socket's
check. `status`, `stats`, `unfreeze` and `pitr begin` reach such a server with
`--server unix:SOCKET`.

Who may attach: the socket (mode 0600), the slot directory `SOCKET.slots/` (0700) and the
slots (0600) belong to the server's user alone, whatever the umask, and the server checks
each connection's peer credentials (`getpeereid`, `SO_PEERCRED`) before reading from it:
the server's own user may attach, and so may the users named with `--local-allow-uid UID`
(repeatable) and the processes whose primary group is `--local-group GID`. With a group the
socket and the slots are given to it (0660, directory 0750). Anyone else is refused with an
error naming their user id.

* Attach: the program sends `{"op":"attach","session":...,"mode":"poll"|"wake"}` on the
  socket (the first line; it also does what `hello` does); the answer names the slot file
  (in `SOCKET.slots/`), which the program maps. Every request then goes through the slot:
  DL/I calls in a binary form (function, PCB number, I/O area, SSAs; the answer: status,
  I/O area, PCB mask, frozen, error, observe finding), everything else as the JSON object of
  the line protocol. The Rust client is `Client::connect_local(path, mode)`, the C ABI's `oliviadb_local_connect`
  (`docs/integration.md`, "C ABI version 10"); the `schedule` answer carries the PCB masks
  as the program starts (`masks`) and the attach answer the character set of program
  storage (`charset`).
* A slot has room for one request and one answer (256 KiB each): a DL/I program has one
  call in flight, so the design's ring has depth one. The server copies a request out of
  the slot (the length read once and checked against the area) before it decodes it, so a
  program that rewrites the slot meanwhile changes nothing the server checked; a request
  whose lengths do not add up is refused and the server goes on.
* `wake`: the program writes a byte on the socket after each request and sleeps until the
  server writes one back. `poll`: no bytes; one polling thread of the server serves every
  polling slot in turn, and the program spins on the slot. The poller spins while calls
  come; after 2 ms without one it sleeps 50 µs between passes, after 100 ms 1 ms, so the
  first call after a pause waits up to that long. A call that waits for a lock stays in its
  slot and is tried again every millisecond (up to `--lock-wait`), without holding up the
  other programs. Choose per program: `poll` for batch, `wake` for occasional calls.
* The socket is the guard: a program whose socket ends is backed out and its locks
  released (its slot file is removed); a program sees the server's death as the socket's
  end at once (in `poll` mode it looks every 256 spins) and gets the errors of the table
  below, as over TCP.

Nine DL/I workloads on each path, checked call by call against PostgreSQL, are in
[benchmarks](benchmarks.md#dli-calls-on-every-call-path-checked-against-postgresql).
Measured (`cargo bench -p oliviadb-ops --bench call_paths`: GU of a root by key, random
keys over 20 000 cached roots, 100 000 calls per path, each timed; Apple M3 Max, macOS
27.2, release build, 2026-12-02; the machine was not otherwise idle, so the tails are
indicative):

| path | p50 | p99 | p99.9 |
|---|---:|---:|---:|
| in process (no hop) | 1.50 µs | 2.33 µs | 6.54 µs |
| local, poll | 1.96 µs | 5.21 µs | 7.96 µs |
| local, wake | 7.25 µs | 19.8 µs | 51.3 µs |
| TCP, loopback (JSON lines) | 30.8 µs | 54.4 µs | 77.5 µs |

The poll path costs about 0.5 µs per call over the in-process call (the design's target
is about 1 µs); the wake path is in the design's 5 to 10 µs.

Evidence: `oliviadb-shm/tests/slot.rs` (two mappings exchanging calls, lengths beyond the
area refused before decoding, malformed messages), `oliviadb-ops/tests/local.rs` (calls and
their statuses in both modes, a lock wait in the poller's queue while another program is
served, a program that dies backed out, `kill -9` of the server seen at once with the unit
of work reported lost, a corrupted slot refused).

### Programs under access profiles

With `--schema FILE` (`.olv` or JSON) each program whose PSB has a profile in the schema
(`profile NAME for program "PSB"`, as `oliviadb schema export` writes an imported PSB) runs
under it (`spec/schema.md` 6, `oliviadb_dli::enforce`). An imported PSB's profile reproduces
the PSB; a profile may keep fewer of its grants, never more. What it takes away narrows the
PSB the program is scheduled with, so a call the profile does not grant gets the status a
PSB without it gives: a segment the profile grants nothing of is not sensitive (an SSA
naming it gets AC, an unqualified GN passes over it), an option it takes from every
segment of a PCB leaves the PCB's PROCOPT (G for `get` and `list`, I `insert`, R
`update`, D `delete`; a call it no longer allows gets AM), and I, R or D taken from some
segments only leaves those segments' SENSEG PROCOPT (an ISRT, REPL or DLET of one of them
gets AM). The `schedule` answer names
the profile and its mode.

A profile `for program` holds the programs only. It does not apply to
[SQL writes](sql.md#writes-as-dli-calls) of a user whose profile PSB has the same name: that
user's statements run under the PSB as it is written, so take from that PSB what the user must
not do.

The profiles are checked when the server starts, and it does not start when one asks what a
PSB cannot express: `get` and `list` taken from some segments of a PCB and not the others
(a PCB whose segments do not agree on G is not scheduled, see `docs/limits.md`), `update` or
`delete` without `get`, `get` without `list` or the reverse, a segment granted under one
that is not, every segment of a PCB taken, `fields(...)` other than the segment's SENFLDs,
a PROCSEQ PCB's `lookup` taken, rows, masks, `pii masked`, quotas, `as_of`, limits,
`except`, `by`, `scan`, `propose`, verbs DL/I has no call for, or a grant the PSB does not
give.

`--environment production` (the default) refuses to start with a profile in observe mode
and schedules no program without a profile. `--environment staging` schedules a program
in observe mode under its whole PSB and, for each call the profile would have refused,
writes a record to the audit log (`--audit FILE`, JSON lines; standard error without it):
`observe`, `profile`, `purpose`, `principal` (the PSB), `path` (the DBD and the segments
the SSAs name) and `reason`; the call's answer carries the reason as `observed`. A program
without a profile is scheduled and recorded (`"profile": null`).

`oliviadb-server` does the same for its DL/I programs once its `schema` has a profile
`for program`: the configuration's `"environment"` is production or staging, and the records of
observe mode go to standard error. Without such a profile its programs run under their whole PSB.

Evidence: `oliviadb-ops/tests/profiles_dli.rs` (a narrowing profile against the narrowed
PSB written out by hand; the statuses and the GN sequence derived by hand from it; observe
records; what is refused at start).

## Reference: when the DL/I server process dies { #when-the-server-process-dies }

The design's answer to "what happens if the server process dies",
built for the DL/I server:

| what was going on | what the client gets | what happens to the data |
|---|---|---|
| a database call, or a rollback, in flight; or the next request after the death | `ServerLost` with `UnitOfWork { updates }` (retryable) | the unit of work since the last sync point is rolled back (its changes were only in the server's memory); positions and locks are gone. The program reconnects (`reconnect`: waits for the server, schedules again) and restarts from its last checkpoint |
| a sync point (or the program's end) without its answer | the client reconnects, asks `outcome` for its session, and reports `SyncCommitted` or `UnitOfWork` | each sync point that commits writes the session's sequence number in the same atomic commit, so the restarted server knows whether it committed |
| a program (client) dies | nothing (other programs go on) | the server sees the connection close, backs the unit of work out and releases its locks |

Nothing acknowledged is lost: a sync point is answered after its commit is synced. No call
is repeated by the client on its own (the positions are gone). Calls never wait for ever
on a dead server: the connection's end is seen at once. The exact abnormal-end code a
COBOL program should get for a unit of work lost this way is to be taken from the IMS
manuals and is open; the Rust client reports the error kind.

Restart time, measured (`oliviadb-ops/tests/server.rs`, this machine, release build): a store of
63 MiB of tables and a 7.3 MiB log tail (just under the default memtable, replayed whole):
the system opens in 4 ms and the server listens 6 ms after it is started; a supervisor that
restarts it at once makes it available again in milliseconds. A database of the design's
size (thousands of trees per node) opens in about 0.2 to 0.4 ms per tree
(`docs/memory-model.md`), so seconds per node.

Evidence (`oliviadb-ops/tests/server.rs`, three processes of `oliviadb serve` killed with SIGKILL):
an idle program with an open unit of work and four programs inserting and syncing every
five inserts; after `kill -9` and a restart every acknowledged insert is there, every
insert of an unacknowledged unit of work is not, each program's error is retryable and
names what was lost, and the store checks clean online beside the restarted server.
Deaths placed right before and right after a sync point's commit (`OLIVIADB_SERVE_ABORT`) give
`UnitOfWork` and `SyncCommitted`, with the insert absent and present. A client dropped
with an uncommitted insert leaves neither the insert nor its lock behind.

Open: the Java binding still runs DL/I in the calling process (the C ABI reaches the server
through the local call path, `docs/integration.md`, "C ABI version 10"); the outcome record is one per session and is not removed (a
few dozen bytes per session ever seen).

## Reference: schemas and profiles (`oliviadb schema`, `oliviadb profile`) { #schemas-and-profiles-oliviadb-schema-oliviadb-profile }

The schema language (`aggregate`, the analogue of a DBD; `profile`, the analogue of a PSB)
and its JSON form are described in `spec/schema.md`. `oliviadb database` and `oliviadb psb` are
synonyms.

* `oliviadb schema check` reads `.olv` or JSON files and prints `file:line:col: message` per
  error (or one JSON document with `--json`; exit 3); `fmt` prints (or with `--write` rewrites) the file in the formatter's
  layout; `json` prints the canonical JSON.
* `oliviadb schema export --lib DIR...` prints the schema of DBDGEN and PSBGEN libraries: a
  migrated IMS database in the new form (every attribute the IR has no field for is kept in
  `ims` members, so nothing is lost). `--name NAME` is the name of the schema written (`schema NAME
  version 1`, default `imported`); it does not choose a database: every DBD and PSB under `--lib` is
  exported, so a library that holds two databases gives both (export one by giving `--lib` a directory
  with its DBD and PSBs only).
* `oliviadb schema plan NEW --against STORE|FILE` lists what the new version changes against
  the schema deployed in the store (or, before the first deployment, the store's DBD and
  PSB libraries given with `--lib`; or a schema file) and refuses breaking changes (exit
  3): a key part's type, order, direction or collation, a field number reused with another
  type, a field a profile names removed, a fixed segment length shortened, a discriminator
  changed or a value moved to another variant, a node type removed or moved to another
  parent, an aggregate removed, placement or partitioning changed, an index made unique.
  Allowed: new fields, new node types (they take a free code between their siblings'
  codes), new or redefined indexes (listed to build online), profiles, enum widening.
  The new version must be numbered above the deployed one.
* `oliviadb schema apply NEW --store DIR` plans and, when nothing breaks, records the schema
  (with every node type's code) as deployed, kept with the store's layout registry (so it
  is backed up and replicated like the layouts).
* `oliviadb profile check` gives every granted path its plan (key, key prefix, index,
  BM25 scan for a search grant, change stream; or one JSON document with `--json`). Other grants that would scan an aggregate
  fail (exit 3) unless they say `scan`.

