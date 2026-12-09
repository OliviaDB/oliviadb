<!-- SPDX-License-Identifier: Apache-2.0 -->
# OliviaDB against PostgreSQL

The same bank data and the same operations, run against OliviaDB over its **native binary
protocol** (the recommended way to use it), over HTTP, and against PostgreSQL over its own
protocol, on the same machine; then every other protocol of the server, and DL/I programs
against a DL/I-to-JDBC adapter. Where OliviaDB is level or slower, the tables say so.
Measured on 2026-12-08 on `main` (two rounds each, durability on, warm caches); the raw
records are in `bench/published/2026-12-08/`.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/performance.svg"

<figcaption>Operations per second with 16 clients, mean of two rounds; both databases in
containers with 4 CPUs and 2 GiB each</figcaption>
</figure>

**In short:** over the native protocol OliviaDB reads a whole customer 1.8 times as fast as
PostgreSQL, is 1.1 times as fast on pages and level on lookups and ranges; payments are ahead
(see the note on disk speed below). **Over HTTP three things are slower than PostgreSQL:** the
customer's whole tree (0.55 times), pages (0.7 times) and storing an agent episode (0.7
times). HTTP got slower on these since the run of 2 December; the cause is not found yet.

## The method in plain words

Both databases got the same data (10,000 customers with their accounts, transactions and
cards), the same machine and the same limits: each ran in its own container with 4 CPUs and
2 GiB of memory, with TLS on, on the same Docker disk. Sixteen clients each sent one kind of
request as fast as the answers came back, for 20 seconds, and we counted the answers. Each
client turned every answer into text, so neither database got credit for an answer nobody
read. Everything ran twice, the second time in the opposite order, and each measured run
waited until the rest of the machine was quiet (another job's build is in the numbers
otherwise). The details are under [how it was measured](#how-it-was-measured).

## Results: native protocol and HTTP against PostgreSQL

Throughput in operations per second, 16 clients, rounds 1 and 2. The ratios are the means of
the two rounds.

| Workload | Native: round 1 / 2 | PostgreSQL: round 1 / 2 | Native ÷ PostgreSQL | HTTP: round 1 / 2 | HTTP ÷ PostgreSQL |
|---|---:|---:|---:|---:|---:|
| Read a customer: accounts, their last 100 transactions, the card (`dossier`) | **10,359** / **13,011** | 6,743 / 6,404 | **1.78×** | 3,865 / 3,383 | 0.55× |
| Payment: update a balance and insert a transaction (`payment`) | **4,976** / **7,297** | 1,233 / 6,549 | **1.58×** | 487 / 9,246 | 1.25× |
| A page of 50 customers (`page`) | 24,921 / 23,612 | 18,451 / 24,114 | 1.14× | 14,346 / 16,410 | 0.72× |
| Find a customer by card number (`lookup`) | 28,648 / 25,396 | 27,958 / 27,465 | 0.98× | 26,136 / 26,163 | 0.94× |
| One week of an account's transactions (`range`) | 24,101 / 25,615 | 27,506 / 23,595 | 0.97× | 24,064 / 22,966 | 0.92× |
| Shared counter, 16 counters (`counter`) | – | 7,105 / 2,521 | – | 8,460 / 10,811 | 2.00× |
| Agent memory: recall (`recall`) | – | 2,305 / 2,310 | – | 3,146 / 3,229 | 1.38× |
| Agent memory: remember, committed (`remember`) | – | 6,374 / 6,507 | – | 3,355 / 5,247 | 0.67× |

What the numbers say:

* **Reading a whole customer is 1.8 times as fast over the native protocol, and slower
  than PostgreSQL over HTTP.** The older 2 December OliviaDB figure was from the native
  protocol, not HTTP. The HTTP run in this table had a 44 ms p99 from Nagle's algorithm and
  delayed ACKs. Enabling `TCP_NODELAY` (`76fe70f`) lowered p99 to 11.7–12.7 ms in an A/B
  rerun without changing throughput. See the [benchmark notes](benchmarks.md#native-protocol-and-http-against-postgresql).
* **Payments depend on how fast the disk syncs, and that changed during the day.** Each
  commit is a sync of the log. In round 1 the Docker disk was slow while PostgreSQL and
  OliviaDB over HTTP ran (1,233 and 487 a second, p99 59 and 81 ms) and fast later; in round 2
  both were fast (6,549 and 9,246). Both databases always saw the same disk in the same
  minutes, but the table cannot say more than "ahead on a fast disk" (round 2: native 1.1
  times, HTTP 1.4 times).
* **Pages, lookups and ranges are level** over the native protocol (0.97 to 1.14). Over HTTP
  they are 5 to 28 % behind.
* **Counters and agent-memory recall are ahead over HTTP** (2.0 and 1.4 times); storing an
  episode is behind (0.67 times: p99 23 ms against 4 ms in round 1).
* Change data capture reads 77,000 changes a second against PostgreSQL's logical decoding at
  24,000 (3.2 times).

## Every protocol of one server

One server on this machine, TLS on every front end, the same bank data, 16 clients, 20 seconds
a run, two rounds (the second with a fresh server for each group, in the opposite order of
groups). Throughput is the mean of the two rounds; the full table with latencies and CPU per
operation is in [the lab notes](benchmarks.md#every-protocol-of-one-server-2026-12-08). The
native protocol and MCP come first, as everywhere in this documentation.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/protocols.svg"

<figcaption>Operations per second by protocol, logarithmic axis; the two primary protocols
are the first two bars of each group</figcaption>
</figure>

| Protocol | Get a customer by key | Page of 50 | Unique-index lookup | Committed write |
|---|---:|---:|---:|---:|
| **Native protocol** | **159,464** | **112,691** | **126,634** | 504 (864 / 145) |
| **MCP** (`tools/call`) | 84,308 | 34,720 | 82,903 | agent state 723 |
| DL/I, TCP | 98,215 | 1,697 | – | 1,070 |
| DL/I, Unix socket | 92,686 | 1,419 | – | 1,198 |
| SQL, data from an OliviaDB schema | 87,468 | **11** | **12** | – |
| SQL, data from a DBD/PSB | 108,520 | **106** | – | – |
| HTTP | 146,621 | 79,451 | 134,584 | 853 |
| Redis facade | 87,859 | – | – | 879 |

What the numbers say:

* **The native protocol is the fastest way in** for reads: 159,000 gets a second at 25 µs of
  server CPU each, p99 0.17 ms. MCP, the second primary protocol, does 84,000 gets a second at
  about 100 µs of server CPU per call (a JSON-RPC envelope per call), and an agent's page of 50
  at 35,000 a second.
* **Writes are bound by the log sync on every protocol** (about 500 to 1,200 a second here;
  a full flush of this host's disk costs 4.9 ms). The native protocol's round 2 was 145 a
  second while the disk was busy with other work (p99 146 ms), which is why its mean is low.
* **DL/I through the server: a call is fast, a page is slow.** A get is 98,000 a second; a
  page of 50 customers is 1,700 (a GU and 49 GN, 2.8 ms of server CPU), because every GN is a
  round trip.
* **SQL reads a customer by key at 87,000 to 108,000 a second, but a page and a lookup
  scan.** The projection answers equalities on leading key columns by a key read; `id > $1
  ... LIMIT 50` and a join through a lookup index read the whole table (11 to 12 statements a
  second at 1 s of server CPU each; 106 a second on a DBD/PSB). At the default `scan_rows`
  limit (100,000) these statements are refused with SQLSTATE 54000; the figures are with
  `"scan_rows": "unlimited"`.

## DL/I programs: OliviaDB and a DL/I-to-JDBC adapter on PostgreSQL

The usual way to move an IMS application to a relational database is to turn each segment
type into a table and to emulate the DL/I calls with SQL. We wrote such an adapter as a
migration team would (prepared statements, keyset reads in batches of 64 for GN and GNP, a
connection pool) and ran the same Java program, on the same bank database described by a DBD
(50,000 customers, 1.15 million segments), against it and against OliviaDB: in the
program's own process, and through OliviaDB's DL/I server in a container with the same
limits as PostgreSQL's. Every call returned the same status code and the same data on all
three. Measured on 2026-12-08, two rounds in opposite order.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-jdbc.svg"

<figcaption>Operations per second, round 1, 16 programs (the batch run: one program),
logarithmic axis</figcaption>
</figure>

**In short:** in the program's own process OliviaDB's key reads are 24 times as fast as the
adapter's and its batch update 14 times as fast. **Through the DL/I server and in a mix with
commits the adapter is faster:** the server is level with the adapter on a single key read
with one program and 0.3 to 0.9 times as fast on everything else, and the in-process mix with
commits is 0.2 to 0.4 times, because the host's full flush costs 4.9 ms per commit.

One program, operations a second (round 1 / round 2):

| Workload | OliviaDB in process | OliviaDB DL/I server | Adapter on PostgreSQL | Server ÷ adapter |
|---|---:|---:|---:|---:|
| GU of a customer by key | **112,679** / **89,861** | 4,052 / 4,004 | 4,047 / 4,089 | 0.99× |
| A customer's dossier: GU and 23 GNP | **8,430** / **8,027** | 1,403 / 1,350 | 1,568 / 1,620 | 0.86× |
| GN through the whole database (per call) | **215,549** / **209,223** | 73,426 / 77,627 | 88,177 / 83,868 | 0.88× |
| Online mix (60 % GU, 20 % dossier, 20 % update with commit) | 1,110 / 1,088 | 2,163 / 2,209 | **2,500** / **2,859** | 0.82× |
| Batch update, commit every 1,000 | **58,337** / **50,345** | 1,910 / 1,907 | 3,910 / 4,005 | 0.48× |

16 programs:

| Workload | OliviaDB in process | OliviaDB DL/I server | Adapter on PostgreSQL | Server ÷ adapter |
|---|---:|---:|---:|---:|
| GU of a customer by key | **600,451** / **715,770** | 22,181 / 22,033 | 27,508 / 27,675 | 0.80× |
| A customer's dossier: GU and 23 GNP | **50,718** / **66,972** | 5,341 / 5,883 | 12,309 / 12,242 | 0.46× |
| GN through the whole database (per call) | **1,323,757** / **1,578,178** | 252,061 / 298,565 | 852,794 / 862,978 | 0.32× |
| Online mix | 3,566 / 2,028 | 10,866 / 11,166 | **17,061** / **17,196** | 0.64× |

What the numbers say:

* **In process OliviaDB reads 24 times as fast as the adapter** with one program (9 µs a GU
  against 247 µs) and 24 times with 16: no network hop and no SQL. Dossiers are 5 times and
  sweeps 2 times as fast.
* **Through the DL/I server OliviaDB is level with the adapter on a lone GU and slower on
  everything else.** The server's CPU per GU is now 38 µs against PostgreSQL's 37 µs (it was 63
  against 31 before the server was changed to answer retrievals on the connection's own task),
  but each call is still one round trip while the adapter fetches 64 rows per round trip for
  GN and GNP, and a GNP-heavy dossier costs the server 177 µs against the adapter's 97 µs
  of PostgreSQL CPU. With 16 programs the gap widens (0.3 to 0.8 times).
* **The in-process online mix is slower than the adapter (0.2 to 0.4 times)**, and this
  comparison is not equal: the in-process store is on the host's disk, where each commit is
  a full flush (4.9 ms, measured with `F_FULLFSYNC`), while both containers sync to the Docker
  VM's disk (0.6 to 2.7 ms for an 8 KiB write in the probes below). Through the server, where
  both sides use the same VM disk, the mix is 0.8 times at one program and 0.6 at 16. With 16
  programs the in-process commits do not group well: 3,566 operations a second is about
  700 commits a second, 3 times one program's, with p99 of 26 ms.
* **The batch update is 14 times as fast in process and 0.5 times through the server:** the
  server answers GHN and REPL each in a round trip (two a record) at 102 µs of server CPU
  per record against the adapter's 38 µs.

The next fix, in order of the loss it explains: (1) client-mode read-ahead for held reads
(GHN/GHNP): the batch update and the update third of the mix wait for one round trip per
call; (2) the CPU of a GNP-heavy dossier through the server (read-ahead batches cost 177 µs a
dossier); (3) whether the in-process commit of 16 programs is serialised behind the engine
lock (3 times, not 16 times, one program's commit rate).

The exact mapping of every call, the CPU per operation and both rounds are in
[the lab notes](benchmarks.md#dli-programs-and-a-dli-to-jdbc-adapter-on-postgresql).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, run bench/dli-jdbc/run.sh with a short trial
    (BENCH_CUSTOMERS=400 BENCH_OPS=800 BENCH_PROGRAMS="1 4"), check that compare.py found no
    difference, and tell me which target was fastest for each workload.
    ```

## How it was measured

* **Machine.** Apple M3 Max, 14 CPUs given to Docker's VM (8 GiB); each database in its own
  container with 4 CPUs and 2 GiB of memory, both with data on named volumes on the same VM
  disk (PostgreSQL's `wal_sync_method` is `fdatasync`, the Linux default, as OliviaDB's log
  sync). PostgreSQL 16.6; OliviaDB from `main` plus the benchmark commits of branch
  `bench-final`. The load generator and the in-process DL/I runs are on the host.
* **A shared machine.** Another job was building on the host during part of the day (load
  averages up to 180 in the first attempt, which was thrown away). Every measured run of the
  final series first waited until the rest of the machine used less than 1.5 cores in three
  samples 5 s apart (`bench/quiet.sh`; the longest wait was 97 s), and each run records the
  load average and what it waited for. The Docker disk's sync speed still moved (the
  fsync probe, 300 synchronous 8 KiB writes on each data volume, took 0.09 to 0.9 s between
  passes); the probe's result is in each `.env` file and explains the payment rows.
* **Data.** 10,000 customers, 2 accounts each, 100 transactions per account, one card per
  customer (DL/I: 50,000 customers, 1.15 million segments).
* **Fair terms.** TLS on both sides. Both clients turn every field of every row or node
  into text with the same per-row allocations, so neither skips the work of reading the
  answer. 16 clients, one connection each, 20 s per run; two rounds in opposite order.
  OliviaDB's HTTP request-rate limits are off in the container (`OLIVIADB_HTTP_LIMITS=off`):
  the load generator is one address.
* **Equal answers.** The DL/I runs compare a checksum of every call's status and data on all
  three targets (`bench/dli-jdbc/compare.py` fails on a difference; none).
* **Statements.** PostgreSQL runs one SQL statement per operation (a `LATERAL` query for the
  dossier, keyset paging for pages); OliviaDB runs one request. The exact statements are in
  `bench/postgres/schema.sql` and `open/crates/oliviadb-bench`; the workloads are defined in
  the [lab notes](benchmarks.md#the-workloads).
* **Raw records.** `bench/published/2026-12-08/` in the repository: one JSON line per
  run with the client and server CPU per operation, the load before each run, and the
  environment.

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
