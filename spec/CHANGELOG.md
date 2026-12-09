# Changelog

Notable changes to the specifications, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Format versions are in the
documents themselves; `COMPATIBILITY.md` maps them to releases.

## [Unreleased]

## [0.3.0] - 2026-12-09

### Changed

- The OliviaDB core is now licensed under Apache-2.0, like these specifications. No interface changes.

## [0.2.3] - 2026-12-07

Version alignment with OliviaDB 0.2.3. No specification or interface changes.

## [0.2.2] - 2026-12-06

Version alignment with OliviaDB 0.2.2. No specification or interface changes.

## [0.2.1] - 2026-12-06

Version alignment with OliviaDB 0.2.1. No specification or interface changes.

## [0.2.0] - 2026-12-06

### Added
- DL/I programs through a server (`dli-programs.md` 3.6): GN and GNP read-ahead. HELLO's
  `dli_read_ahead` asks for it and READY says the most calls the server runs ahead;
  `DLI_CALL_AHEAD` 0x3B answered with `DLI_RESULTS` 0x3C (the call's result and the results
  run ahead of it), `DLI_SETTLE` 0x3D says how many were given to the program. A record read
  ahead beyond the program's position is taken back, never waited for: the client's control
  connection (`DLI_WATCH` 0x3E) receives `DLI_TAKE_BACK` 0x3F and answers how many results it
  gave.
- Layouts (`schema.md` 4.2): a registration's source may carry its text (the copybook, the
  class, the schema declaration); the registry keeps it once under its SHA-256 (`L/x/`), the
  source names it by digest; identity and numbers do not change.
- DL/I programs (`dli-programs.md` 2.2, 3.5): C ABI version 16, `oliviadb_call_layout`, a
  call site's layout with its copybook text, in process and in client mode (frames
  `DLI_LAYOUT` 0x39 and `DLI_LAYOUT_NUMBER` 0x3A); the writes of the next call record it.
- Network API (`oliviadb-api.openapi.json`): `GET /v1/admin/layouts` and
  `/v1/admin/layouts/{id}`, the layout registries read only, with source texts.
- DL/I programs through a server (`dli-programs.md` 4): `randomizers` in the `dli` section,
  the installation's HDAM and PHDAM randomizing modules (module name or `*` to a shared
  library, or `OLVHASH1`); a database whose module is registered neither way is refused.
- Server limits (`server-limits.md` 9) and the network API (`oliviadb-api.openapi.json`):
  `state_list`, `state_namespaces` and `state_search` answer with `next`, a cursor sealed
  for the tenant, the principal and the request, passed back as `after` to read the next
  page; it reads all of a namespace, a prefix or a search past the furthest `offset`
  (10,000), each item that stays in place exactly once while others write. A cursor that
  does not open for the caller and request is refused with 422.
- Models behind a network service (`server-limits.md` 11, `memory-index.md` "Vector entry"):
  an embedder of the OpenAI embeddings API and a reranker of the Cohere rerank API, with
  timeouts, retries, batches and a cap on requests at a time; their model ids
  (`<provider>:<model>[+masked]`) and dimensions in the recall index's marker, so that a
  change of model needs `memory-index reindex`; a failing model answers 503, retryable.
- Agent memory, valid time and transaction time (`memory-index.md`, "Valid time and
  transaction time"): a claim holds until the next claim's `valid_from` in its attribute's
  timeline; a fact told late about the past closes only the claim that held then and never
  replaces the current one; `known_at` answers from the claims recorded by then, with the
  validity they had then, and hides every record written later.
- Subject erasure's confirmation (`memory-index.md`, "Erasure"; network API
  `GET`/`POST /v1/admin/confirmations/{nonce}`): the link is the answering server's own
  route (`public_url`), confirmed by another principal with the admin profile.
- Transactions across records (`schema.md` 6.2): a transaction is all or none and
  serialisable over any records of the database its profile may write; `txn scope cross` is
  allowed for services, for agents through `propose` only, with `max N records` and
  `on (A, B)` (language, IR `txn_max_records` and `txn_on`, JSON Schema); the server's
  `txn_limits` (16 records by default, at most 256, 4 MiB written; 413 `txn-too-large`), the
  `cross_txn` kill switch, the audit entry of a several-record transaction and the
  transaction metrics (`server-limits.md` 7). The example `bank.olv` has a `payments`
  profile; the SDK examples transfer between two customers in one transaction.
- Server limits (`server-limits.md`): watches (at most 64 entities or paths, 16 per principal,
  1024 per server, the latest 1000 events, deleted after an hour unread; `first` in a watch's
  answer is the position of its oldest kept event), event streams (8 per principal, 256 per
  server; one more is 429), the SQL projection (`max_connections` 100 with SQLSTATE 53300, an
  authentication deadline of 60 s, messages before authentication at most 10,000 bytes), the
  local DL/I socket (private modes, peer credential check), the JWKS file read again after a
  second, `/metrics` for the admin profile.
- Network API (`oliviadb-api.openapi.json`): 429 on creating a watch and on opening an event
  stream; `first` in the answer of `GET /v1/watches/{id}`, and 404 for a watch that is gone.

### Changed
- Storage format: a reader takes the log and the manifest record by record, and a record
  whose length runs past the end of its file is not a record; a table's footer and index
  locations are checked (without overflow) to lie inside the file, else the table is corrupt;
  `CURRENT` over 4 KiB is corrupt.
- Network API (`oliviadb-api.openapi.json`): `memory_remember` and `memory_assert` without
  `visibility` are private to the caller (before: the tenant's); a client that relied on every
  principal of a tenant seeing its facts passes `"visibility": "tenant"`.
- C ABI versions 15 (`oliviadb_register_olvhash1`, a module's order chosen by the host; a
  database whose `RMNAME=` module is registered neither way is refused) and 16
  (`oliviadb_call_layout`), see `COMPATIBILITY.md`.

### Security
- Server limits (`server-limits.md` 2): open event streams are woken by one notifier per
  server when something they report may have changed, not each on its own timer.
- Server limits (`server-limits.md` 8): request rates per client address (1000 a second,
  bursts of 2000) and per caller (500, bursts of 1000), past them 429 `rate-limited` with
  `Retry-After`; at most 256 requests worked on at a time, a request waiting more than 5 s for
  a place answered 503 `busy`.
- Models behind a network service (`server-limits.md` 11): the key only from an environment
  variable, never logged or returned, never sent over plain `http` to another host without
  `insecure_http`; `send_masked` masks personal data before text leaves the server.
- Network API (`oliviadb-api.openapi.json`): `memory_remember` is idempotent per step of the
  calling principal and private to it unless `visibility` is `tenant`; `memory_retract` is
  for the fact's author, or an admin that can see the fact (anyone else: as a missing fact);
  agent state's tenant items are changed and deleted by the principal that created them, or,
  created with `shared`, changed by others with `expected_version` (403 otherwise).
- API keys (`server-limits.md` 10): `id` (named in the audit log) and `expires` (refused with
  401 from then on) per entry of `api_keys`.
- Server limits (`server-limits.md` 9): context packs (24 hours, the newest 256 per principal,
  16,384 per server) and agent state pages (`limit` 1 to 1000, `offset` at most 10,000, search
  vectors of at most 4096 components; 422 beyond).
- Network API (`oliviadb-api.openapi.json`): `memory_assert` takes `visibility` and is private
  to the caller unless it is `tenant`.
- Server limits (`server-limits.md` 8): connections and deadlines of the listeners. The HTTP
  listener's `http_limits` (1 024 connections, 256 per client address, TLS handshake 10 s,
  request head 10 s, body 60 s with 408 `request-timeout`, 60 s without a request in flight),
  and `max_connections_per_address` (256) of the native protocol (`native-protocol.md` 3).

## [0.1.3] - 2026-12-04

No changes to the documents; released in lockstep with the Java client fix (an insert of a
node with a composite key sent the key parts out of their declared order).

### Changed
- `COMPATIBILITY.md`: the 0.1.3 row.

## [0.1.2] - 2026-12-04

### Added
- Typed models and queries in the SDKs (`sdk-dsl.md`, draft): `oliviadb codegen`, per-type
  models, keys, paths and patches, the operations and what each sends, the type mapping of the
  four languages.
- Typed code reads nodes written under another layout of their type by field number
  (`sdk-dsl.md` 1): the writer layout's fields from the native protocol's descriptor or from
  the new route `GET /v1/layouts/{id}` (`oliviadb-api.openapi.json`); `SchemaMismatch` only
  for a field whose type conflicts, naming it and both types.

### Changed
- `COMPATIBILITY.md`: the 0.1.2 row; typed code generated by a core release runs on the SDK
  runtimes of the same release or later.

## [0.1.1] - 2026-12-04

### Added
- DL/I programs through a server (`dli-programs.md`, draft): program isolation and deadlock
  outcomes as IMS documents them (BC, U0777; U3310 for an optional lock wait limit), units of
  work committed at commit points, the client mode of `liboliviadb_dli` (C ABI 14, additive),
  and the native protocol's DL/I frames (`0x30`-`0x38`, with the library members and the
  outcome of a commit point whose answer was lost).

### Changed
- `COMPATIBILITY.md`: a row per release; 0.1.0 had C ABI 13, 0.1.1 has 14.

## [0.1.0] - 2026-12-03

### Added
- DL/I databases over the network API, read only: `GET /v1/dli/{path}` (`DBD/SEG/key/...`, a
  segment, its subtree in hierarchic sequence with `tree=true`, or a listing) and native route
  `0x07 DLI` (`native-protocol.md` 6.4): answers in the form of aggregate answers, fields typed
  by the DBD's TYPE= and re-encoded into schema-language layouts on the wire, under the
  caller's PSB sensitivity, ROWS predicates and masks.
- Store lock (`storage-format.md`, "Store lock"): one opener per tree across processes, an
  advisory lock on `LOCK` holding the holder's process id; a second opener fails at once naming
  it; the operating system releases the lock when the holder ends.
- Native protocol: what a TLS client does (section 1): offers ALPN `oliviadb/1` and refuses
  another or none, verifies the chain (platform roots or a CA file) and the server name.
- Storage format: units of work across trees (`storage-format.md`, "Units of work across trees"):
  the marker and decision records, the undo list, the commit steps and recovery at open.
- Network API: `POST /v1/admin/memory/index/purge` (`memory_index_purge`) and `purge` on
  `POST /v1/admin/subjects/erase`: the recall index's purge after an erasure (`memory-index.md`).
- Agent memory's recall index on disk, format 1 (draft, `memory-index.md`): index entries in
  the record's tree and commit, term tokens under the tenant key, vectors sealed like the
  record's text, a memory budget, erasure and an explicit, resumable upgrade.
- Path keys format 2 (typed keys) is final (version 1): key length bounds, mandatory parts,
  the collations of version 1, fixed decimal scale; the draft's open list settled.
- Native protocol and row format, version 1 (draft, `native-protocol.md`): multiplexed
  frames over TCP, TLS or a Unix socket; reads answered with stored key and value bytes and
  per-connection type descriptors; requests mapped one to one to the HTTP routes.
- Native protocol: `string(n)` fields travel without their trailing pad blanks (section 6.3);
  decoders restore the layout bytes exactly, hidden and masked strings as zeros; P13 for a
  value that does not restore.
- Network API: `each` on a tree read (`GET /v1/aggregates/{path}?tree=true&each=N`): at most
  N children in each listing of the subtree, the first in key order, so a whole aggregate
  with the newest children of each kind is one request.
- Network API: relative updates, `"add"` in an update (`POST /v1/txn`, `PATCH /v1/aggregates/...`).
