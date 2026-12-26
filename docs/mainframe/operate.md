<!-- SPDX-License-Identifier: Apache-2.0 -->
# Stage 8: Operate

After the cut-over, the databases need what they had on the mainframe: backups and recovery,
monitoring, a way through upgrades, and tuning. This page is the DL/I side of each; the
[operations](../operations.md) page has every command in full.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/backup.svg"

<figcaption>One command backs up while the server runs; a restore goes to a new directory, which the server is then started on</figcaption>
</figure>

**You run well when** every store has a nightly backup on another disk that has been restored
once as a test, a point-in-time log is sealed on a schedule, the monitoring alerts on a
frozen or unready server, and each upgrade starts with a backup.

## 1. Back up and check

<!-- test: guide-mainframe/80-operate.sh -->
```sh
# Every night, beside the running server: a checked copy of every store.
oliviadb backup --store plant --map ORDDB=orders --out nightly-1 > nightly-1.txt
grep -q '^backup at version' nightly-1.txt && echo "nightly backup: written and checked"
# Every week, or after an incident: read every block of a copy.
oliviadb check --store plant --lib lib --online --ascii > check.txt
grep '^result' check.txt
# The DL/I server's counters (round trips, read-ahead), for the monitoring system.
curl -fsS --cacert server.pem -H "Authorization: Bearer $(cat migration-key)" \
  https://localhost:8443/v1/admin/stats > stats.json
grep -q '"dli_server"' stats.json && echo "DL/I server statistics: present"
# Seal the log kept since the cut-over baseline (owners stopped), then end the retention.
sh server-stop
oliviadb pitr archive --store plant --map ORDDB=orders --backup pitr-base --out pitr-log > /dev/null
oliviadb pitr end --store plant --map ORDDB=orders --backup pitr-base
sh server-start
```

<!-- test: guide-mainframe/80-operate.out -->
```text
nightly backup: written and checked
result: clean (0 errors, 0 warnings)
DL/I server statistics: present
WAL retention disabled
```

* **`oliviadb backup --store DIR [--map DBD=DIR]... --out DIR`** copies every store while the
  server keeps writing, opens the copy, recovers it and checks it; `BACKUP.json` records the
  version and any problem (a backup with problems is refused by `restore`). Name every store:
  `--map` for each database in a store of its own. Keep backups on another disk or site;
  `--link` (hard links to the tables) is a fast local snapshot that protects against nothing
  that damages those files.
* **`oliviadb restore --backup DIR --store NEW [--map DBD=NEW]... [--at VERSION]`** restores
  into new directories; `--lib DIR` then checks the restored databases (not for an HDAM
  database with the installation's module, which the command cannot open: check that one
  through a server started on the restored stores). Restore a backup into a scratch directory
  once, as a test, before you rely on it.
* **`oliviadb check --store DIR --lib DIR --online`**: every block, index entry and logical link
  of a copy, beside the running server. Exit 0 clean, 1 warnings or it could not run, 2 wrong usage,
  3 errors.
* The server's own data directory (`dir`: keys, agent memory, native aggregates) is backed up
  with `oliviadb backup --server-dir`; DL/I stores with `--store`. A server with both needs both.

## 2. Recover to a point in time

A backup restores the state of one night. To undo a bad batch run without losing the rest of
the day, keep the write-ahead logs from a baseline (`oliviadb pitr begin`, taken at the
cut-over) and seal them on a schedule (`oliviadb pitr archive`); `oliviadb pitr restore
--backup BASE --log LOG --at VERSION --out NEW` (or `--timestamp-ms`) rebuilds any version
between the baseline and the last seal into a new directory, and `oliviadb pitr verify`
compares a restored copy with a reference. `begin`, `archive` and `end` need the stores' owners
stopped for a moment. Allow disk for every log write since the baseline; the recovery point
after a disk failure is the last seal. The rehearsal ends the retention with `pitr end`, which
prints `WAL retention disabled`; in production you keep it on and take a new baseline from
time to time. The whole procedure, with a rehearsal of a restore: [recover to a point in
time](../operations.md#recover-to-a-point-in-time).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write scripts/dli-backup.sh for our DL/I stores: a
    nightly oliviadb backup --store with every --map (then oliviadb restore --backup DIR --verify-only) of the server's dli.databases into a
    dated directory on /backup, kept 30 days, and a weekly oliviadb check --online. Add the
    point-in-time log: seal it with oliviadb pitr archive in the nightly window (server
    stopped for it) and a monthly new baseline. Then restore last night's backup into a
    scratch directory, start a server on it on another port and run one report job against it.
    ```

## 3. High availability (OliviaDB Enterprise)

A primary, a standby and a witness keep serving when a machine fails, with no acknowledged
write lost while the disks [keep what they confirmed](../ha.md#lost-log-end); it is OliviaDB Enterprise's `oliviadb-ha-node` ([high availability](../ha.md)).
That page describes the pair for the server's own data (agent memory, native aggregates) and
the SQL projection on the standby; it does not describe DL/I programs running on a pair. Plan
DL/I stores on one node with backups and point-in-time recovery, and ask for the pair's DL/I
support before you count on it. A DL/I server that dies loses no acknowledged sync point: the
programs see the connection end, their open units of work are backed out, and after a
restart a program can ask whether its last sync point committed ([when the DL/I server process
dies](../operations.md#when-the-server-process-dies)); run the server under a supervisor that
restarts it.

## 4. Monitor

| Watch | How | Alert when |
|---|---|---|
| The process is alive | `GET /healthz` | no answer; `"frozen"` (writes refused after an I/O or checksum error) |
| It should get traffic | `GET /readyz` | 503 |
| Requests, statuses, transactions | `GET /metrics` (Prometheus text, an `admin` key) | errors rise |
| DL/I calls | `GET /v1/admin/stats`, section `dli_server`: `requests` (round trips), `calls`, `commits`, `read_aheads`, `ahead_unused`, `lock_wait_ns` | lock waits grow; round trips per call rise |
| Per program, PCB and function, with status codes | `oliviadb stats --server ADDR` (the standalone `oliviadb serve`) | a status that was rare becomes frequent |
| Slow requests | `OLIVIADB_SLOW_REQUEST_MS=50` on the server | lines on standard error |
| DL/I program frames | `OLIVIADB_DLI_TRACE=1` on the server, while you look | |

A **write freeze** (after an I/O error on a log or table, or a block that fails its checksum)
stops every write and lets reads go on; DL/I sync points are refused, retryable, and their
units of work backed out. Check the storage, then lift it: [write
freeze](../operations.md#write-freeze). What to alert on in full: [operations,
monitor](../operations.md#monitor).

## 5. Upgrade

1. Read the release notes ([release notes](../release-notes.md)) for a step of its own.
2. **Back up first**: every DL/I store (`oliviadb backup --store ... --map ...`) and the server's
   directory (`--server-dir`). DL/I stores keep their format across releases; the server's
   directory carries a format mark (`memory/FORMAT`) that 0.5.0 raises, after an automatic
   backup ([upgrading to 0.5.0](../upgrade-0.5.md)).
3. Stop the server, replace the binaries and `liboliviadb_dli`, start it, check `/readyz` and
   run one report job.
4. Programs need no rebuild: the C ABI only adds functions, and a program built for an older
   version keeps working.

If it fails, restore the backup of step 2 into new directories and start the previous release
on them. Never start an older release on directories a newer one has run on.

## 6. Tune

**Fewer round trips through the server.** Every DL/I call through a server is a round trip.
Three mechanisms cut them without changing what a program sees (the same statuses, data and
locks): read-ahead of a walk (GN, GNP, GHN, GHNP), the whole database record after a GU, and
call patterns the library learns (a GU followed by GNPs of several types, sent as one
request). All are on by default:

| Switch | Where | Effect |
|---|---|---|
| `OLIVIADB_DLI_READ_AHEAD=N` | library | the most calls asked for at once (1024 by default); `0`: no read-ahead of any kind |
| `OLIVIADB_DLI_RECORD_PREFETCH=0` | library (connect option `record_prefetch`) | never ask for the record after a GU |
| `OLIVIADB_DLI_PATTERN=0` | library (connect option `pattern`) | learn and send no call patterns |
| `dli.programs.record_prefetch_bytes` | server | the most bytes of one record sent ahead (262144); `0` turns the server's side off |
| `dli.programs.pattern_bytes` | server | the most bytes of one pattern's results (262144); `0` off |

How each works and when it does not apply: [fewer round
trips](../dli-quickstart.md#fewer-round-trips-read-ahead-and-the-whole-record).

**In process when a step owns its data.** A batch step that alone updates a database it holds in
a store of its own runs fastest in process: no round trips at all.

**Memory.** One block cache serves every tree of the server (`cache_mb` in its configuration,
`OLIVIADB_CACHE_MB` in the image); give it the working set of the databases the online
programs read.

**Data set groups** (segment types stored apart, so a walk over one type reads only its
blocks) are declared with `DATASET` statements and take effect at a load
([storage layout](../storage-layout.md)).

**What was measured.** On the [evidence page](../performance.md), with the same Java program
and the same calls against OliviaDB and against a DL/I-to-JDBC adapter on PostgreSQL 16.6, the
status, segment name and I/O area of every call checked equal, and full durability on both
sides (ratios are OliviaDB's operations per second divided by PostgreSQL's):

* DL/I programs in their own process (50,000 customers, 1 program, the adapter over a network
  hop and the library with none, so not an equal-terms server comparison): GU of a customer by
  key 22 to 28; batch update 13 to 15.
* DL/I programs through the server, 100 M segments, both servers at 4 CPUs, 384 MB of memory
  and a 128 MB cache: the whole record after a GU 2.2 to 6.1 (round-trip time 0, 1 and 2 ms, 1
  and 16 programs, median of 3); a deep dossier of about 2,600 calls over 12 segment types 1.9
  to 10.9. Both were measured on development builds before 0.5.0 (2026-12-13 and 14).

The conditions of each figure are on that page; measure your own programs before you plan on
a number.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, set up monitoring for our DL/I server: /healthz and
    /readyz checks, a Prometheus scrape of /metrics with an admin key, and a job that reads
    the dli_server section of /v1/admin/stats every minute and alerts when lock_wait_ns or
    the round trips per call rise. Then run our three heaviest batch jobs with read-ahead on
    and off (OLIVIADB_DLI_READ_AHEAD=0) and report their elapsed times and round trips.
    ```

Next: [stage 9, open the data](new-apps.md).
