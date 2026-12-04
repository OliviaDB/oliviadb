# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may break
compatibility; `spec/COMPATIBILITY.md` states the interface versions).

## [Unreleased]

### Added
- Storage engine (`oliviadb-core`): a tree's stored versions read in pages of bounded size
  (`VersionCursor`, `Db::next_versions`: key order, each key's versions newest first, up to
  the version the reading started at, while the tree goes on committing and compacting), and
  a bulk load of such a reading into an empty tree (`Db::bulk_load`, `BulkLoad::add`,
  `Db::finish_bulk_load`) that writes last-level tables as they fill and installs them in one
  manifest edit, with the source's newest version and garbage collection watermark: a
  tree's history copied in memory bounded by one page and one table, not the history.
- Transactions across records (spec `schema.md` 6.2): a transaction is all or none and
  serialisable over any records of the database its profile may write; a transfer between
  two customers is one transaction. `txn scope cross` is allowed for services (`max N
  records`, `on (A, B)`), for agents only through `propose` (`schema check` names it);
  `Guard::txn` enforces the scope (403), the bound (413 `txn-too-large`) and `on` (403). The
  server's `txn_limits` (16 records by default, at most 256, 4 MiB written; 413) and the
  `cross_txn` kill switch (spec `server-limits.md` 7), an audit entry per committed
  several-record transaction, and the `oliviadb_txn_*` metrics. The banking guide makes the
  transfer between customers one transaction (the saga stays for transfers to other banks).
- Elle (`tools/elle`): a workload of list-append and rw-register transactions over 1 to 4
  records through `POST /v1/txn`, checked by elle-cli at a pinned, checksummed release for
  serializable and strict serializable, with the mutation proof; nightly.

### Security
- SQL projection (`oliviadb-sql-server`): at most `max_connections` connections (default 100;
  one more is refused with SQLSTATE 53300 without a thread), optionally
  `max_connections_per_address`; a client that has not authenticated within
  `auth_timeout_ms` (default 60 s) is disconnected however slowly it sends; messages before
  authentication are at most 10,000 bytes; a message's buffer grows with the bytes that
  arrive instead of being allocated at its declared length; `idle_timeout_ms` closes idle
  sessions (default off).
- Watches and event streams (`oliviadb-server`, `oliviadb-mcp`): a watch keeps its latest
  1000 events (`first` in its answer is the position of the oldest kept, and stream ids are
  positions among every event); a watch not read for an hour is deleted; a principal holds at
  most 16 watches and the server 1024 (one more is 429), each naming at most 64 entities or
  paths; at most 8 event streams per principal and 256 in all (one more is 429). The
  server's `watch_limits` and `stream_limits` set them (spec `server-limits.md`).
- Local DL/I call path (`oliviadb serve --local`): the socket, the slot directory and the
  slot files are created 0600/0700/0600 whatever the umask (the socket is bound inside the
  private directory and moved into place), and each connection's peer credentials are
  checked: the server's own user, `--local-allow-uid` users and `--local-group` members only.
- OAuth: the issuer's JWKS file (`jwt.jwks_file`) is read again when a second has passed since
  it was last read, so a key removed from it is refused and a new key accepted without a
  restart; a file that cannot be read or parsed leaves the keys as they were.
- Restore (`oliviadb restore`): a store directory named in `BACKUP.json` must be one plain
  name inside the backup (no `..`, separators or absolute paths), must be a real directory
  there (not a symbolic link), and may hold regular files only; anything else refuses the
  backup before anything is written.
- `GET /metrics` needs a credential with the admin profile (401 without one, 403 without the
  profile): request counts by route show which APIs are used and when. `/healthz`, `/readyz`
  and `/v1/openapi.json` stay unauthenticated.
- Opening a store: the write-ahead logs and the manifest are read record by record, never
  whole; a record that claims more bytes than its file has left is not a record (a torn tail,
  or corruption when a valid record follows), and a long record's checksum is computed before
  its buffer is allocated. `CURRENT` longer than 4 KiB is corruption. A table whose footer or
  index places the index, a block or a filter partition outside the file (sums checked for
  overflow) is corruption, not a read of that size. A sparse multi-gigabyte file or a crafted
  length no longer makes the server allocate the size it claims.

### Changed
- `spec/` re-pinned: `server-limits.md` states the limits above (their defaults, settings and
  answers); the OpenAPI document gives 429 on `POST /v1/watches` and on event streams, and
  `first` and 404 on `GET /v1/watches/{id}`.

## [0.1.3] - 2026-12-04

No changes to the server, the `oliviadb` command or `liboliviadb_dli` (C ABI 14); released in
lockstep with the Java client fix (`oliviadb-client` 0.1.3: an insert of a node whose key has
several parts sent the parts out of their declared order in about every other JVM run, and the
server refused it with 422).

### Changed
- Docs: typed Java code needs `oliviadb-client` 0.1.3 or later; install pages, Maven
  coordinates and archive names at 0.1.3; the Java examples whose HTTP client needs a trust
  store say how to make it.
- `spec/` re-pinned at oliviadb-spec release-0.1.3 (the compatibility row).
- `tools/release-smoke`: the DL/I server's certificate is an end-entity one, and the Java
  examples run as the page says.

## [0.1.2] - 2026-12-04

### Added
- Typed code (`spec/sdk-dsl.md`): `oliviadb codegen FILE --lang rust|ts|python|java --out DIR
  [--profile NAME]` writes a model per node type, keys, typed paths, patches and the
  operations a profile grants (a call it does not grant does not compile), on the SDK runtimes
  of the same release (`oliviadb::dsl` and the Java, TypeScript and Python equivalents).
  `oliviadb schema client FILE --lang L --profile NAME` is codegen for one profile; the
  method-per-grant generator of 0.1.1 is gone.
- Watch in the typed code: a watch grant's change stream as models, over HTTP and the native
  protocol.
- Typed code reads nodes written under an older layout of their type by field number: the
  writer layout from the native protocol's descriptor or from the new route
  `GET /v1/layouts/{id}`; a field whose type conflicts is refused, naming it and both types.
- A get grant of a subtree (`get Customer/{id}/**`) makes each type under it readable by its
  own path in the typed code.
- Docs: Get started as a path (skills, run, connect, databases, schema, application on typed
  code), guides (banking, relational and mainframe migration), typed clients, platforms,
  protocols, skills for coding agents (`skills/`); every Get started command runs in CI.
- `tools/release-smoke`: the published artifacts checked as a user gets them (the image on both
  registries, the GitHub Release archive and its signature, crates.io, PyPI, npm, Maven Central,
  the Get started pages as printed), to run after each release.

### Changed
- The distributed engine (scale-out across nodes, ACID across ranges, failover) is in
  development for OliviaDB Enterprise, as high availability is; the single-node engine stays
  AGPL-3.0 or commercial (README, `docs/multi-raft.md`, status, platforms).
- Install docs, the DL/I quickstart and the SDK pages point at 0.1.2; spec 0.1.2.
- `docs/run.md` says how to verify a release archive: `SHA256SUMS`, its keyless signature
  (`cosign verify-blob`), the build provenance (`gh attestation verify`).

### Fixed
- macOS: `liboliviadb_dli.dylib` and `liboliviadb_dli_jni.dylib` of the release archives had the
  build machine's path as their install name, so a program linked against them failed to load
  on any other machine ("Library not loaded:" followed by the CI build directory). Their install name is
  now `@rpath/<file>`; the release workflow checks it.
- A crate generated by `oliviadb codegen --lang rust` requires the `oliviadb` crate of the release
  that generated it (it required `"0.1"`, which Cargo could resolve to 0.1.0 or 0.1.1, neither
  of which has `oliviadb::dsl`).
- The DL/I quickstart's `cc` and `cobc` lines set the run path; as printed before, the programs
  did not find the shared library when they ran.
- Get started step 4 with the container image removes step 1's container first; as printed, the
  second `docker run --name oliviadb` failed on the name.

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
