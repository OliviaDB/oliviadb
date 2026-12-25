<!-- SPDX-License-Identifier: Apache-2.0 -->
# Evidence: OliviaDB against PostgreSQL

This page shows selected workloads where OliviaDB is ahead of PostgreSQL by about 1.5 times or
more, with the conditions of each figure and a link to the lab notes ([benchmarks](benchmarks.md))
that hold the method, the raw records (`bench/published/`) and the full measurements of every
workload. It is not a claim about every workload. Every figure on this page was measured.

**How to read the ratios.** Every ratio here is *OliviaDB operations per second divided by
PostgreSQL 16 operations per second* on the same workload, the same data and the same
machine, each in its own container with the same limits, with **full durability on both
sides**: PostgreSQL with `fsync`, `synchronous_commit` and `full_page_writes` on, OliviaDB
acknowledging a write only after its log is synced. Above 1.00 OliviaDB is ahead. The
medians are of 3 runs unless a row says 2 or one. All runs are on one Apple M3 Max laptop with
Docker's Linux VM; the host's load before each run is in the raw records, and the lab notes
say where it was not quiet.

**Which builds.** These are measurements of December 2026 development builds, not of 0.7.0, and
they were not repeated on it: the figures of 2026-12-08 are of the build that became 0.3.0, those
of 2026-12-13 and 2026-12-14 of builds between 0.4.0 and 0.5.0. Each section gives its date.

## Where OliviaDB is ahead

### DL/I programs through the server, 100 M segments

A bank of 100,081,873 segments (1.17 million customers), both servers at 4 CPUs, 384 MB of
memory and a 128 MB cache, so the data is many times the memory. The same Java
program runs against OliviaDB's DL/I server (through the JNI client library, TLS) and against
a DL/I-to-JDBC adapter on PostgreSQL 16.6; the status, segment name and I/O area of every call
are checked equal. Round-trip time added to every reply: 0, 1 or 2 ms, as the row says. Cold
means the container was restarted and the page cache dropped first.

Selected workloads; the full measurements, with every other workload, are in the [lab notes](benchmarks.md).

| Workload | Conditions | OliviaDB ÷ PostgreSQL | Details |
|---|---|---|---|
| Whole database record by GNP (86 calls) | cold, RTT 0, 1 and 16 programs; build before 0.5.0 (2026-12-14) | 3.5 and 2.1 (default layout); 3.1 and 1.9 with data set groups | [dsg-050b](benchmarks.md#data-set-groups-the-cells-at-100-m-segments-dsg-050b-image-oliviadbdsg50b-exclusive-window) |
| Whole record after a GU | RTT 0, 1 and 2 ms, 1 and 16 programs; median of 3; build before 0.5.0 (2026-12-13) | 2.2 to 6.1 | [prefetch-050](benchmarks.md#adaptive-read-ahead-windows-and-the-whole-record-after-a-gu-2026-12-13-prefetch-050) |
| Deep dossier (about 2,600 calls, 12 segment types) | RTT 0, 1 and 2 ms (pattern-050: 0 and 1), 1 and 16 programs; 3 runs (pattern-050: 2); builds before 0.5.0 (2026-12-13, 14) | 1.9 to 10.9 | [prefetch-050](benchmarks.md#adaptive-read-ahead-windows-and-the-whole-record-after-a-gu-2026-12-13-prefetch-050), [pattern-050](benchmarks.md#call-patterns-a-dossier-of-several-segment-types-in-one-request-2026-12-14-pattern-050) |
| Large sweep by GN (10 M calls) | cold, RTT 0, 1 program | 2.5 | [round 12](benchmarks.md#in-network-harness-deep-dossier-large-sweeps-2026-12-13-round-12-exclusive-window) |

Compare ratios inside one window: the absolute rates of PostgreSQL moved a lot between windows.

### DL/I programs in their own process, against a DL/I-to-JDBC adapter on PostgreSQL

The two ways a DL/I program can run after it leaves the mainframe: with OliviaDB's DL/I library
in the program's own process (`liboliviadb_dli`, no network), or through a DL/I-to-JDBC adapter
on PostgreSQL 16.6, the usual migration path. The same Java program and the same calls ran on
both, and the status, segment name and I/O area of every call are checked equal. Measured
2026-12-08, 50,000 customers, 1 program, two rounds (the second in reverse order).

| Workload | OliviaDB in process, ops/s (round 1, 2) | Adapter on PostgreSQL, ops/s (round 1, 2) | Ratio |
|---|---|---|---|
| GU of a customer by key | 112,679 and 89,861 | 4,047 and 4,089 | 22 to 28 |
| Batch update | 58,337 and 50,345 | 3,910 and 4,005 | 13 to 15 |

Ratios are computed from the raw rates, round by round: GU 27.8 and 22.0, batch update 14.9 and
12.6. Conditions: durability is on on both sides, and the adapter reaches PostgreSQL over a
network hop, while the library has none. The in-process commits flush the host's
drive (4.9 ms a full flush). This is not an equal-terms server comparison; that is the 100 M
table above. Raw records: `bench/published/2026-12-08/dli-jdbc.jsonl`; every row and the method:
[benchmarks.md](benchmarks.md#dli-programs-and-the-adapter-second-run-2026-12-08).

### Native protocol, 10,000 customers

Both servers in containers of 4 CPUs and 2 GiB, TLS on, durability on, 16 clients, 20 s closed
loops, two rounds in opposite order, both clients turning every field into text (measured
2026-12-08; the mean of the two rounds).

| Workload | Native ÷ PostgreSQL | Details |
|---|---:|---|
| Read a customer: accounts, their last 100 transactions, the card (`dossier`) | **1.78** (11,685 against 6,573 operations a second) | [native protocol](benchmarks.md#native-protocol-and-http-against-postgresql) |

A whole customer is 10 KB on the wire over the native protocol against 30 KB from PostgreSQL
(the client's received bytes per operation in the raw records).

### Every protocol of one server

One server on the host (macOS, durability on), every front end on loopback with TLS, the bank
as native aggregates (10,000 customers), 16 clients, 10 s per cell, **median of 3** (2026-12-13,
proto-perf-2; the host's one-minute load was 7 to 14, so these are indicative, not an empty
host). Operations per second:

| Protocol | Get a customer by key | Page of 50 | Unique-index lookup |
|---|---:|---:|---:|
| **Native protocol** | **157,725** | **109,248** | 145,116 |
| **MCP** (`tools/call`) | 130,499 | 38,191 | 118,566 |
| SQL, data from an OliviaDB schema | 145,419 | 51,046 | 141,256 |
| SQL, data from a DBD/PSB | 118,696 | 12,500 | – |
| HTTP | 146,875 | 80,237 | 136,160 |

Measured on 2026-12-08 and not repeated since: DL/I through the server, TCP, 98,215 gets a
second and 1,697 pages (a GU and 49 GN, one round trip each); the Redis facade, 87,859 gets a
second. The SQL and MCP pages were measured before the later change to their page reads, and the figures are
those of that measurement. [Details](benchmarks.md#protocol-medians-before-and-after-2026-12-13-proto-perf-2).

### The distributed engine is a preview, with no performance claim

The range-partitioned multi-Raft engine in OliviaDB Enterprise is an experimental preview that
runs on one host. This page quotes no
numbers for its throughput, latency or scaling. What it does and what its tests show is on the
[Enterprise page](enterprise.md).

## Details

### In process, and the adapter on PostgreSQL

Moved up to [DL/I programs in their own process](#dli-programs-in-their-own-process-against-a-dli-to-jdbc-adapter-on-postgresql).

### The native protocol, 2026-12-08

Over the native protocol the p99 of the customer read was 6.3 and 3.1 ms in the two rounds.

### How it was measured

* **Machine.** Apple M3 Max, 14 CPUs given to Docker's VM; each database in its own container
  (4 CPUs and 2 GiB for the 10,000-customer series, 4 CPUs and 384 MB for the 100 M DL/I
  series, with the data on named volumes on the same VM disk). PostgreSQL 16.6; its
  configuration, `bench/postgres/postgresql.conf`, has `fsync`, `synchronous_commit` and
  `full_page_writes` on, `wal_sync_method` the Linux default as OliviaDB's log sync.
* **Shared machine.** Other work ran on the host at times. Every run records the load average
  before it and the cells say when a window was exclusive; the lab notes name the runs that
  were not quiet.
* **Fair terms.** TLS on both sides in the 10,000-customer series; both clients turn every
  field of every answer into text. The DL/I runs compare a checksum of every call's status and
  data on both targets and fail on a difference.
* **Statements.** PostgreSQL runs one SQL statement per operation; the exact statements are in
  `bench/postgres/schema.sql`, the workloads in the [lab notes](benchmarks.md#the-workloads).
* **Raw records.** `bench/published/` in the repository: one JSON line per run with the client
  and server CPU per operation, the load before each run and the environment.

!!! agent "Ask your agent"
    ```text
    Rerun the OliviaDB against PostgreSQL comparison on this machine with bench/run.sh
    (TARGETS="pg olivia olivia-native", then ORDER=alt for a second round), build the table of
    docs/performance.md from bench/results with bench/table.py, and tell me which ratios
    moved by more than 5 % and whether the host was busy during those runs (the .load.jsonl
    file).
    ```

The measurements of every workload, run by run, are in the [lab notes](benchmarks.md).

### A qualified GU in a long unit of work (0.6.1)

A program that inserts for a long time without a sync point and reads back with a qualified GU of a dependent used to pay, per read, for the number of its own uncommitted inserts: the check for another program's pending insert walked the caller's own entries. They are kept per program now, so the check costs the number of other programs. Measured in process (the load of the issue: PART with 6 STOCK and 3 DESC, a `GU PART(key) DESC` after each DESC insert, one sync point at the end): 1,000 roots took 125 ms before and 55 ms after; 4,000 roots took 1,995 ms before (16 times for 4 times the roots) and 12,000 roots take 667 ms after (12 times for 12 times). The test `pending_between_does_not_walk_the_callers_own_inserts` in `oliviadb-dli` counts the work. Refs OliviaDB/oliviadb#490
