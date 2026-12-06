<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# OliviaDB against PostgreSQL

The same bank data and the same five operations, run against OliviaDB over its native
protocol and against PostgreSQL over its own, on the same machine. Where the two are level,
the table says so.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/performance.svg"

<figcaption>Operations per second with 16 clients, round 1 of the table below; the right
column is OliviaDB's throughput divided by PostgreSQL's</figcaption>
</figure>

**In short:** reading a whole customer is twice as fast in OliviaDB, a payment 1.4 times as
fast, and pages, ranges and lookups are level with PostgreSQL.

## The method in plain words

Both databases got the same data (10,000 customers with their accounts, transactions and
cards), the same machine and the same limits: each ran in its own container with 4 CPUs and
2 GiB of memory, with TLS on. Sixteen clients each sent one kind of request as fast as the
answers came back, for 20 seconds, and we counted the answers. Each client turned every
answer into text, so neither database got credit for an answer nobody read. We ran
everything twice, the second time in the opposite order, and checked that both databases
returned the same accounts, transactions and cards. The details, and the raw records, are
under [how it was measured](#how-it-was-measured).

## Results

Throughput in operations per second, 16 clients, two rounds. The ratio is OliviaDB's
throughput divided by PostgreSQL's; p99 latencies are in milliseconds.

| Workload | Round 1: OliviaDB / PostgreSQL | Ratio | p99 OliviaDB / PostgreSQL | Round 2: OliviaDB / PostgreSQL | Ratio |
|---|---:|---:|---:|---:|---:|
| Read a customer: accounts, their last 100 transactions, the card (`dossier`) | 13,568 / 6,782 | **2.00×** | 2.95 / 6.20 | 13,316 / 6,790 | **1.96×** |
| Payment: update a balance and insert a transaction (`payment`) | 9,776 / 6,852 | **1.43×** | 3.03 / 3.56 | 9,411 / 6,888 | **1.37×** |
| One week of an account's transactions (`range`) | 28,128 / 27,976 | 1.01× | 1.02 / 1.07 | 28,290 / 25,454 | 1.11× |
| A page of 50 customers (`page`) | 24,934 / 24,512 | 1.02× | 1.31 / 1.39 | 23,691 / 23,735 | 1.00× |
| Find a customer by card number (`lookup`) | 28,698 / 29,169 | 0.98× | 0.99 / 0.97 | 28,514 / 27,078 | 1.05× |

What the numbers say:

* **Reading a whole customer is twice as fast.** OliviaDB reads the customer's tree as one
  key range and sends it in about 10 KB; PostgreSQL's answer to the same question is about
  30 KB of rows. Each client also spends less CPU on the answer: 155–160 µs against 211 µs.
* **Payments are 1.4 times as fast.** A relative update (`"add"`) and the insert commit in
  one transaction without a read.
* **Pages, ranges and lookups are level.** These are what PostgreSQL's indexes are built
  for; OliviaDB matches them, using less server CPU per page (43–46 µs against 71–73 µs).

## DL/I programs: OliviaDB and a DL/I-to-JDBC adapter on PostgreSQL

The usual way to move an IMS application to a relational database is to turn each segment
type into a table and to emulate the DL/I calls with SQL. We wrote such an adapter as a
migration team would (prepared statements, keyset reads in batches of 64 for GN and GNP, a
connection pool) and ran the same Java program, on the same bank database described by a DBD
(50,000 customers, 1.15 million segments), against it and against OliviaDB: in the
program's own process, and through OliviaDB's DL/I server in a container with the same
limits as PostgreSQL's. Every call returned the same status code and the same data on all
three.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-jdbc.svg"

<figcaption>Operations per second, round 1, 16 programs (the batch run: one program),
logarithmic axis</figcaption>
</figure>

**In short:** in the program's own process OliviaDB's key reads are 24 times as fast as the
adapter's with one program and its batch update 13 times as fast; with 16 programs, sweeps
and dossiers, and everything through the DL/I server, the adapter on PostgreSQL is faster.

| Workload (operations a second) | OliviaDB in process, 1 / 16 programs | OliviaDB DL/I server, 1 / 16 | Adapter on PostgreSQL, 1 / 16 |
|---|---:|---:|---:|
| GU of a customer by key | **111,516** / **70,219** | 3,442 / 18,994 | 4,584 / 28,128 |
| A customer's dossier: GU and 23 GNP | **8,460** / 4,760 | 151 / 828 | 1,934 / **12,539** |
| GN through the whole database (per call) | **219,620** / 120,672 | 3,634 / 19,926 | 148,165 / **991,559** |
| Online mix (60 % GU, 20 % dossier, 20 % update with commit) | 1,113 / 1,042 | 878 / 2,960 | **2,796** / **17,175** |
| Batch update, commit every 1,000 (one program) | **56,480** | 1,790 | 4,155 |

What the numbers say:

* **In process, one program reads 24 times as fast** (8 µs a GU against 214 µs): no network
  hop and no SQL. The owner's estimate of "about 8 times" holds there, and only there.
* **Through the DL/I server OliviaDB is slower than the adapter.** Each DL/I call is one
  round trip, while the adapter fetches 64 rows per round trip for GN and GNP, and the
  server spends about 60 µs of CPU per call against PostgreSQL's 31 µs per statement.
* **With 16 programs in one process the engine's lock limits OliviaDB**: dossiers and
  sweeps fall below the adapter's.
* **Commits per unit of work favour PostgreSQL**: OliviaDB flushes each sync point on its own
  with the drive's cache (4 ms here), PostgreSQL groups commits and flushes inside Docker's VM.

The exact mapping of every call, the CPU per operation and both rounds are in
[the lab notes](benchmarks.md#dli-programs-and-a-dli-to-jdbc-adapter-on-postgresql).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, run bench/dli-jdbc/run.sh with a short trial
    (BENCH_CUSTOMERS=400 BENCH_OPS=800 BENCH_PROGRAMS="1 4"), check that compare.py found no
    difference, and tell me which target was fastest for each workload.
    ```

## How it was measured

* **Machine.** Apple M3 Max; each database in its own Docker container with 4 CPUs and
  2 GiB of memory. PostgreSQL 16.6; OliviaDB from source at `d56e6db`.
* **Data.** 10,000 customers, 2 accounts each, 100 transactions per account, one card per
  customer.
* **Fair terms.** TLS on both sides. Both clients turn every field of every row or node
  into text with the same per-row allocations, so neither skips the work of reading the
  answer. 16 clients, one connection each, 20 s per run; two rounds in opposite order.
* **Equal answers.** The dossiers were compared for 8 customers and the ranges for 40
  account weeks: OliviaDB returns PostgreSQL's accounts, transactions and cards.
* **Statements.** PostgreSQL runs one SQL statement per operation (a `LATERAL` query for the
  dossier, keyset paging for pages); OliviaDB runs one request. The exact statements are in
  `bench/postgres/schema.sql` and `open/crates/oliviadb-bench`; the workloads are defined in
  the [lab notes](benchmarks.md#the-workloads).
* **Raw records.** `bench/published/2026-12-03/equal/` in the repository: one JSON line per
  run with the client and server CPU per operation and the bytes on the wire, and the host
  load during each round.

!!! agent "Ask your agent"
    ```text
    Rerun the OliviaDB against PostgreSQL comparison on this machine with bench/run.sh
    (TARGETS="pg olivia-native", then ORDER=alt for a second round), build the table of
    docs/performance.md from bench/results with bench/table.py, and tell me which ratios
    moved by more than 5 % and whether the host was busy during those runs (the .load.jsonl
    file).
    ```

How the numbers got here, run by run, including the runs where PostgreSQL was ahead and
what was changed in response, is in the [lab notes](benchmarks.md).
