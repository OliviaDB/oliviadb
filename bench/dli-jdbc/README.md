<!-- SPDX-License-Identifier: Apache-2.0 -->
# DL/I programs: OliviaDB against a DL/I-to-JDBC adapter over PostgreSQL

One Java program drives the same DL/I calls, on the same data, against three targets:

| target | what it is |
|---|---|
| `olivia-local` | OliviaDB's DL/I in the program's process: `liboliviadb_dli` through the Java binding (`com.olivia-db:oliviadb-dli`), the store a directory on the host |
| `olivia-server` | OliviaDB's DL/I server in a container (`compose.yml`, 4 CPUs, 2 GiB): the same binding in client mode (`OLIVIADB_DLI_SERVER`), the native protocol over TLS |
| `pg` | the reference DL/I-to-JDBC adapter below, over PostgreSQL 16.6 in a container with the same limits, tuned as `bench/postgres/postgresql.conf` (`fsync`, `synchronous_commit` on), TLS |

```sh
OLIVIADB_IMAGE=oliviadb:bench OLIVIADB_JNI_LIB=target/release/liboliviadb_dli_jni.dylib bench/dli-jdbc/run.sh
```

`run.sh` builds the program (Maven), starts both containers from empty volumes, loads the
same data into each target (not measured), and runs every workload at 1 and 16 programs in two
rounds, the second in the reverse order of targets. Results: `results/<date>.jsonl` (one line
per target, workload and program count), the environment in `.env`, the host's load and the
other containers' CPU before each target in `.load.jsonl`; `compare.py` prints the table and
**fails when two targets disagree on any call** (below). A trial: `BENCH_CUSTOMERS=400
BENCH_OPS=800 BENCH_PROGRAMS="1 4"`.

## The data

`lib/BANKDB.dbd`, a HIDAM database: CUSTOMER (200 bytes, key CUSTNO 10), ACCOUNT under it (120
bytes, key ACCTNO 12, a 15-digit balance), TXN under the account (80 bytes, key TXNNO 16).
50 000 customers with 2 accounts of 10 transactions each: 1 150 000 segments, about 100 MB of
segment data, far more than the CPU caches.

## The workloads

| workload | one operation | operations |
|---|---|---|
| `gu` | GU of a random customer by key | 40 000 |
| `gn-sweep` | unqualified GN through the whole database (each program its share of customers), each call timed | 1 150 001 calls |
| `gnp-dossier` | GU of a customer, then GNP until GE: its 2 accounts and 20 transactions | 10 000 |
| `online-mix` | 60 % `gu`, 20 % `gnp-dossier`, 20 % GHU of an account + REPL of its balance + sync point | 20 000 |
| `batch-update` | one program: GHN through every account (qualified on the segment type), REPL of its balance, a sync point every 1 000 (then a GU back to the account: a sync point ends the position) | 100 000 |

Operations are split over the programs; each program uses its own customers, so concurrent
updates give the same results on every target. Before measuring, each target makes one
untimed GN pass over the whole database (warm caches).

## The adapter (OliviaDB's own reference adapter)

No commercial DL/I-to-relational adapter we know of publishes its SQL mapping, so this is
OliviaDB's own reference adapter, written as a migration team would write one
(`DliJdbc.Jdbc`, `schema.sql`):

| DL/I | SQL |
|---|---|
| segment types | one table each, carrying its parents' keys; primary key the hierarchic path (`custno`, `acctno`, `txnno`), so every key and keyset read is an index range; keys in the C collation (bytewise, as DL/I compares sequence fields) |
| GU by key | one prepared `SELECT data ... WHERE` the full key |
| GHU | the same `... FOR UPDATE`, opening the transaction |
| GN (unqualified) | a keyset read in hierarchic order: `UNION ALL` of the three tables, each `WHERE (keys) > (position)`, `ORDER BY` the path, 64 rows a round trip; the following GNs are served from those rows |
| GN/GHN qualified on a segment type | the same on that table alone (`FOR UPDATE` for GHN) |
| GNP | the keyset read bounded by the parent the last GU established, 64 rows a round trip |
| REPL | a prepared `UPDATE` by the held segment's key, in the transaction |
| sync point | `COMMIT` |
| connections | one per program from a HikariCP pool |

Status codes follow the manuals: GE when nothing is found, GB at the end of the database, GA
when an unqualified GN or GNP crosses into a higher level (IMS Messages and Codes, Volume 4,
GC19-4243-03, "DL/I status codes"; Application Programming APIs, SC19-3647-04, "GN/GHN
call", "GNP/GHNP call").

## The check

Each program folds every call's status code, the segment name of a segment it returned and
the I/O area into a CRC per workload; `compare.py` requires the same CRC and the same number
of calls from every target. (The PCB's segment name after GE or GB is not compared.)

## What is measured

Per target, workload and program count: operations a second over the workload's wall time;
p50, p99 and p99.9 of the operation's latency; CPU per operation: the server container's
(`docker stats`, sampled about once a second) and the driving process's (the JVM's process CPU
time; for `olivia-local` it holds the engine too).

Durability is on everywhere, but the flush differs: `olivia-local` writes to the host's disk
and syncs with `F_FULLFSYNC` (macOS: the drive's cache written to stable storage), the two
containers sync inside Docker's Linux VM, whose disk decides what reaches the Mac's drive.
