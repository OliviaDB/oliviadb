# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may break
compatibility; `spec/COMPATIBILITY.md` states the interface versions).

## [Unreleased]

## [0.1.1] - 2026-12-04

### Added
- The DL/I engine of a server (`oliviadb-dli-serve`): the programs of many clients on one DL/I
  system, a call that needs another program's lock waits until it is granted (program
  isolation), deadlocks end one program with BC (INIT STATUS GROUPB) or U0777, an optional lock
  wait limit ends the waiting program with U3310, a client that goes away is backed out.
  `oliviadb serve` runs on it unchanged.
- DL/I programs through the server (`spec/dli-programs.md`): `programs` in the server's `dli`
  section (grants per principal, a Unix socket, an optional lock wait limit) and the native
  protocol's frames `0x30` to `0x38`: schedule, calls, commit points, ends, the outcome of a
  commit point whose answer was lost, and the server's library. A connection that ends backs its
  programs out.
- C ABI 14, client mode of `liboliviadb_dli`: with `OLIVIADB_DLI_SERVER` (`host:port` over TLS,
  or `unix:/path`) or `oliviadb_connect`, programs' calls run in an `oliviadb-server` that holds
  the store, unchanged (CBLTDLI and the other entries, schedule, terminate, sync, backout);
  definitions are checked against the server's library; `oliviadb_is_remote`,
  `oliviadb_outcome` and `OLIVIADB_LOST` for a connection that ended; the JNI library's
  `connect`, `isRemote`, `outcome`. Additive: every version 13 function keeps its behaviour
  without a server.
- The image runs DL/I programs: `OLIVIADB_DLI_PROGRAMS`, `OLIVIADB_DLI_SOCKET`,
  `OLIVIADB_DLI_LOCK_TIMEOUT` (`docs/docker.md`).
- Tests from processes: a client killed in a unit of work is backed out; a server that dies at a
  commit point keeps exactly the committed work and answers DLI_OUTCOME after its restart.

### Changed
- Install docs, the DL/I quickstart and the SDK pages point at 0.1.1.

### Fixed
- A schema version that adds a node type before existing ones (without `code` lines) no longer
  moves the existing types' codes: the server records the deployed schema, with every type's
  code, in the transaction of the first write, and at start keeps those codes, gives a new type
  a free code between its siblings (as `oliviadb schema plan` reports), and refuses a schema
  whose changes the stored data cannot follow, naming them. Before, such a restart read the
  earlier data as corrupt (500).

## [0.1.0] - 2026-12-03

### Added
- DL/I databases over the network API, read only: a `dli` section in the server's
  configuration (`OLIVIADB_DLI_*` in the image), `GET /v1/dli/{path}` and native route
  `0x07 DLI` (`spec/native-protocol.md` 6.4): segments, subtrees and listings typed by the DBD's
  TYPE=, under view PSBs (SENSEG, SENFLD, ROWS, MASK); answers in the form of aggregate
  answers, so the clients read DL/I rows unchanged.
- Store lock (`spec/storage-format.md`, "Store lock"): a store has one opener at a time across
  processes; a second opener (a DL/I program, a command, a server) fails at once naming the
  holder's process id, and a killed holder leaves no lock. A server serving DL/I databases
  holds their stores while it runs.
- Relative updates: an update (`POST /v1/txn`, `PATCH /v1/aggregates/...`) takes `"add"`,
  numbers added to integer, decimal and float64 fields in the same transaction.
- Engine: memtable flushes and compactions on background threads, with documented
  backpressure limits (`max_immutable_memtables`, `l0_stop_trigger`).
- Benchmarks against PostgreSQL 16 (`bench/`, `docs/benchmarks.md`).

### Changed
- A commit no longer waits for a table write or a compaction; write stalls of hundreds of
  milliseconds are gone (`docs/benchmarks.md`, "Write stalls").
