# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may break
compatibility; `spec/COMPATIBILITY.md` states the interface versions).

## [Unreleased]

## [0.3.0] - 2026-12-09

### Changed

- Licensed under Apache-2.0. The open core, tools and documentation are covered;
  OliviaDB Enterprise remains commercial.

### Added

- A feature tour with diagrams, configuration switches and links to examples.
- SQL key pushdown on schema-described data for eligible keyset pages and index
  lookups, avoiding scans for those reads.
- A storage backend interface for typed native aggregate operations.
- Container environment variables: `OLIVIADB_CROSS_TXN`, `OLIVIADB_MCP_DATA`,
  and `OLIVIADB_TXN_*` for transaction limits.

### Fixed

- Enable `TCP_NODELAY` on accepted HTTP connections to avoid delayed-ACK latency.
- Grant waiting DL/I lock requests in arrival order.
- Make `oliviadb profile check` explain which grants need an explicit `scan`;
  a `search` grant already opts into a ranked text scan.
- Apply transaction limits consistently and reduce native frame and MCP data
  tool overhead.
- Fix Windows socket timeouts, backup and configuration file handling, and
  Windows test portability, including writable handles for file resizing and
  Visual Studio discovery in CI.

## [0.2.3] - 2026-12-07

### Fixed

- Bound DL/I twin scans during reload and avoid revisiting earlier deleted
  roots on repeated unqualified root GU/GHU
  ([#12](https://github.com/OliviaDB/oliviadb/issues/12)). In the 4,000-root
  reproduction, reload dropped from 17.53 s to 0.13 s and delete from 3.31 s
  to 0.05 s; fresh load stayed at 0.13 s.

## [0.2.2] - 2026-12-06

### Fixed

- Resume after the last eligible twin when a qualified GNP ends with GE
  ([#8](https://github.com/OliviaDB/oliviadb/issues/8)).
- Keep GN within the uniquely identified parent on GE when it has no children
  of the requested type ([#9](https://github.com/OliviaDB/oliviadb/issues/9)).
- Let the next GNP find the next eligible dependent after exhausting a uniquely
  identified intermediate parent's children ([#10](https://github.com/OliviaDB/oliviadb/issues/10)).
- Correct related DL/I position handling for path retrievals, nonunique and
  range-qualified ancestors, and unsuccessful insertions.

### Security

- Apply native connection limits before beginning TLS handshakes.
- Validate browser MCP origins against the configured public URL.
- Enforce a hard limit on HTTP rate-limit buckets.

## [0.2.1] - 2026-12-06

### Fixed

- Preserve the DL/I position after a qualified GU ends with GE when the parent
  path is fixed by unique keys, so a following GN can find the next segment
  in sequence ([#7](https://github.com/OliviaDB/oliviadb/issues/7)).
- Make the documentation readable and navigable on small touch screens.
- Update the JDBC benchmark's PostgreSQL driver to address dependency vulnerabilities.

## [0.2.0] - 2026-12-06

OliviaDB 0.2.0 raises the DL/I library's C ABI to 16 and adds transactions across records, MCP tools
for the server's data, cursors for agent state, models behind a network service, faster DL/I through
the server (read-ahead, retrievals without a global lock, group commit), SQL beside and writes to
DL/I data, a SQL projection of native aggregates, and a large security hardening of every listener.
Read the Security section before upgrading a deployment that is reachable from a network: some
defaults changed (memory is private to its writer, the container image's API key has no admin
profile, the listeners limit connections and request rates).

### Added

Native binary protocol and MCP (the recommended protocols for applications and agents):
- Transactions across records: a transaction is all or none and serialisable over any records of
  the database its profile may write; a transfer between two customers is one transaction
  (spec `schema.md` 6.2). `txn scope cross` is allowed for services (`max N records`, `on (A, B)`)
  and, for agents, only through `propose`. The server's `txn_limits` (16 records by default, at
  most 256, 4 MiB written; 413 `txn-too-large`) and the `cross_txn` kill switch, an audit entry per
  committed several-record transaction and the `oliviadb_txn_*` metrics. The typed clients send it
  through `Db.txn` / `txn`; the banking guide makes the transfer between customers one transaction.
- Native clients keep a quiet connection open with PING every 60 s, close an unreachable
  connection and tell a request on a closed connection at once (Rust, Java, JavaScript, Python;
  spec `native-protocol.md` section 3). The listener adds `max_connections_per_address` (see
  Security).
- Agent state read whole through cursors on every protocol that serves it (native, HTTP, MCP):
  `state_list`, `state_namespaces` and `state_search` answer with `next`, an opaque cursor; passed
  back as `after` it reads the next page with no depth bound, each item that stays in place exactly
  once while others write (spec `server-limits.md` 9). The Mem0-compatible routes follow the
  cursors. All four clients and their framework adapters read through them.
- Typed code and layouts: a layout registration may carry its source text (the copybook, the class,
  the schema declaration), kept once under its SHA-256; `GET /v1/admin/layouts` and
  `/v1/admin/layouts/{id}` read the registries (spec `schema.md` 4.2).

- MCP on `oliviadb-server` reaches the server's data: `aggregate_read`, `aggregate_lookup`,
  `aggregate_search`, `aggregate_txn` (data described by an OliviaDB schema) and `dli_read`
  (data described by a DBD/PSB, under the caller's view PSB), each run by its network API
  route's handler under the caller's access profile (rights, rows, masks, `pii masked`, as-of
  reads, quotas). Before, an MCP session reached memory and agent state only.
  `"mcp_data": false` turns the tools off (`docs/mcp.md`, "Data of the server").
DL/I:
- DL/I programs through a server: GN and GNP read-ahead (spec `dli-programs.md` 3.6). The
  library asks for it in HELLO (`OLIVIADB_DLI_READ_AHEAD`, default 64 calls, 0 turns it off)
  and the server runs a program's next GN or GNP calls ahead of it in one answer
  (`DLI_CALL_AHEAD`, `DLI_RESULTS`, `DLI_SETTLE`). A result run ahead is what the program's own
  call returns when it makes it. Another program never waits for a record read ahead beyond the
  program's position: the server asks the client on its control connection (`DLI_WATCH`) to
  take the read-ahead back (`DLI_TAKE_BACK`) and the other program goes on.
- C ABI 16: `oliviadb_call_layout` gives the layout of the next call's I/O area with the program's
  copybook text, in process and in client mode (frames `DLI_LAYOUT` 0x39 and `DLI_LAYOUT_NUMBER`
  0x3A; spec `dli-programs.md` 2.2 and 3.5). Bindings: Java `callLayout`, Python `call_layout`,
  Rust `call_layout`. Spring Data records its layouts through a DL/I server this way.
- `oliviadb layouts list|show|copybook`: reads a store's layout registry and writes a COBOL record
  from a layout (refusing, naming the field, what COBOL cannot say); never registers. Docs page
  "Layouts".
- C ABI 15: `oliviadb_register_olvhash1` (JNI: `registerOlvhash1`; Python `register_olvhash1`; Rust
  `register_olvhash1`): OliviaDB's own randomizing module chosen by the host. A database whose
  `RMNAME=` module is registered neither that way nor by the installation is refused, naming the
  module, when it is first used (before: opened with OLVHASH1 silently).
- Randomizers for the network server: the `dli` section's `randomizers` (module name or `*` to a
  shared library, or `OLVHASH1`), `oliviadb serve --randomizer`, and `OLIVIADB_DLI_RANDOMIZERS` in
  the container image.
- Multiple positioning (`POS=M`) on physical databases, from the manual's rules: a position per
  hierarchic path of the PCB; the cases the manual calls unpredictable are refused naming them.
  Still refused at schedule: HSAM, DEDB, logical databases, secondary processing sequences and index
  databases. Enterprise adds DEDB positioning (`POS=` disregarded on DEDB PCBs).
- Program isolation through logical databases and physically paired children: a call through a
  logical database locks every physical record on the reached segment's path, and ISRT, REPL and DLET
  lock the pair they change in another record.
- Java DL/I binding: opaque handles (see Security); the Spring Boot starter's typed client with
  `@Transactional`, `@AsOf`, repositories, health and metrics (client repository, release 0.2.0).

SQL and HTTP:
- SQL beside DL/I programs: `oliviadb-server`'s `sql` section has users with an agent PSB
  (`psb`) beside users with a tenant and a principal; they read the databases of the `dli`
  section from the DL/I system the server holds for its programs, each statement at one
  committed version (a program's unit of work appears once it reached its sync point), never
  waiting for the programs' locks (issue #4; `docs/sql.md`, "Beside DL/I programs").
- SQL writes on data described by a DBD/PSB, behind `"writes": true` (image:
  `OLIVIADB_SQL_WRITES=1`): INSERT, UPDATE and DELETE run as the DL/I calls a program issues
  (ISRT; GHU and REPL; GHU and DLET of the whole subtree) under the SQL user's profile PSB, beside
  the programs and under program isolation. A statement, or BEGIN ... COMMIT, is one unit of
  work; ROLLBACK backs it out; a transaction reads its own changes (PostgreSQL's Read Committed).
  Off by default: writes are refused with SQLSTATE 25006 as before (issue #5; `docs/sql.md`).
- SQL projection of native aggregates: one projection serves the store's data whichever way it is
  described. Aggregates are schemas, node types are tables with their ancestors' key parts and
  typed columns; rights as on the network API (list or get grants, `fields`/`except`, rows, masks,
  erased subjects); read only. Enabled by the `sql` section of `oliviadb-server`'s configuration.
  psql 19's describe queries and `\d` column types are right (`format_type`).
- Models behind a network service: the `models` block's `embedder` and `reranker` may be an object
  with a `provider`: `openai` (any OpenAI-compatible embeddings API: OpenAI, a LiteLLM proxy in front
  of Bedrock, Ollama ...) and `cohere` (a Cohere-compatible rerank API), with timeouts, retries with
  backoff on 429 and 5xx, batches, a cap on requests at a time, the vectors' dimensions checked
  (and probed at start), `ca_file` for a private CA. A model that fails refuses the request with 503,
  retryable, nothing written. The recall index records `<provider>:<model>[+masked]` and the
  dimensions, so another model needs `memory-index reindex`. The image takes the block in
  `OLIVIADB_MODELS_BLOCK`.
- Agent memory: valid time and transaction time of claims (spec `memory-index.md`): a claim holds
  until the next claim's `valid_from` in its attribute's timeline; a fact told late about the past
  closes only the claim that held then; `known_at` answers from the claims recorded by then. Subject
  erasure is confirmed at the server's own route, `/v1/admin/confirmations/{nonce}`, by another
  principal with the admin profile.
- Watches and event streams: 429 when a principal or the server holds the most it may, `first` in a
  watch's answer (the position of the oldest kept event), 404 for a watch that is gone.

Operations:
- `oliviadb backup --server-dir DIR --out DIR` and `oliviadb restore --backup DIR --server-dir NEWDIR`:
  a server's whole data directory in one command, taken while the server writes: its three trees at
  one version, then the keys and the master key; each key is checked to open with that master key.
- Storage engine: a tree's versions read in pages of bounded size and bulk-loaded into an empty tree
  (`Db::next_versions`, `Db::bulk_load`): a tree's history is copied in memory bounded by one page
  and one table (used by Enterprise's streamed resynchronisation).
- Windows: the workspace compiles for Windows; what needs Unix (the local call path, randomizing
  libraries, the Unix-socket listeners) fails there saying so instead of being missing, and a
  configuration that asks for it is refused. (Unverified until the public `test-windows` job has
  run: see Part 3.)
- Checks: an Elle workload (list-append and rw-register over one to four records through
  `POST /v1/txn`, checked by elle-cli for serializable and strict serializable, with the mutation
  proof; nightly); DL/I benchmarks on every call path checked call by call against a PostgreSQL
  mapping, and against a DL/I-to-JDBC adapter (`bench/dli-jdbc`).

Documentation:
- New pages: Spring Boot (the starter's typed client and DL/I in process, every switch by property
  name; its application is run by the docs checks), Layouts, OliviaDB Enterprise, Fast Path and
  HALDB, Models ("Your own models"), the limits an application meets (concepts), a platforms
  matrix, and a PostgreSQL comparison with a chart and the method in plain words. Every page gives
  its purpose first. Skills: `oliviadb-operate` (new) and updated `oliviadb-develop`,
  `oliviadb-migrate`.

### Changed

- DL/I performance: retrieval calls (GU, GN, GNP and their hold forms through full-function
  PCBs) run with the DL/I system shared instead of under one global lock, on a lock table
  sharded by record; through the server, retrievals that need no lock wait are answered on the
  connection's task instead of the blocking pool (less server CPU per call). Group commit of sync
  points, in process (`liboliviadb_dli`) and through the DL/I server: a sync point writes its
  unit of work to the log without syncing it, the program keeps its locks, and one log sync, made
  without the system's lock, makes every commit written before it durable; the call returns (and
  the locks go) only once its commit is durable. A sync point across several stores and the end
  of a program still sync before they return.
- DL/I: a PSB whose DB PCB asks for multiple positioning on a database where it is not built
  (HSAM, DEDB, logical, index) is refused when it is loaded, naming it, and so is a profile carrying
  it. Before, such a program ran with single positioning and its calls answered differently without
  an error (`docs/dli-coverage.md`, "What is refused").
- DL/I: a FLD VERIFY that no longer holds at the sync point backs out the unit of work and fails the
  sync point (AO, naming it) for the program to reprocess, instead of dropping that change and
  committing the rest; a changed LPCK on REPL of a logical child is ignored (documented); Fast Path
  databases are used by BMPs and a DB batch program that opens one is refused.
- Agent memory: `memory_remember` and `memory_assert` without `visibility` are private to their
  writer (before: the whole tenant). Pass `"visibility": "tenant"` to share.
- Container image: the generated API key has the profiles `read` and `memory`; an operator key
  (profiles `read` and `admin`) is a second key, opt in with `OLIVIADB_ADMIN_KEY=1` or a key of your
  own. Images up to 0.1.3 made one key with all three profiles; an operator script that used the
  application key for `/v1/admin/...` or `/metrics` needs the operator key now.
- `GET /metrics` needs a credential with the admin profile.
- `spec/` re-pinned to oliviadb-spec 0.2.0 (its changelog and compatibility row: C ABI 16, DL/I
  programs 3.6 read-ahead).
- Docs and skills present the protocols in one order: the native binary protocol and MCP first,
  then DL/I, then SQL and HTTP, then the compatible facades.

### Fixed

- DL/I: a GNP with SSAs above the established parent checks them against the current position
  (GE, position unchanged, when they are not satisfied) instead of ending GP; GP stays for a last
  SSA that is not below the parent (IMS 15.5 Application Programming APIs, "GNP/GHNP call";
  issue #1).
- DL/I: a qualified GN without a maximum key (`>`, `>=`) that reaches the end of the database ends
  GB, not GE (IMS 15.5 Messages and Codes, Volume 4, GB; issue #2).
- DL/I: after a GN that ends GE on a path fixed by unique keys, the position follows the last
  occurrence of the target type under the parent it found, so an unqualified GN returns the next
  segment there (IMS 15.5 Application Programming, "Position after an unsuccessful retrieval or
  ISRT call"; issue #3).
- DL/I: ISRT or REPL with an I/O area shorter than the segment, refused with AO, now says why
  (the call, the segment and both lengths), and each call clears the reason of an earlier one.
- SQL projection: character fields of data described by a DBD/PSB are `character(n)` (`bpchar`)
  instead of `varchar(n)`: shown padded with blanks to the field's length, trailing blanks
  disregarded in comparisons (PostgreSQL documentation 8.3; issue #6).
- Server backup: the cut holds every commit acknowledged in the millisecond the backup began;
  before, such a commit could be missing after the restore.
- DL/I statistics: the last latency bucket's upper bound was computed with an overflow.
- DL/I client mode: the library's copy in the client refused to schedule a PSB over an HDAM database
  whose randomizing module only the server registers; it now places no roots and serves every module
  with OLVHASH1.
- SQL projection: psql 19 starts every describe query with a comment, which made the catalog queries
  answered with no rows unrecognised; `\d` showed `???` for `smallint`, `double precision`, `date` and
  `timestamp with time zone`.
- Mem0-compatible API: Memory History of an id the caller has no history of answers 404 `Memory not
  found`, as Get Memory does, instead of `200 []` (see Security for the paging).
- DL/I C ABI: lengths given by callers are checked before a slice is made of them (see Security).

### Security

Sorted by exposure. Findings from the security review of 2026-12-04 carry their review numbers.

- **SQL listener exhaustion.**
  Up to 0.1.3 `oliviadb-sql-server` started a thread for every connection with no limit, never
  closed a connection that did not authenticate, and allocated a message's declared length (up to
  64 MiB) before reading it, so a client without credentials could exhaust threads and memory. Now at
  most `max_connections` connections (default 100; one more is refused with SQLSTATE 53300 without a
  thread), optionally `max_connections_per_address`; a client that has not authenticated within
  `auth_timeout_ms` (default 60 s) is disconnected however slowly it sends; messages before
  authentication are at most 10,000 bytes; a message's buffer grows with the bytes that arrive;
  `idle_timeout_ms` closes idle sessions (default off). The container image starts the projection on
  `0.0.0.0:5432` unless `OLIVIADB_SQL=0`: upgrade, or publish no port 5432.
- Network API listener (SEC-04): at most 1 024 connections, 256 from one client address; a connection
  over either is closed at once, before TLS; the TLS handshake must end within 10 s, a request's head
  within 10 s, its body within 60 s (else 408), and a connection with no request in flight is closed
  after 60 s. The native protocol adds `max_connections_per_address` (256) and the Redis facade takes
  the same limits. Configured with `http_limits`.
- Request rates (SEC-04): token buckets per client address (1 000 a second, bursts of 2 000; IPv6 by
  its /64) and per caller (500, bursts of 1 000): 429 `rate-limited` with `Retry-After`; 256 requests
  in work at a time, a request waiting more than 5 s for a place gets 503 `busy`.
- Object authorisation in agent memory and state (review P0: SEC-01, SEC-02, SEC-08, SEC-09): a fact
  is retracted by its author or by an admin that can see it, anyone else (and any other tenant) gets
  the answer of a missing fact; a step (`step_id`) is idempotent per principal, so another principal
  sending the same step id no longer gets the first principal's episode and decisions; a tenant state
  item records its creator and only the creator changes or deletes it (created with `"shared": true`
  it is changed by others with `expected_version`; 403 otherwise).
- Sealed handles (context packs, the erasure's request state) carry the tenant as well as the
  principal (SEC-14): a principal of the same name in another tenant could use them before.
- Mem0-compatible API (SEC-17): reads are paged, and history is the caller's.
- Keys (SEC-03): the master key, the key files and the data directory are created 0600/0700 whatever
  the umask, never over an existing file or through a symbolic link; a master key others can read is
  refused at start (chmod 600 it, and rotate it if others could read it).
- API keys: an `id` (named in the audit log) and an `expires` (refused with 401 from then on)
  per entry of `api_keys` (SEC-13): a rotation with an overlap ends by itself.
- Models behind a service: the key only from the environment variable `api_key_env` names, never in
  the log, an error or a `Debug` form; no key over plain `http` to another host without
  `insecure_http`; `send_masked` masks personal data before text leaves the server.
- DL/I C ABI and JNI binding (SEC-10): the C ABI checks the lengths callers give before it makes a
  slice of them; the JNI binding hands Java opaque handle numbers instead of pointers (forged, stale,
  wrong-kind and closed handles are refused; a close waits for calls in progress).
- Resource bounds (SEC-06): event streams are woken by one notifier per server, not each on a 250 ms
  timer; context packs for `memory_expand` are bounded (the newest 256 per principal, 16 384 in all, 24
  hours); agent state pages (`limit` 1 to 1000, `offset` at most 10 000) and search vectors (4096
  components) have upper bounds, refused with 422; a watch keeps its latest 1000 events, is deleted
  after an hour unread, a principal holds 16 and the server 1024, at most 8 event streams per principal
  and 256 in all (429).
- Local DL/I call path (`oliviadb serve --local`): the socket, the slot directory and the slot files
  are 0600/0700/0600 whatever the umask, and each connection's peer credentials are checked (the
  server's own user, `--local-allow-uid` users, `--local-group` members).
- OAuth: the issuer's JWKS file is read again when a second has passed, so a removed key is refused
  and a new one accepted without a restart.
- Restore: a store directory named in `BACKUP.json` must be one plain name inside the backup, a real
  directory (not a symbolic link) holding regular files only; anything else refuses the backup before
  anything is written.
- Opening a store: write-ahead logs and the manifest are read record by record; a record that claims
  more bytes than its file has left is not a record, a table whose footer or index lies outside the
  file is corrupt, `CURRENT` over 4 KiB is corrupt. A crafted length no longer makes the server
  allocate the size it claims.
- Container image (SEC-11, SEC-12): OCI labels name the source repository and the commit built (also
  in `/etc/oliviadb-revision`); no file keeps a setuid or setgid bit; `docs/docker.md` has a hardened
  run line and compose file (read-only root file system, `--cap-drop ALL`, no-new-privileges).
- Clients: the decoders of the native protocol's frames are fuzzed in all four clients and every
  malformed frame found (a node deeper than its parent allows, lengths that overflow, overlapping
  fixed strings, a date beyond the language's range) is a protocol error now, not a panic, an
  out-of-bounds read or a wrong value; the Python client's TLS context has a TLS 1.2 floor; the JS
  client trims base URLs in linear time (a ReDoS finding); dependency upgrades in the Java client.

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
