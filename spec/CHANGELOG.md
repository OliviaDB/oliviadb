# Changelog

Notable changes to the specifications, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Format versions are in the
documents themselves; `COMPATIBILITY.md` maps them to releases.

## [Unreleased]

## [0.7.1] - 2026-12-29

### The text of a key

- `native-protocol.md` 4.16: how a key part is written in paths and references; `:` is written raw and
  divides nothing. `conformance/key-text.json`: the cases every client and the server test.
  Refs OliviaDB/oliviadb#344

### OpenAPI deprecation marks

- `oliviadb-api.openapi.json`: mark `POST /v1/aggregates:batch-get`, `state_put_request.expected_version`,
  and `memory_read_request.before`/`after` with `"deprecated": true`. Refs OliviaDB/oliviadb#975

### A backfill holds for versions older than the field

- `schema.md` 4.1, 4.5, `native-protocol.md` 5: a version written before a field existed reads the
  field's `backfill`, by field number, as one written while the field was optional does; indexes that
  hold the field are built again.
- `schema.md` 4.12: a field that is exactly 1970-01-01T00:00:00Z expires nothing.

### A stored vector too long to be searched

- `server-limits.md` 9 and `skipped_namespaces` of `state_search`: a stored vector of more than 4096
  components is left out of a search by vector and its namespace is named; the search does not fail.
  Refs OliviaDB/oliviadb#1200

### Vector lengths in a shared namespace

- `skipped_namespaces` of `state_search`: in the searched namespace, a vector of another principal
  with another length is left out when another vector there fits the query. An expired item counts
  for no length.

### Old records follow the deployed layout

- `schema.md` 4.22: a version written before a field was renamed or removed is answered in the
  deployed layout, by field number; the change stream keeps the written names. Refs
  OliviaDB/oliviadb#1201

### A refused resend of a keyed write

- `transport-errors.md` 3: a later copy that does not connect or is refused (401, 429, 503) keeps
  the outcome unknown. Refs OliviaDB/oliviadb#659

### `txn_result` against an older server

- `sdk-dsl.md` 3: an SDK tells a server without the lookup by the capability
  `txn.idempotency-lookup`, not by the words of its 422. Refs OliviaDB/oliviadb#1193

### `state_delete`: optional `visibility`

- `oliviadb-api.openapi.json`: `state_delete_request` has `visibility` (`private` or `tenant`: only
  that document of the key; not with `prefix` or `all`); the answer can carry
  `tenant_document_remains` and `expired_removed`. Refs OliviaDB/oliviadb#1195

### Typed keys of results

- `sdk-dsl.md` 3.10: how a result and a change record give the node's typed key (`last_step`,
  `node_key`). Refs OliviaDB/oliviadb#356

### Variants in the class model

- `sdk-model.md` 1.5: the cases of a `variant on` as the application's own types.
  Refs OliviaDB/oliviadb#634

### DL/I

- `dli-programs.md`: a hashed database is compared with its randomizing module when it is opened
  and refused when another module wrote it. Refs OliviaDB/oliviadb#1174

### Network API

- `native-protocol.md` 4.11: the values of `returning` are written as a read writes them.
  Refs OliviaDB/oliviadb#856

### Agent memory

- `memory-index.md`: retracting a claim gives back what it had ended.
  Refs OliviaDB/oliviadb#1020
- `memory-retrieval.md` 2: a search with `alternatives` puts the more specific scope first
  among equal scores. Refs OliviaDB/oliviadb#1005
- A recall with `alternatives` says whose each value is where values come from more than one
  scope (`holds_for_you`). Refs OliviaDB/oliviadb#1006

### Data catalog

- `native-protocol.md` 5, capability `catalog.fields`: each type lists what the profile reads
  (`fields`, `masked`, `partial`) and writes (`writable`), `rows`, and the catalog has
  `idempotency_keep`. A type no grant covers is no longer listed; a type the profile only writes
  is. `sdk-model.md` 1.4: what `open` does with it, and against an older server.
- `native-protocol.md`: 422 `reason` `idempotency-not-kept`.
  Refs OliviaDB/oliviadb#626
- `native-protocol.md` 4: route `0x16 CATALOG`, the data catalog over the native protocol
  (capability `catalog.native`). `sdk-model.md` 1: a client over the native protocol checks its
  classes at `open`. Refs OliviaDB/oliviadb#626

### SDK model (draft)

- `sdk-model.md`: the application's own classes as the runtime model (0.7.1), with
  `conformance/model-operations.json`. Refs OliviaDB/oliviadb#626, #629, #630, #631, #632,
  #634, #635.
- SDK DSL 3.9 to 3.11 and 3.2, 7: `insert_many` in API 2, one set of verbs for write results and
  change records, ordered children by identity, one page vocabulary, async forms.
  Refs OliviaDB/oliviadb#356, #353, #354, #352.
- `sdk-model.md` 5.1: a work that only reads is confirmed with `batchGet` where it can be, because
  `POST /v1/txn` needs the write scope even when it writes nothing. The confirmation compares `layout`
  and `fields`, not versions.
- `sdk-model.md`, third draft, after the Python pilot: listings have key range, order and limit (3.2);
  `find_by` and `list_by` take the index's fields and values; refusals of ad-hoc checks and without a
  declared exception (6); `AlreadyCommitted`; what a client learns from a refusal; signatures in four
  languages (11).
- `sdk-model.md`: `AlreadyCommitted` carries receipts; Java names; the class check over the native protocol.
- `sdk-model.md`: an `after` `require` is sent after the writes; Java's Spring names.
- `sdk-model.md` 5.5: the `Idempotency-Key` header value is unquoted; a conformance case for it.
- `sdk-model.md` 5.5: the receipts of a stored result are of writes only; a
  `require` is one (it advances the node's version).
- `sdk-model.md` 11: TypeScript names of child collections and conditions.
- `sdk-model.md`: Rust opts into the model with `#[olv(model)]`; `db.save(&mut loaded)` refreshes in place.
- `sdk-dsl.md`: how the SDKs treat a token given as a function (#1153).

### DL/I

- DL/I client mode: a connection and a session for each scheduled program, and what happens at the server's connection limit; C ABI 24, `oliviadb_program_outcome`, and which commit point `oliviadb_outcome` asks about.
- DL/I programs: the schedule option `online` and HELLO's `dli_online`; calls that reserve are not run ahead.
- DL/I bulk records: what is text follows the `FIELD` statement; other values carry the mark of their runtime (`x037:`, `x819:`, `x819le:`); `--high-values`; the load status names the server's `runtime`.
- DL/I databases with EBCDIC key order: the note in `CURRENT`, the catalog record, `--key-order ebcdic`, `key_order` and `key_ranges` of a bulk load.

### Changed

- `server-limits.md` 15: what a start says when `history` changed, the `history` member of
  `/v1/admin/stats`, and `known_at` of agent memory, which is answered whatever `history` is.
- `operational-utilities.md`: the type statistics have the key class `index_marks` (the marks of
  the index build, which were counted as an index of kind `other`).

- `server-limits.md` 7, `schema.md` 6.2: the default bound on the records of a `txn scope cross`
  transaction without `max` is 100 (it was 16), or `max_records` when that is smaller; only a
  `default_records` that is written may not exceed `max_records`.

## [0.7.0] - 2026-12-25

### Added

- `storage-format.md`: symbolic checkpoint records, with the GSAM positions XRST restores.

- `memory-index.md` Erasure: an erasure is recorded before it runs and completed when the
  store is opened again; the answer has `finished_interrupted`. The same for the erasure of a
  native data subject (`native-protocol.md`). Refs OliviaDB/oliviadb#1052.

### Transactions: what `read` guards

- `read` in a transaction guards the node it returns, not what is under it. The documentation said
  "or anything under it", which was not so. New: `unchanged_since_aggregate` (the node and everything under it; refused
  under `rows` rules and above 100,000 nodes).
- API 2, inside a transaction: the read the commit does not check is `peek` (it was `get` before the
  release). `read` is checked. The same word no longer means opposite things in two APIs; API 1 keeps
  `get`, unchecked, as released.

### Changed (DL/I server: the operator's requests)

- `native-protocol.md` 4.1 and 5: what a profile does not show is not named in type descriptors, `GET /v1/layouts/{id}` and the data catalog (which needs the read scope); vector search `examined` counts visible candidates only.
- `oliviadb serve`: `unfreeze`, `pitr_begin` and a statistics reset only for the server's own user
  on the local socket (over TCP with `--tcp-admin`, until 0.8.0); baselines only below
  `--pitr-dir`: server-limits.md 16.1.

### Clarified

- `memory-retrieval.md` 2: a record's visibility holds in every status and answer, the change
  stream included.
- `memory-retrieval.md` 2: what a subject under legal hold gives a normal reader (nothing).
- `memory-retrieval.md` 2: a joined name leads to an entity only for who sees something of it.

### Logins, TLS and reload

- `native-protocol.md`: `READY`'s `server` has no version; the pause after a failed `AUTH` is
  counted per peer (the user id on a Unix socket) and shared with the SQL listener; each failure
  is audited.
- `server-limits.md`: the SQL listener takes TLS 1.3 and TLS 1.2 (ECDHE with AEAD),
  `sql.require_tls13` makes it 1.3 only; a reload reads the API keys, the TLS certificate and
  `sql.users`. Refs OliviaDB/oliviadb#1106

### History kept

- A server releases replaced versions of every kind of data after its `history` setting (30 days by
  default, `all` to keep everything): server-limits.md 15, native-protocol.md 4.10.

### Fixed

- `native-protocol.md` 4.11: a `put` that sends a masked or hidden field needs the `update`
  grant on it.

- `schema.md` 6.2: a `move` with `rewrite_refs` that would rewrite a record the profile's `rows`
  rules hide is refused (403), as a delete is (0.6.12).

- A call that needs a key's `admin`, `read` or `memory` right is said to need that **scope**, not that "profile" (a profile is the schema's access profile). Wording only.
- `memory-retrieval.md` Times: a time of day needs `Z` or an offset (a time without one is refused, it was read as UTC); `T` and `Z` may be lowercase (RFC 3339 5.6). Refs OliviaDB/oliviadb#1001, OliviaDB/oliviadb#1002
- OpenAPI `Problem`: `expected_revision` and `actual_revision` of a state write's 409 version conflict are documented; they are decimal strings, as every 64-bit member of a problem document. Refs OliviaDB/oliviadb#984
- `native-protocol.md` 6.4: a DL/I character field of n bytes is `string(2n)`, so a letter of the code page beyond ASCII is text, not `x:`. Refs OliviaDB/oliviadb#996
- `native-protocol.md` 6.4: a DL/I listing goes on after a segment that has been deleted; the `next` of a type with ordinals is an opaque continuation; `after` texts that cannot name a place are 422. Refs OliviaDB/oliviadb#994
- `server-limits.md` 14, OpenAPI: `ttl_ms` of agent state has a maximum of 100 years; a larger one is 422. Near 2^64 it wrapped and the written document was expired at once. Refs OliviaDB/oliviadb#927

### Added

- `native-protocol.md` 4.12, OpenAPI: `server` in the answer of `GET /v1/capabilities` (version, commit, build profile).
- OpenAPI: the Mem0-compatible routes (operations `mem0_*`), with open request and answer schemas, so that a client can tell the ones that read (`POST /v2|v3/memories/`, `/memories/search/`) from the ones that write. Refs OliviaDB/oliviadb#1011.
- `native-protocol.md` 2 and 5: the length of a frame a client accepts, and what a client refuses in a descriptor or a row; `conformance/native-refusals.json`. Refs OliviaDB/oliviadb#967, OliviaDB/oliviadb#968.
- `schema.md` 3 "Values as text" and `conformance/value-parse.json`: what every parser of a date, a timestamp and a decimal takes and refuses. Refs OliviaDB/oliviadb#341
- `transport-errors.md` and `conformance/transport-errors.json`: one table, for every client library and transport, of what a failed request is (not sent, retryable, retried with one address and with several, error class, text). Refs OliviaDB/oliviadb#1009, OliviaDB/oliviadb#1013, OliviaDB/oliviadb#1014, OliviaDB/oliviadb#1015.
- `dli-programs.md` 2.5: C ABI version 22, `oliviadb_program_pcb` and `oliviadb_set_pcb_list`, for a COBOL program without a PCB list. Additive.
- SDK DSL 3.8: watching in API 2, typed changes (OliviaDB/oliviadb#335).
- SDK DSL 3.7: include for `--api 2`, the nodes a page's reference field names (OliviaDB/oliviadb#335).
- SDK DSL 3.4, 3.5: API 2 reads give the version; totals of an API 2 listing (`count`, `sum`, `min`, `max`, `avg`, `group_by`). Refs OliviaDB/oliviadb#335.
- SDK DSL 3.6: a node with what is under it in API 2 (subtree types, `get_tree`, `rest`). Refs OliviaDB/oliviadb#353
- SDK DSL 4: the error classes for 413 and 429.
- SDK DSL 3: a delay with jitter and a cap before a transaction function runs again after a 412.
- SDK DSL 4: a 401 has its own error class in every SDK. Refs OliviaDB/oliviadb#262.
- `native-protocol.md` 4.15, OpenAPI: transaction handles (capability `txn.id`): one opaque string (version, 128 random bits, route) under which a write's receipt is kept; `txn_id` in `POST /v1/txn`, header `OliviaDB-Txn-Id`, `lookup` with it answers `committed`, `refused` or `never` (which closes the handle); problem types `txn-id-conflict` and `txn-id-closed`. Refs OliviaDB/oliviadb#872.
- `native-protocol.md` 4.11, OpenAPI: an operand may name a field of another node (`{"field", "of"}`,
  capability `txn.condition-of`); a 409 `exists` or `unique-index` lists every such conflict of the
  transaction in `conflicts` (capability `errors.conflicts`). Refs OliviaDB/oliviadb#321, OliviaDB/oliviadb#326.

### Changed

- `COMPATIBILITY.md`: clarify pre-1.0 network API policy (before 1.0 a minor release may change the v1 API with every change listed in that release's upgrade guide; patch releases never do; no N-1 promise before 1.0). Refs OliviaDB/oliviadb#701.
- `schema.md` 6.4 and `native-protocol.md` 4: single-node writes (`POST`, `PUT`, `PATCH`, `DELETE` `/v1/aggregates/...` and native `0x05 WRITE`) share `POST /v1/txn` idempotency storage, answers (`values` with `returning`), and conflicts; routes that cannot honour `Idempotency-Key` / `idempotency-key` refuse it with 400 naming the header. Refs OliviaDB/oliviadb#322.
- SDK DSL 3: an API 2 write compiles only for what the profile grants (marker types on keys, drafts and patches). Refs OliviaDB/oliviadb#355
- MCP data tools: a node in an answer has no `layout` unless the call says `"include": ["layout"]`; the HTTP routes and the native protocol send it as before. Refs OliviaDB/oliviadb#932.
- SDK DSL 3.1: generated condition types and `require`, `IndexName` constants, a field of another node in a condition, the `conflicts` of a 409, in the four SDKs. Refs OliviaDB/oliviadb#321, OliviaDB/oliviadb#326.
- `native-protocol.md` 4.5 and 4.6: a sealed `next` is read by every server of the store (the key is derived from the master key), no longer only by the process that made it. Refs OliviaDB/oliviadb#340.
- `native-protocol.md` 4.6: with `where`, `limit` is the most matches a page holds, no longer the nodes examined (at most 1000 per page); `next` null is the only sign of the end, and a `next` after a hidden node is sealed. A filtered page now returns up to `limit` matches. Refs OliviaDB/oliviadb#340.
- Typed DSL: the identity of a twin, from a node read or an insert's answer (Refs OliviaDB/oliviadb#352).
- Typed DSL: a typed null in conditions on an optional field, in every language (Refs OliviaDB/oliviadb#280).
- SDK DSL 4: `XPath.from_text` / `fromText`, the typed path of a node from the text the server gave; another type is refused. Refs OliviaDB/oliviadb#356.
- SDK DSL: a generated `node()` refuses a model whose `path` is not the one it was read with (Refs OliviaDB/oliviadb#557).
- SDK (sdk-dsl.md 3): `t.read(node)`, a read that the commit checks; `txn_result(key)`, the stored
  result of an idempotency key. Refs OliviaDB/oliviadb#351, #322.
- SDK (sdk-dsl.md 3): a transaction function runs again only for a version the run read itself; a
  stale version the caller gave is refused at once. Refs OliviaDB/oliviadb#351.
- Native protocol 4.14, fetch plans: `?fetch=` reads a node and the children it names (with order, limit or a key per level) at one version; capability `read.fetch`. Refs OliviaDB/oliviadb#324.
- Schema 4.22: field numbers may be left out of `.olv`; a generated `.lock` file and the deployed schema keep them, `renamed from` renames, removed numbers are retired (`NodeType.retired`). Schemas with numbers stay valid; no stored change. Refs OliviaDB/oliviadb#877.
- Native protocol 4.10: which reads take `as_of` (lookups and finds included; `async` indexes and search refuse it), how long versions are kept (`limits.history_ms`), and the 410 below that floor with `oldest_version` and `oldest_time`; SQL `AS OF TIMESTAMP` takes RFC 3339. Refs OliviaDB/oliviadb#325.
- Schema 4.21 and native protocol 4.11: named conditions (`condition NAME: [after] EXPRESSION`) declared on a node type and asked for by a write with `require`; the 412 `condition-failed` names them (`declared: true`; capability `txn.require`). Refs OliviaDB/oliviadb#321.
- SDK DSL 8: change streams, one behaviour in every SDK and on both transports (credit tied to the consumer, HTTP paged pull, resumption by position, `PositionExpired`). Native protocol 3 and 4: CANCEL frees the event-stream slot before the next frame is handled; a 410 of a change stream has `reason` `position-expired`, `position` and `oldest_position`. OpenAPI: `GET /v1/changes` declares 410. Refs OliviaDB/oliviadb#333, OliviaDB/oliviadb#354.
- Schema 6.4, idempotency keys: single-node writes and the MCP `aggregate_txn` tool take the key; a replay is answered only when the writes are durable; `lookup: true` asks for a key's stored result (409 `in-progress` while it runs, 404 when unknown; capability `txn.idempotency-lookup`); requests naming nodes by type replay; subject erasure removes the erased values from stored results; maintenance removes expired records. Refs OliviaDB/oliviadb#322.
- Schema 4.20: `on delete` rules are judged against everything one delete removes; a `restrict` reference held by another record refuses the delete although a cascade would remove that record too. The answer depends on schema and data only. Refs OliviaDB/oliviadb#453.
- SDK DSL 1: `string(n)` or `string(n chars)` and `string(m chars)` with m at least n read as each other under one field number; a client counts a `chars` limit in scalar values. Refs OliviaDB/oliviadb#647.
- Schema 4.19: `view NAME { from AGG/TYPE  column = [../]name, ... }`, read-only named views in the SQL projection (schema `public`), with the base data's grants, masks and hidden fields; `schema plan` checks them. Refs OliviaDB/oliviadb#454.
- Schema 4.18: `**` before a type name in a path (`Customer/{c}/**/Account/{a}`) leaves out the levels between; in grants it is the full path with any key at those levels, in requests the server finds the one node the caller may act on (409 `ambiguous-path` with the candidates, 404, at most 1000 nodes examined). Refs OliviaDB/oliviadb#452.
- Schema 4.17: `string(n chars)` limits a value in characters (Unicode scalar values), as PostgreSQL `varchar(n)`, JSON Schema `maxLength` and the length annotations of the languages do; `string(n)` stays bytes; stored as 4n bytes; `string(n)` to `string(m chars)` (m at least n) is a widening. Refs OliviaDB/oliviadb#647.
- Schema 4.16: `ref T by INDEX`, a reference that holds the value of a unique index of its target, not its path; checked through the index, `on delete` rules through the reference entries, the target may move, the indexed value does not change while referred to. Native protocol 4.9: a `move` is no longer refused for references by index or by key part, whose entries follow the node. Refs OliviaDB/oliviadb#453.
- Native protocol 4.9: `move` with `rewrite_refs: true` renames a node (same parent) and rewrites the `ref` values that lead to it or below it in the same transaction; the answer has `rewritten`; a key-part reference refuses it; the rename is bounded by the transaction limits (`oliviadb-api.openapi.json`: `TxnOpRelocate.rewrite_refs`). Refs OliviaDB/oliviadb#460.
- Schema 4.15: a `ref` may be a key part (the root of an aggregate with one `string(n)` key part): the node is checked on insert, `on delete` rules apply, the stored key is the target's key. Refs OliviaDB/oliviadb#457.
- Native protocol 4.11: 404, 409 `exists` and 409 `unique-index` problems of a write have `path` (and `exists` has `existing`). Refs OliviaDB/oliviadb#326.
- Native protocol 4.7: `group_by` keys may be `year(F)`, `month(F)`, `day(F)` of a date or timestamp field. Refs OliviaDB/oliviadb#324.
- Native protocol 4.11: `returning` is also accepted on `insert`; the answer's `values` shows what the node was written with, so an `auto commit_time` field is answered at the insert without a second read. Refs OliviaDB/oliviadb#323.
- Network API: `memory_remove_alias` moves the claims written under the removed name to the entity of that name (they record the name they came in under; claims older than 0.7.0 stay) and its answer has `moved_claims`; the description no longer says facts stay with the entity (`oliviadb-api.openapi.json`). Refs OliviaDB/oliviadb#694
- native-protocol.md 4.6, 4.7: under `rows` rules a `where`, `count` or `aggregate` page, its `scanned`
  and its `next` go by the nodes the rules admit; so do a tree's `each` and cuts.
- schema.md 3: a `!=` predicate is false for an absent `$user` attribute too.
- schema.md 6.4: stored results that hold a data subject's values are sealed under the subject's key;
  expired ones are deleted.
- server-limits.md 8: the Redis facade's limits before authentication and on a command.

- server-limits.md 16: where `oliviadb serve` listens, its request line, connections and first

## [0.6.13] - 2026-12-25

### Fixed

- `native-protocol.md` 4.11: a write answers a caller without the read scope only the values that the
  request gave.
- `dli-programs.md`: `DLI_SCHEDULE` asks for a scope besides the grant of the PSB.

## [0.6.12] - 2026-12-24

### Clarified

- `memory-retrieval.md` 2: a record's visibility holds in every status and answer, the change
  stream included.

### Fixed

- `native-protocol.md` 4.11: `add` is refused (403) on a field the caller does not see in clear.
- `schema.md` 6.2: a delete under a profile with `rows` rules is refused (403) when a node it
  would take with it, below the deleted one or through `on delete cascade`, is one the rules
  hide.
- `schema.md` 6.2: a refusal of a write, whatever its status, names a node only when the
  request named it or the caller may read it; else it says "a node you may not read".

## [0.6.11] - 2026-12-24

### Fixed

- `server-limits.md`: the nesting of an agent state document is at most 100 levels; how a deeper one stored earlier is answered.
- server-limits.md 14: where `oliviadb serve` listens, its request line, connections and first
  request.

## [0.6.10] - 2026-12-24

### Changed

- server-limits.md 3 and 8: how connections that have not authenticated yet share their places
  (native, Redis protocol and SQL listeners), and `max_unauthenticated_per_address`.

## [0.6.9] - 2026-12-23

- server-limits.md 10: `identities_file`, read anew at every reload; `restart_needed` in the
  answer of a reload that finds `jwt` changed.
- native-protocol.md 4.6, 4.7: under `rows` rules a `where`, `count` or `aggregate` page, its `scanned`
  and its `next` go by the nodes the rules admit; so do a tree's `each` and cuts.
- schema.md 3: a `!=` predicate is false for an absent `$user` attribute too.
- schema.md 6.4: stored results that hold a data subject's values are sealed under the subject's key;
  expired ones are deleted.
- server-limits.md 8: the Redis facade's limits before authentication and on a command.

## [0.6.8] - 2026-12-23

- memory-retrieval.md 3 and 5: `memory.facts` has a row for each visible scope with a current
  value; `memory_search` takes `alternatives`, as recall.
- schema.md 4.5: the server and the offline tools make one judgement against the same deployed
  schema; what a tool that applies a refused plan may record; a lower version is refused with or
  without a change.

### Changed

- `memory-retrieval.md` 2, "Times": which members of the memory operations take a time, a `wts` or both, in which forms, and that anything else is refused with 422; `known_at` in milliseconds or as a date is read as a transaction time. OpenAPI: the descriptions of these members and `valid_from` of a fact (integer or string). Refs OliviaDB/oliviadb#926.

## [0.6.7] - 2026-12-22

No change to the specifications; the compatibility row names 0.6.7.

## [0.6.6] - 2026-12-22

No change to the specifications; the compatibility row names 0.6.6.

## [0.6.5] - 2026-12-21

No change to the specifications; the compatibility row names 0.6.5. The clients are released as 0.6.5 (2026-12-22, no functional change since 0.6.4), which code generated by the 0.6.5 server names.

## [0.6.4] - 2026-12-21

### Changed

- `native-protocol.md` 3 and 4.12: on a CHANGES stream `limit` (1 to 1000, default 100, 422 outside) is the size of one read of the change log, as the batch of `GET /v1/changes`, and does not end or bound the stream (it went on until CANCEL, as it did; the text read as if `limit` stopped it); a stream that was cancelled or whose credit ran out has no CAUGHT_UP (the text said `limit` too); `txn.idempotency` is a capability name (`idempotency_key` of a transaction, replay across HTTP and the native protocol and after a restart, 409 for another body) and is no longer listed as not offered; the capabilities summary of `oliviadb-api.openapi.json` names it (OliviaDB/oliviadb#597).
- Network API: `state_put_request` has `items` (up to 1,000 documents of one namespace written in one transaction, all stored or none; an item is `{key?, value, ttl_ms?, index?, vector?}` and one without `key` is appended under a fresh increasing key as `state_append` does; the answer is `items`, one `{key, version}` per item in order; not with `key`, `value`, `ttl_ms`, `expected_revision`, `index` or `vector` of the request); `key` and `value` are no longer `required` by the schema (`oliviadb-api.openapi.json`, `server-limits.md`). Refs OliviaDB/oliviadb#550.
- Network API: `state_delete_request` has `all` (true: every document of exactly the named namespace, not those of the namespaces below it, in one write; not with `key` or `prefix`) (`oliviadb-api.openapi.json`).
- `native-protocol.md` 4.10: a read as of a time (or version) still to come waits up to one second for it to arrive on the server's clock before answering 412 `not-yet-visible` (OliviaDB/oliviadb#568).
- OpenAPI: every array schema has `items`: the answers of `memory/recall`, `data/recall`, `memory/facts/list`, `memory/episodes/list`, `memory/query` (a row), `state/list`, `state/search`, a proposal's `records` (`[aggregate, key]`) and a watch's `events` describe their elements, so a generator no longer drops them (OliviaDB/oliviadb#590).
- `native-protocol.md` route table: a GET or LOOKUP request that gives `shape` is answered as JSON in that shape (`v2`: `items`), not in row form, as one that gives `count` is (OliviaDB/oliviadb#586).
- Native protocol: the answer to a failed AUTH has the problem type `.../problems/unauthorized` (as
  HTTP's 401); the back-off section says that the HTTP listener applies the same back-off and shares the
  count, that a success does not reset it and that clients behind one address share it
  (`native-protocol.md`, OliviaDB/oliviadb#660).

## [0.6.1] - 2026-12-20

### Changed

- The repository is REUSE 3.3 compliant (`REUSE.toml`, `LICENSES/`, a `reuse lint` step in `check.sh` and CI) and has a REUSE badge.

### Added

- `native-protocol.md` 4.13: integers and floats on the wire. An integer in a request lies in -2^63 ..= 2^64 - 1 (422 naming the member otherwise); an integer in a result above 2^53 - 1 in absolute value is a decimal string, in both signs (negative ones were numbers); a float64 round trips bit for bit and a stored document is returned as written. RFC 8259 section 6, IEEE 754-2019 section 5.12.2. Refs OliviaDB/oliviadb#855, OliviaDB/oliviadb#856.
- Storage format: table format 4, LZ4 compression of data blocks with a codec byte per block
  (`storage-format.md`).
- Network API: agent memory alias removal (`memory_remove_alias_request` and its route), erasure
  scope and the related memory routes (`oliviadb-api.openapi.json`).

### Changed

- Server limits: a long text sent to the embedder is embedded by parts instead of refused
  (`server-limits.md`).

## [0.6.0] - 2026-12-18

### Added

- Native protocol route `0x15 FIND` (`GET /v1/find/{type}`), JSON answer. Refs OliviaDB/oliviadb#114.
- OpenAPI: `shape=v2` (or `Accept: application/vnd.oliviadb.v2+json`) on listings, `batchGet`, `lookup`, `find` and memory `facts/list` answers the collection as `items`; the old shape carries `Deprecation: true`; `POST /v1/aggregates:batch-get`, `/v1/admin/aggregates:erase` and `/v1/admin/subjects:erase` are aliases. Refs OliviaDB/oliviadb#259.
- OpenAPI: `GET /v1/openapi/schema.json` (`openapi_schema`): the document of the deployed schema as the caller's profile sees it, with typed `fields` (`<Type>Fields`, `<Type>Node`) and the operations of each granted node type's path. Refs OliviaDB/oliviadb#313.
- OpenAPI: `GET /v1/find/{type}` (tool-less route `aggregate_find`): ask a native node type by the value of its fields (`by`, `key`) and let the server choose a synchronous index whose leading parts are those fields; 422 `no-index` when there is none. Refs OliviaDB/oliviadb#114.
- `native-protocol.md` 3, 4 and 4.12: CAUGHT_UP (`0x19`, HELLO option `change_caught_up=1`, capability `watch.caught-up`): a CHANGES stream says once that it has delivered every change up to the head fixed at its open, so a client can read a bounded backlog without guessing the end from silence. Refs OliviaDB/oliviadb#354.
- OpenAPI: `POST /v1/admin/memory/aliases` (tool `memory_add_alias`): make `alias` another name of the entity `entity`; an alias that already names another entity is refused.
- OpenAPI: `lexical` of `POST /v1/state/search` (tool `state_search`): a text query is ranked by BM25 alone; the answer's `score_scale` is then `bm25`. Refs OliviaDB/oliviadb#429.
- OpenAPI: `POST /v1/state/get_many` (tool `state_get_many`): up to 100 keys of one namespace in one call, `items` with one entry per key in the order asked (the document or null); `server-limits.md` lists the bound. Refs OliviaDB/oliviadb#430.

### Changed

- `schema.md` 6.2: a service profile with no `txn scope` line whose direct writes name several aggregates is `txn scope cross`; `txn scope aggregate` keeps one aggregate. Refs OliviaDB/oliviadb#264.
- OpenAPI: key scope `write` (`memory` stays an alias), state `revision` and `expected_revision`, `memory_read` `before_count` and `after_count`, `as_of` as an RFC 3339 time on exports and DL/I reads. Brought here from the copy in oliviadb, where it was edited first. Refs OliviaDB/oliviadb#257, Refs OliviaDB/oliviadb#264.
- `native-protocol.md`: sections 4.3 (swarm claims) and 4.4 (batch get) stand in order after 4.2; the numbers and text are unchanged. Refs OliviaDB/oliviadb#264.
- OpenAPI: `POST /v1/txn` declares 410 (an `unchanged` operation names a version older than the history kept); a read of a node declares the `ETag` header and the writes to a node the `If-Match` and `If-None-Match: *` request headers (412 `precondition-failed` when they do not hold, checked inside the write's transaction); an unknown member of a node write or a transaction operation is 422. Refs OliviaDB/oliviadb#259.
- `schema.md` 6.6 and the schema JSON Schema: `ref ... on erase keep|cascade` erases the nodes that refer to an erased data subject; `on erase seal` is not part of the language; `on_erase` in the canonical form only for `cascade`. Refs OliviaDB/oliviadb#331.
- OpenAPI `memory_recall` answer: `overhead_tokens`, the tokens of the pack no item carries (the pinned prefix, the `## Memory` header, the notice about unchecked text); the items' `tokens` plus it equal `tokens`. Refs OliviaDB/oliviadb#284.
- `native-protocol.md` 4.10 and the OpenAPI document: a version in an answer is always a decimal string (it was a number below 2^53: a transaction made only of `check` operations answered `"version": 0`, which a client generated from the document, typed string, could not read). The document types the versions of change records, vector search, index lookups, proposals and bulk export as strings, and `read` is an operation of `POST /v1/txn` of every server. Refs OliviaDB/oliviadb#313.
- `path-keys.md` composite keys: twins under a key whose first part is `desc` are placed before the older twins (newest first); other keys place them after. Refs OliviaDB/oliviadb#378.
- `schema.md` 3: an ordered index may have an optional part; a node without a value for it has no entry in the index (a `unique` index lets any number of nodes be without one). A vector index part stays required. Refs OliviaDB/oliviadb#217
- `schema.md` defaults: a keyed child type that says neither `unique` nor `duplicate` is unique, as a root is (it had duplicates, a repeated key made a twin). A schema that relied on the old default writes `duplicate`; a plan from the old kind to the new is refused as any change of twin kind. Refs OliviaDB/oliviadb#247

### Added

- `operational-utilities.md` and OpenAPI: `GET /v1/admin/index-advice` (native `ADMIN_STATS` with path `index-advice`): the indexes the workload is missing, unused indexes and redundant ones, from the reads since the server started.
- OpenAPI and `memory_recall`: `thread_only` keeps only the episodes of `thread` in the pack (facts and digests carry no thread and are left out); it needs `thread`.
- `dli-programs.md` 3.9 and `native-protocol.md` 3: compact DL/I call frames (`0x47`-`0x4A`, HELLO option `dli_compact=1`): a call's mask and areas, and an answer's, are sent as the bytes that differ from the last call of the program on the PCB; old clients and servers keep the frames of 3.2 and 3.6. Refs OliviaDB/oliviadb#202
- `native-protocol.md` 4.11 and 4.12, OpenAPI: conditions on a write (`where`, `after`, operands that are fields or arithmetic, named conditions), `if_version` and `scope: aggregate` (also on `unchanged`), `returning`, `op_index` and `reason` in refusals, the problem type `condition-failed`; `GET /v1/capabilities` and the `features` and limits of READY. Refs OliviaDB/oliviadb#321, OliviaDB/oliviadb#250, OliviaDB/oliviadb#320, OliviaDB/oliviadb#326
- `schema.md` 3, 4.9a and `native-protocol.md` 4.1a: a full-text index, `index NAME text on TYPE(fields) language en|none`, and `POST /v1/text-search/{index}` (BM25, phrases, prefixes, `where`, hybrid ranking with a vector index by reciprocal rank fusion). Refs OliviaDB/oliviadb#220.
- `native-protocol.md` 4.1 vector search: `where`, a condition object as in 4.6, applied inside the nearest-neighbour search together with `filter` and the rows rules; the answer has `examined` and `matched` counts when a condition is given. OpenAPI `where`. Refs OliviaDB/oliviadb#221.
- `native-protocol.md` 3 and 4: `STARTED` (0x18), the first frame of a CHANGES stream, carries the position the stream starts after, fixed before the server acknowledges the request; HELLO option `change_started=1`; the `started` event of the HTTP event stream. A write made after STARTED is delivered, one made before it is not (from `now`). Refs OliviaDB/oliviadb#379.
- `schema.md` 3: a `unique` index is maintained in the writing transaction whatever its `mode` (an `async unique` index is no longer unchecked). Refs OliviaDB/oliviadb#219
- `schema.md` 3, 4.5, 7: a partial index, `index NAME on PATH(...) where FIELD (= | != | in | is present)`: a node has an entry only when the condition is true; the IR member `where`; the plan rebuilds an index whose condition changes. Refs OliviaDB/oliviadb#217
- `native-protocol.md` 4.8: `as_of` takes an RFC 3339 time as well as a version (the newest version of its millisecond); the version layout; `not-yet-visible` is retryable and a different problem type from `precondition-failed`; `batchGet` answers `version` as the other answers do. Refs OliviaDB/oliviadb#325, OliviaDB/oliviadb#312
- `native-protocol.md` 4.6: `from` (inclusive) on a listing. Refs OliviaDB/oliviadb#324
- `native-protocol.md` 4.6 and 4.7: `order=desc` on a listing, `group_by` with `count=true` or `aggregate` (`groups` in the answer). Refs OliviaDB/oliviadb#324
- `native-protocol.md` 4.6: `where` takes `and`, `or` and `not` over nested condition objects and several comparisons of one field, in a listing, an index lookup and `check`; three-valued truth for absent fields; limits in `server-limits.md` 13. Refs OliviaDB/oliviadb#367

## [0.5.5] - 2026-12-16

### Added
- Native protocol (`native-protocol.md` 3): flow control of change streams. `CREDIT` (0x23) and the `credit` parameter of CHANGES: the server sends at most as many CHANGE frames as the client has granted, keeps only the position of a paused stream, and ends one that stays paused too long with a resumable ERROR 503 `stream-paused` carrying the position; a stream's slot is free only after the server's END or ERROR. Refs OliviaDB/oliviadb#310, OliviaDB/oliviadb#333.
- Move and copy of a subtree (`native-protocol.md` 4.9, `oliviadb-api.openapi.json`): the operations
  `move` and `copy` of a transaction, with `to` and `position`. Refs OliviaDB/oliviadb#241.
- Tree reads (`native-protocol.md` 4.8, `oliviadb-api.openapi.json`): `depth` with `tree` (also in
  BATCH_GET), `ancestors` (the path from the root to a node's parent, root first) and
  `descendants` (the nodes below a node, in all and by type). Refs OliviaDB/oliviadb#240.

- `COMPATIBILITY.md`: the rule for C ABI 20 (`oliviadb_replace_records`, `oliviadb_export_records`). Refs OliviaDB/oliviadb#366

## [0.5.4] - 2026-12-16

Not published as a whole: the core release, the engine crates, Maven Central and PyPI were not built (the macOS release runners were unavailable). Everything listed here ships in 0.5.5.

### Fixed

- `server-limits.md` 8: the default request rates are 10000 a second per caller and 20000 per client address (500 and 1000 held every HTTP benchmark to about 500 requests a second), and a 429 carries `retry-after-ms` and `retry_after_ms` with the exact wait. Refs OliviaDB/oliviadb#319.
- `native-protocol.md` 6.2: a CHANGE frame of an erased data subject carries the node's path, type and key after `parent` (it has no node to show them), so that a client can decode it and a consumer resumes past an erasure. Refs OliviaDB/oliviadb#308.
- OpenAPI: `POST /v1/txn` has typed operations (`TxnOp`, one schema per `op`, discriminated by `op`) and results (`TxnResult`: `op`, `path`, `deleted`, `values`, `value`); versions are decimal strings; a schema with two types is a `oneOf` (generators refuse the array form); the `{path}` of `/v1/aggregates/{path}` may be sent percent-encoded as one value, as generated clients do. Refs OliviaDB/oliviadb#313.
- `native-protocol.md` 4.5 and the OpenAPI: an index lookup in count mode takes `limit` as visible hits (entries the caller may see), `scanned` equals `count`, a `next` that follows an entry the caller was not shown is opaque or sealed, and a lookup on an index over a masked, excluded or not-`get`-granted field is refused with 403. Refs OliviaDB/oliviadb#302.
- OpenAPI: `memory_feedback` says feedback is per principal and an item is credited once per principal per hour; `swarm_claim` says the claims namespace is written only by the swarm tools. Refs OliviaDB/oliviadb#302, OliviaDB/oliviadb#285.
- `COMPATIBILITY.md`: C ABI 19 for 0.5.0, 0.5.1 and 0.5.2 (the rows said 16), with rules for ABI 18 and 19. Refs OliviaDB/oliviadb#303.
- `sdk-dsl.md`: the Java builder refuses an unset required field and fills no default (#248); the generated forms are the ones the code generates (Java `Children<Account>`, the TypeScript node path `CustomerPath`, the bound value of an `add` in each language, `BankDb`); Python `with db.txn()` runs once. Refs OliviaDB/oliviadb#262, OliviaDB/oliviadb#264.
- `schema.md` 4.5: a regrouped database is unloaded and reloaded with `oliviadb extract` and `oliviadb load` (there is no `oliviadb ims export` or `import`). Refs OliviaDB/oliviadb#290.
- `schema/examples/bank.olv`: the keyed child `Txn` is declared `duplicate` (its twins are the example's intent: the core's codegen tests read them), which the warning for a keyed child with neither `unique` nor `duplicate` asked for. Refs OliviaDB/oliviadb#247.

## [0.5.2] - 2026-12-15

No specification change; the compatibility row names the 0.5.2 releases.

## [0.5.1] - 2026-12-15

### Fixed

- `server-limits.md` 8: the default request rates are 10000 a second per caller and 20000 per client address (500 and 1000 held every HTTP benchmark to about 500 requests a second), and a 429 carries `retry-after-ms` and `retry_after_ms` with the exact wait. Refs OliviaDB/oliviadb#319.
- `native-protocol.md` 6.2: a CHANGE frame of an erased data subject carries the node's path, type and key after `parent` (it has no node to show them), so that a client can decode it and a consumer resumes past an erasure. Refs OliviaDB/oliviadb#308.
- OpenAPI: `POST /v1/txn` has typed operations (`TxnOp`, one schema per `op`, discriminated by `op`) and results (`TxnResult`: `op`, `path`, `deleted`, `values`, `value`); versions are decimal strings; a schema with two types is a `oneOf` (generators refuse the array form); the `{path}` of `/v1/aggregates/{path}` may be sent percent-encoded as one value, as generated clients do. Refs OliviaDB/oliviadb#313.
- OpenAPI: the "erase a data subject" summary no longer says that every copy becomes unreadable: the key is destroyed, so the store and later backups cannot be decrypted, while an earlier backup of the keys still holds it. Refs OliviaDB/oliviadb#227
- OpenAPI: the 200 answer of `GET /v1/aggregates/{path}` accepts the `count` and `aggregate` answers
  (`{count, scanned, next, version[, aggregate]}`), and `NativeNode` has the `next` map of a cut tree. Refs OliviaDB/oliviadb#230.
- `native-protocol.md`: a tree read is cut at 1000 nodes below the requested node (the node itself is not
  counted), not 1000 nodes in all. Refs OliviaDB/oliviadb#231.

## [0.5.0] - 2026-12-14

### Breaking

- `native-protocol.md` 6, `sdk-dsl.md` 3, and the network API: a tree read of more than 1000 nodes is cut, not
  refused with 422. The answer holds up to 1000 nodes and names each cut listing in `next` (HTTP) or `cuts`
  (native), with an empty string when not yet started (`after` empty is no `after`); typed clients expose the
  cut listing as a `Page` with its `next` and the tree's `cuts`. Migration: follow `next`/`cuts` instead of
  expecting 422; the 0.5.0 SDKs do. Refs OliviaDB/oliviadb#15.
- Erasure of a native data subject (`POST /v1/admin/aggregates/erase`, native route `0x0C`) needs a second
  admin's confirmation: the first call answers 202 with `request_state`, and the call is repeated with it to
  erase. Migration: send the returned `request_state` after another admin confirms (valid 15 minutes, single
  use); update clients and runbooks.
- `schema.md` 6.2: a cascade (`on delete cascade`) deletes only into nodes the profile could delete itself, else
  403 and nothing is deleted. Migration: grant `delete` on the child types. Refs OliviaDB/oliviadb#127.
- `schema.md` 6.3: a positional twin of a proposal is pinned as its ordinal at submission, and `unchanged` and
  `check` refuse positional `@n` with 422. Migration: name the twin by its ordinal. Refs OliviaDB/oliviadb#122,
  #123.

### Added

- Aggregates of a field over a bounded listing (`native-protocol.md` 4.7, `sdk-dsl.md` 4,
  `oliviadb-api.openapi.json`, `GET /v1/aggregates/{path}`, MCP `aggregate_read`): `aggregate=sum:F|min:F|max:F`
  over the `limit` examined nodes, exact, `null` for no value, 422 on overflow, 403 for a field the profile
  masks or leaves out; typed `sum`, `min`, and `max` moved out of Open in `sdk-dsl.md`. Refs
  OliviaDB/oliviadb#114.
- `PUT /v1/aggregates/{path}` (OpenAPI `aggregate_put`) and native `WRITE` `method` `PUT` (`native-protocol.md`,
  `sdk-dsl.md` 3): whole-node upsert (200 updated, 201 inserted, answer with `path`, `op`, and `version`) and
  typed `put(coll, New{..})` generation rules. Refs OliviaDB/oliviadb#115.
- Optional fields (`schema.md` 3, 4.1, 4.5, 4.5.1, 7; `native-protocol.md` 5, 7; `sdk-dsl.md` 2): `optional` on
  a field, `null`/`NULL`/maybe values across readers, patch clearing with `null`, presence bytes and new layout
  id only for types with optional fields, trailing native descriptor `presence` section, `schema plan` rules
  (required-to-optional allowed; optional-to-required refused unless a `backfill` clause is given, which every
  reader shows for versions holding no value), and no `NULL` in DL/I-described layouts. Refs
  OliviaDB/oliviadb#148.
- `native-protocol.md` 4.5 and 4.6, `sdk-dsl.md` 3: index ranges (`from`, `to`, `prefix`, `after`, `next`) on
  `LOOKUP`, `where` filters over a listing page (`limit` examined nodes, `next`), and `count=true` on listings
  and index ranges. Refs OliviaDB/oliviadb#114.
- `native-protocol.md` 4.4 and network API: `POST /v1/aggregates:batchGet`, native route `0x12 BATCH_GET`, and
  MCP tool `aggregate_batch_get` (up to 100 nodes, or 10 with `tree`, in one snapshot with per-path status,
  grants, rows, and masks). Refs OliviaDB/oliviadb#116.
- `dli-programs.md` 3.7 and 3.8: negotiated ordered DL/I database-call groups (frames `0x41`/`0x42`, C ABI 17
  `oliviadb_call_group`), groups closed by a commit point (`dli_call_group=2`, `DLI_CALL_GROUP_SYNC` /
  `DLI_GROUP_SYNC_RESULT`, C ABI 18), and independent reads over distinct database PCBs (`dli_call_reads=1`,
  `DLI_CALL_READS` / `DLI_READS_RESULT`, C ABI 19).
- `operational-utilities.md` and `unload-format.md`: database-wide point-in-time recovery, online reorganization
  (`ADMIN_REORG 0x13`), per-type statistics, bulk export/load (`ADMIN_BULK 0x14`) including `kind=dli` (with
  optional `sync=false` leaving the log sync to a later batch, `durable: false` in the reply), and the
  `ims-unload` format.
- `server-limits.md` 11: model request `budget_ms`, 408 retries, lasting refusals as 502 `model-refused`, and
  model health. Refs OliviaDB/oliviadb#163.
- Cross-language conformance cases `conformance/value-text.json` for the four SDKs. Refs OliviaDB/oliviadb#150.
- Native frames: back-pressure for blocking requests and completion deadlines.
- `sdk-dsl.md` 1: `/v1/data/catalog` answers schema name, version, and each node type's current layout id.
- Swarm task claims: MCP tools `swarm_claim`, `swarm_heartbeat`, and `swarm_release`
  (`oliviadb-api.openapi.json`), native route `0x11 SWARM` (`POST /v1/swarm/{claim|heartbeat|release}`), and team
  scope in agent state (`visibility` `team` by default or `tenant`).
- `schema.md` 4.10 and `schema/oliviadb-schema.schema.json`: storage groups. `group <name>` on a node type stores that
  type and its descendants apart from the clustered layout (at most 9 groups besides `primary` per aggregate), an
  imported DBD gives the same through its `DATASET` statements, and the layout is kept in the catalog. A storage
  choice only: key order, positions, parentage, twin order, locks and statuses are those of the clustered layout.
  Refs OliviaDB/oliviadb#204.
- `dli-programs.md` 3.6: call patterns (`dli_pattern`, `programs.pattern_bytes`): the client sends the shape of the
  `GU`, `GN` and `GNP` calls a program repeats after a `DLI_CALL_AHEAD`, and the server runs the steps after it in
  one answer, a run not past the most calls seen in it. Refs OliviaDB/oliviadb#200.

### Changed

- `dli-programs.md` 3.6: read-ahead after `GU` (unqualified `GNP`s under the found segment, up to 1024 calls, was
  64, and bounded by `programs.record_prefetch_bytes`), a read-ahead window kept per PCB that grows while its results
  are used and shrinks when they are not, hold-walk (`GHN`/`GHNP`) read-ahead, and read-ahead carried across a
  `REPL` call. Refs OliviaDB/oliviadb#198, #199.
- `storage-format.md`: tables of 4 KiB blocks or more are written page-aligned with filters after their blocks.
- `server-limits.md` 5 and 10: issuer key sets by URL (`jwt.jwks_url`), `api_keys` reload by `SIGHUP` and
  `POST /v1/admin/reload`, key/JWKS metrics, and audit line fields (`protocol`, `mcp`, SQL login/statement lines,
  `key` on 401; Refs OliviaDB/oliviadb#168).
- `memory-index.md` Erasure and `oliviadb-api.openapi.json`: erase answer `state_items_deleted` and `not_reached`,
  subject export `agent_state`, 404 for unknown subject (Refs OliviaDB/oliviadb#161, #169); `memory_search`
  documented as word search (BM25), plus `memory_recall` `min_score` and `memory_query` descriptions (Refs
  OliviaDB/oliviadb#96, #97).
- MCP tool `memory_erase_subject` (`oliviadb-api.openapi.json`): optional `request_state` and `confirm` arguments
  so clients on MCP revisions 2025-06-18 and 2025-11-25 confirm via `structuredContent`
  `{status: "confirmation_required", request_state, confirm_with}`.
- `native-protocol.md` 4: a committed `TXN` or `WRITE` whose reply exceeds `max_frame` answers 200 with
  `results_omitted: true` instead of ERROR 413. Refs OliviaDB/oliviadb#171.
- `sdk-dsl.md` 2: TypeScript node reads return `[]` for child collections.
- Vector search: adaptive breadth without `ef_search`, and `complete: false` when a filter leaves too few
  candidates in a large tenant.

### Fixed

- `server-limits.md` 8: the default request rates are 10000 a second per caller and 20000 per client address (500 and 1000 held every HTTP benchmark to about 500 requests a second), and a 429 carries `retry-after-ms` and `retry_after_ms` with the exact wait. Refs OliviaDB/oliviadb#319.
- `native-protocol.md` 6.2: a CHANGE frame of an erased data subject carries the node's path, type and key after `parent` (it has no node to show them), so that a client can decode it and a consumer resumes past an erasure. Refs OliviaDB/oliviadb#308.
- OpenAPI: `POST /v1/txn` has typed operations (`TxnOp`, one schema per `op`, discriminated by `op`) and results (`TxnResult`: `op`, `path`, `deleted`, `values`, `value`); versions are decimal strings; a schema with two types is a `oneOf` (generators refuse the array form); the `{path}` of `/v1/aggregates/{path}` may be sent percent-encoded as one value, as generated clients do. Refs OliviaDB/oliviadb#313.
- `native-protocol.md`: `ROWS` head lists every flag bit and the order of its fields (async state, tokens, cuts).
  Refs OliviaDB/oliviadb#84.
- `path-keys.md`: a new twin whose ordinal would exceed 1,024 bytes is refused. Refs OliviaDB/oliviadb#126.
- `schema.md`: enum members must have distinct stored values (Refs OliviaDB/oliviadb#124); an enum widening read
  by older generated code is a `SchemaMismatch` only for a node holding a new member (Refs OliviaDB/oliviadb#85).

### Security

- Proposals: masked fields are always listed as changed, approvers see record keys only where their profile
  grants `get`, and changes the approver cannot see are counted.
- Vector search: readiness wait holds no slot, `min_version` above committed version is refused, and concurrent
  searches per caller are capped.

## [0.4.0] - 2026-12-10

### Breaking

- `sdk-dsl.md`: the Java runtime interface is number 2. Generated Java models end with a
  `Path path` component, and code generated for interface 1 is refused when it loads:
  regenerate it with the `oliviadb` of this release.
- `sdk-dsl.md` 3 and 4: a watch is on the transport's typed class only: `HttpDb.watch(..).send()`
  (a batch) and `NativeDb.watch(..).stream()` (the change stream); Java no longer has `Db.watch`.
- `memory-index.md`: `memory_consolidate` refuses `cool_after_days` (episodes are not cooled).

### Added

- `sdk-dsl.md` 1 to 5: Java descriptors (`ModelType.of(..)`, `FieldType`), the node's path on
  every model, `<Schema>HttpDb` and `<Schema>NativeDb`, `NativeTransport` and `NativePool`.
- `native-protocol.md` 6: routes `0x0A` to `0x0F` for layouts and operator reports.
- Vector search over native aggregates: the schema declaration `index NAME vector on
  Aggregate/Type(fields) [using MODEL]` (`schema.md`, JSON Schema `schema/oliviadb-schema.schema.json`,
  example `schema/examples/vector.olv`), the native route `0x09 VECTOR_SEARCH`
  (`native-protocol.md` 4.1), the limits of `server-limits.md` 12, and `POST /v1/vector-search/{index}`
  in `oliviadb-api.openapi.json`.

### Changed
- MCP tools: `oliviadb_path` is `memory_browse` and `watch_create` is `memory_watch` (the REST
  `operationId`s follow; the old names stay deprecated aliases for one release). New tools
  `memory_watch_delete`, `memory_watch_list`, `memory_episode_retract`, `memory_list_facts`,
  `memory_list_episodes` and `memory_export` with routes `/v1/memory/episodes/retract`,
  `/v1/memory/facts/list`, `/v1/memory/episodes/list`, `/v1/memory/export`; new parameters
  `min_score` and `only_matches` (`memory_recall`, `state_search`), `expires_ms`
  (`memory_watch`); `version` in write results and recall facts (generated document
  `oliviadb-api.openapi.json`).
- The MCP tools' input schemas describe every parameter and `memory_recall` and `state_update`
  declare `alternatives` and `create_parents` (generated document `oliviadb-api.openapi.json`).

### Added

- `server-limits.md` 2: `change_interval_ms`, how often open change streams look for new
  changes (default 250, 10 to 60000).
- `schema.md` 6: `mask T.f partial(n, fixed)`, the last n characters after a fixed `***` (the
  value's length is not shown); JSON form `{"how": "partial", "keep": n, "fixed": true}`, in the
  JSON Schema too.
- `native-protocol.md` 6: the last frame of a tree read with `each` carries `cuts` (flag bit 5),
  the listings it cut and their `next`, as the HTTP answer's `next` member does.
- Network API `POST /v1/txn`: `check` with `where`, a precondition on field values (a value, or
  one of `eq`, `ne`, `gt`, `ge`, `lt`, `le` per field); 412 `precondition-failed` with the
  members `path`, `field`, `op`, `expected` only when a value differs. `sdk-dsl.md` 3:
  `t.check`.
- Network API `POST /v1/txn`: `"as"` on an `update` with `add` names the new value of an added
  field, `$name` as a path segment of a later operation uses it as a key, and the answer of the
  update holds the new `values` (a server-assigned sequence for child keys without a read).
  `sdk-dsl.md` 3: bound values in `txn`.
- Problem documents carry `index`, `existing`, `grant`, `limit`, `field` and `target` as
  extension members (RFC 9457, section 3.2): `sdk-dsl.md` 3, `native-protocol.md` 8, the
  openapi `Problem`.
- Attributes with several values (`memory-index.md`, "Valid time and transaction time"): the
  cardinality `many`, declared per attribute with `POST /v1/memory/attributes` (MCP tool
  `memory_attribute`; generated document `oliviadb-api.openapi.json`).
- `memory-retrieval.md` (draft): what `memory_search`, `memory_read` and `memory_query` answer,
  what the caller sees, and the guarantee that the memory log is the source (a stored episode
  is never replaced by a summary; a rejected fact never loses its episode).
- `oliviadb-api.openapi.json`: `POST /v1/memory/search`, `/v1/memory/read`, `/v1/memory/query`.
- Proposals (`schema.md` 6.3): what `propose` grants mean (submit, inspect under the viewer's
  profile, approve as one transaction against the base version, reject, withdraw, expiry,
  stale, erasure, audit), the profile statement `approve proposals of`, its JSON Schema member
  `approves`, the routes `/v1/proposals`, the native protocol route `0x08 PROPOSAL`.

### Changed

- `memory-retrieval.md` section 2 and `oliviadb-api.openapi.json`: the `visibility` of `memory_remember`
  and `memory_assert` is `private`, `tenant` or `team:<name>` (a team of the writer); other values
  are refused, not stored as private.
- `memory-index.md`: episodes are no longer cooled (their text replaced by a summary);
  consolidation never changes an episode. `memory_consolidate` no longer takes
  `cool_after_days`.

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
