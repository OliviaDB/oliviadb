# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may break
compatibility; `spec/COMPATIBILITY.md` states the interface versions).

## [Unreleased]

### Changed
- DL/I: a PSB whose DB PCB asks for multiple positioning (`POS=M` or `POS=MULTIPLE`) is
  refused when it is loaded, naming it, and so is a profile carrying it: multiple positioning
  is not built, and running such a program with single positioning (as before) answered its
  calls differently without an error (`docs/dli-coverage.md`, "What is refused").

### Added
- Docs: the Spring Boot page (`docs/spring.md`): the starter's typed client and DL/I in process,
  `@Transactional`, `@AsOf`, `AggregateRepository`, layouts registered on first write, health
  and metrics, and every on/off switch by its property name; its application runs in
  `tools/docs-snippets.py` (group `guide-spring`, with `OLIVIADB_SDK_JAVA`) and in the release
  smoke test against Maven Central (step `spring`).
- Java DL/I binding (`liboliviadb_dli_jni`): `Native.callLayout(prog, pcb, json, variant)`, the
  call site's layout of C ABI 16 (`oliviadb_call_layout`, spec `dli-programs.md` 3.5), in
  process and in client mode (`docs/layouts.md`, "A host's call sites").
- Agent state pages with cursors (spec `server-limits.md` 9; `docs/agent-memory.md`, "Reading
  everything: cursors"): `state_list`, `state_namespaces` and `state_search` (MCP and
  `/v1/state/...`) answer with `next`, an opaque cursor; passed back as `after` it reads the
  next page, with no depth bound, each item that stays in place exactly once while others
  write. Cursors are sealed under the tenant's key with the operation, principal and request:
  any other is refused with 422. A namespaces page skips whole subtrees cut at `max_depth`; an
  unranked search reads only as far as its page. `StateStore::list_page`, `namespaces_page`,
  `search_page` in `oliviadb-memory`. The Mem0-compatible routes follow the cursors.
- Models behind a network service (`docs/models.md`, "Your own models"; spec
  `server-limits.md` 11): the `models` block's `embedder` and `reranker` may be an object with
  a `provider`: `openai` (any OpenAI-compatible embeddings API: OpenAI, a LiteLLM proxy in
  front of Bedrock, Ollama ...) and `cohere` (a Cohere-compatible rerank API), with timeouts,
  retries with backoff on 429 and 5xx, batches, a cap on requests at a time, the vectors'
  dimensions checked (and probed at start), `ca_file` for a private CA. The embedder and
  reranker interfaces of `oliviadb-memory` have fallible forms (`try_embed`,
  `try_embed_batch`, `try_score`): a model that fails refuses the request with 503,
  retryable, nothing written; a write's vectors are asked for in one batch, outside the
  index's lock for a re-index. The recall index records `<provider>:<model>[+masked]` and the
  dimensions, so another model needs `memory-index reindex`. Agent state keeps each item's
  vector of a stored embedder, so opening the store asks a service for none. The image takes
  the block in `OLIVIADB_MODELS_BLOCK`.
- `oliviadb backup --server-dir DIR --out DIR` and `oliviadb restore --backup DIR
  --server-dir NEWDIR`: a server's whole data directory in one command, taken while the
  server writes: its three trees at one version, then the keys and the master key (0600 in
  0700 directories whatever the umask), each key checked to open with that master key; the
  restore refuses any other backup and removes its directory again when a step fails.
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
- Network API request rates (security review SEC-04; spec `server-limits.md` 8): token
  buckets per client address (1 000 requests a second, bursts of 2 000; an IPv6 client by its
  /64) and per caller (500, bursts of 1 000), past them 429 `rate-limited` with `Retry-After`;
  `http_limits` keys `requests_per_second_per_address`, `burst_per_address`,
  `requests_per_second_per_caller`, `burst_per_caller` (0: none). The blocking pool is bounded:
  256 requests in work at a time (`max_blocking`), a request waiting more than 5 s
  (`blocking_wait_ms`) for a place gets 503 `busy`, retryable.
- Event streams (security review SEC-06; spec `server-limits.md` 2): one notifier per server
  wakes the open streams when the memory (or operational data whose version the provider
  gives, `Provider::change_mark`) changed, instead of each stream polling every 250 ms;
  `oliviadb_stream_polls_total` in `/metrics`. Agent state listings read about one page per
  scope instead of the whole namespace (`StateStore::records_read`).
- Models behind a service: the key only from the environment variable `api_key_env` names,
  never in the log, an error or a `Debug` form (an answer repeating it is redacted); no key
  over plain `http` to another host without `insecure_http`; `send_masked` masks personal
  data before text leaves the server.
- Agent memory: a step (`step_id`) is idempotent per principal: another principal sending the
  same step id writes its own step and is no longer answered with the first step's episode
  and decisions (steps recorded before count only for the principal whose episode they made).
  A fact is retracted by its author, or by an `admin` that can see it; anyone else, and any
  other tenant, gets the answer of a missing fact. `memory_remember` without `visibility` is
  private to its writer (was: the whole tenant). Regression tests with two principals of one
  tenant and a third in another (`oliviadb-mcp` tests `object_auth.rs`).
- Agent state: an item of the tenant (`"visibility": "tenant"`) records the principal that
  created it; only that principal changes or deletes it. Created with `"shared": true` (state
  put, append, update), any principal of the tenant changes it with `expected_version`
  (`state_update` is that compare-and-set), and none deletes it but its creator; 403
  `forbidden` otherwise. Items written before have no creator and count as shared.
- Container image: the generated API key has the profiles read and memory, no longer admin;
  an operator key (read and admin) is a second key, opt in with `OLIVIADB_ADMIN_KEY=1`
  (generated into `/data/admin-key`) or a key of your own in `OLIVIADB_ADMIN_KEY`, principal
  `OLIVIADB_ADMIN_PRINCIPAL` (default `admin`).
- Mem0-compatible API: Memory History of an id the caller has no history of (never added, or
  another principal's) is 404 `Memory not found`, as Get Memory, instead of `200 []`; Get
  Memories, delete-by-filter and entities read the caller's memories in pages of 1000 (the
  state page bound) instead of one search of up to 1 000 000. Test `oliviadb-server`
  `tests/mem0.rs`.
- Sealed handles (context packs, the erasure's request state) carry the tenant as well as the
  principal, and are refused in another tenant: a principal of the same name in another
  tenant could use them before (one server's sealing key serves every tenant). Test
  `oliviadb-mcp` `object_auth.rs` `a_handle_is_bound_to_its_tenant`.
- DL/I C ABI and JNI binding: the C ABI checks the lengths callers give before it makes a
  slice of them (`reclen * count` of `oliviadb_dataset_write` with `checked_mul`, every length
  against `isize::MAX`; -1 with a message instead of a wrapped length). The JNI binding hands
  Java opaque handle numbers instead of pointers: forged, stale, wrong-kind and closed handles
  are refused with `lastError` set, a second close does nothing, and a close waits for calls in
  progress on the handle (no use after free). Tests `oliviadb-dli-ffi` `tests/sizes.rs`,
  `oliviadb-dli-jni` `tests/handles.rs`.
- Container image: OCI labels name the source repository and the commit built
  (`org.opencontainers.image.revision`, `-dirty` for a changed tree, also
  `/etc/oliviadb-revision`), set by the release workflow beside its provenance and SBOM
  attestations; no file keeps a setuid or setgid bit; `docs/docker.md` gives a hardened run
  line and compose file (read-only root file system, `/tmp` as tmpfs, `--cap-drop ALL`,
  no-new-privileges) and how to verify an image, and `tools/docker-test.sh` checks the labels
  and the bits and runs every check under those flags.
- API keys: an entry of `api_keys` may have an `id` (the audit log names the key by it, as
  `"key"`) and an `expires` (RFC 3339; the key is refused with 401 from then on, without a
  restart): a rotation with an overlap ends by itself. One id for two keys, or an expiry that
  is not a timestamp, stops the server from starting (spec `server-limits.md` 10). Test
  `oliviadb-server` `tests/api_keys.rs`.
- Agent memory and state: context packs kept for `memory_expand` are bounded (the newest 256
  per principal, 16 384 in all, 24 hours; they were kept for ever) and agent state pages
  (`limit` 1 to 1000, `offset` at most 10 000) and search vectors (4096 components) have
  upper bounds, refused with 422 naming the bound (spec `server-limits.md` 9). Tests
  `oliviadb-mcp` `tests/bounds.rs`.
- Agent memory: `memory_assert` (`POST /v1/memory/facts`) without `visibility` is private to
  its writer, as `memory_remember` is; `"visibility": "tenant"` shares the fact (it was always
  the tenant's). `Memory::assert_fact_as` takes the visibility; `Memory::assert_fact` stays the
  tenant's (system feeds). Test `oliviadb-mcp` `object_auth.rs`.
- Network API listener (`oliviadb-server`): at most 1 024 connections, 256 from one client
  address; a connection over either is closed at once, before TLS. The TLS handshake must end
  within 10 s, a request's head within 10 s of its first byte, its body within 60 s (else 408
  `request-timeout`), and a connection with no request in flight is closed after 60 s,
  whatever bytes trickle in. Configured with `http_limits` (spec `server-limits.md` 8). The
  native protocol's listener adds `max_connections_per_address` (256; ERROR 503 beyond), and
  the Redis facade takes the connection limits and the handshake deadline. Before, a TCP
  connection that never started TLS was held for as long as the client wished. Regression
  tests `oliviadb-server` `tests/listener_limits.rs`, `tests/wire.rs`.
- Keys: the master key, the key files and their directories are created 0600 and 0700
  whatever the umask (a direct start under umask 0022 made `master.key` 0644), never over an
  existing file or through a symbolic link; a master key that others than its owner can read
  or write is refused at start (chmod 600 it and rotate it if others could read it). The
  server's data directory is created 0700.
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
