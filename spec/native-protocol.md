<!-- SPDX-License-Identifier: Apache-2.0 -->
# The native protocol and the row format, version 1 (DRAFT)

**Status: design, 2026-12-02, reviewed (decisions in section 10). Nothing of it is implemented
yet.**

The network API (`oliviadb-api.openapi.json`, HTTP and JSON) answers a read with JSON text. Every node
carries its full path, its type, its key as an object, its layout id and its fields as text. A
dossier (a customer, 2 accounts with 100 transactions each, a card: 204 nodes) is 65,915 bytes
that way. The server has to parse every key, decode every field and write it out. The native
protocol is the data path for applications and SDKs. It carries the same requests over one
long-lived connection, and it answers reads with **rows**:

* the **structure** goes in a type descriptor, sent once per connection;
* the **data** goes as the node's stored bytes: its key component and its value as the
  layout wrote it. The server copies them, and the client decodes them.

This is the model of PostgreSQL's RowDescription and DataRow, Cassandra's result metadata
and rows, and MySQL's column definitions and rows. HTTP and JSON stay for administration,
curl, browsers and simple integrations. Both front ends call one handler layer, and every
request of the native protocol has an HTTP twin with the same meaning.

Borrowed, by source:

* Framing with a stream id per request, many requests in flight on one connection, and
  server-pushed frames on a stream: CQL binary protocol v4, sections 2.3 "stream" and
  4.2.6 "EVENT".
* Optional lz4 compression of frame bodies, with the uncompressed length first: CQL v4,
  section 5.
* Structure separate from data, and metadata once per statement: CQL v4, sections 4.2.5.2
  "Rows" (the No_metadata flag) and 4.2.5.4 "Prepared"; CQL v5, sections 4.1.6 and 4.2.5.2
  (`result_metadata_id`, the Metadata_changed flag).
* A type byte, then a length, then the body; integers in network byte order:
  PostgreSQL 19 documentation, chapter 54 "Frontend/Backend Protocol", sections 54.1.1
  "Messaging Overview" and 54.1.3 "Formats and Format Codes".
* RowDescription before DataRow: PostgreSQL section 54.2.2 "Simple Query".
* Pipelining: PostgreSQL section 54.2.4 "Pipelining". Here pipelining comes from stream ids,
  and there is no Sync. Every request is independent, and a transaction is one request.
* Asynchronous messages at any time: PostgreSQL section 54.2.7 "Asynchronous Operations".

URLs: `https://github.com/apache/cassandra/blob/trunk/doc/native_protocol_v4.spec`,
`.../native_protocol_v5.spec`, `https://www.postgresql.org/docs/current/protocol-overview.html`,
`https://www.postgresql.org/docs/current/protocol-flow.html`.

## 1. Transport

* **TCP**, on its own port (server configuration `native_listen`), by default **7655**. The
  port lies in the IANA user-port range (1024-49151, RFC 6335 section 6) inside the unassigned
  block 7649-7662 of the Service Name and Transport Protocol Port Number Registry
  (`https://www.iana.org/assignments/service-names-port-numbers/`, read 2026-12-02). No
  well-known product claims it, and it is not an alternative port of HTTP or of another
  database. A registration with IANA follows the RFC 6335 procedure when the protocol is
  stable. With TLS configured, the
  connection is TLS from its first byte, with ALPN `oliviadb/1`. The certificate is the one
  the HTTP listener uses. There is no plaintext upgrade, because that is the cause of
  PostgreSQL's buffer-stuffing issue (section 54.2.10, CVE-2021-23222). Without TLS the
  server accepts connections only on loopback. Plaintext from other addresses needs the
  explicit switch `native_plaintext_remote: true`, and the server then logs a warning at
  start-up naming the listener.
  A client connecting with TLS offers ALPN `oliviadb/1` (RFC 7301) and refuses the
  connection when the server selects another protocol or none. It verifies the server's
  certificate chain against its trust anchors (by default the platform's roots; a client may
  take a CA file instead) and the server's name against the certificate (RFC 6125 section 6;
  a client may take the name to verify when it differs from the host it connects to). A
  handshake that fails either check ends the connection before any frame is sent.
* **Unix socket** (`native_socket`): no TLS, the same frames.
* **Local shared memory**: on the server's node, a client can carry the same frames
  through a shared-memory slot of `oliviadb_shm`, which is the transport of the DL/I local
  call path (`docs/integration.md` in the core, "C ABI version 10"). The Unix socket is the
  guard, and the slot carries the frames. The encoder is the same and only the byte sink
  differs (section 9).

## 2. Frames

**Byte order.** Every fixed-width integer, in frame headers and in bodies (`u16`, `u32`,
`u64`), is big-endian (network byte order, as PostgreSQL section 54.1.3 and CQL v4 section 1).
`varint` is unsigned LEB128, which is little-endian by groups of 7 bits by its definition. The
layout bytes inside a `value` keep the byte order the layout gives each field (`schema.md`
4.1: `binary-be` big-endian, `float-ieee` big-endian, packed decimals as packed). `lp` is a varint length followed
by that many bytes. `str` is an `lp` that holds UTF-8.

```
frame  = length:u32  opcode:u8  flags:u8  stream:u32  body
length = the number of bytes after the length field (10 + body length, minus 4)
flags  : bit 0 compressed body (lz4 block, the body starts with the uncompressed length u32)
         bit 1 more: the response continues in the next frame of this stream
         other bits 0 (a receiver refuses a frame with an unknown bit)
stream : chosen by the client, not 0, unique among its requests in flight; the server
         answers on the same stream; frames of different streams interleave
```

The largest frame is 1 MiB by default (`max_frame`, given in READY). A result that is larger
is sent as several frames with the `more` bit, so the server streams a large tree without
buffering it. Frames are atomic: a frame is written whole or not at all, and the nodes of a
result never straddle two frames.

**The length a client accepts.** A server sends no frame longer than the `max_frame` it
announced, its length field included. A client nevertheless must accept: a frame of up to
`max_frame`, or of 1 MiB (the default) where `max_frame` is smaller; and four times that for a
`CHANGE` frame and for the last `ROWS` frame of a result (the `more` bit clear). The reason:
servers can exceed the announced length in those places. A `CHANGE` carries up to two nodes
(before and after) and their paths and has no continuation; the cut listings of a tree read are
in the last frame only and are not split; a descriptor or an error does not shrink with a small
`max_frame`. A client refuses a longer frame as a protocol error when it has read the header,
before it reads or allocates the body, and closes the connection.

**`more` and CANCEL.** The server checks for a CANCEL of a stream between frames of its result.
When one arrives, it finishes the frame it is writing, sends no further frame of the result
and ends the stream with END. The client discards a result that ended without a frame
whose `more` bit is clear. A CANCEL for a stream that has already finished is ignored. CQL v4 caps a frame at 256 MB (section 2.5) and v5 caps a payload at 128 KiB
(section 2.1). Compression is negotiated in HELLO. A sender may still leave any frame
uncompressed (CQL v4, section 5).

There is no checksum: TCP and TLS cover integrity, and shared memory needs none. CQL v5
added CRCs because its framing layer is separate from TLS (section 2.1). That reason does
not apply here.

## 3. Opcodes

| opcode | direction | body |
|---|---|---|
| `0x01 HELLO` | client → server, stream 1, first frame | `versions: u16 count, u16*`; `options: varint count, (str, str)*` (`compression` = `lz4` or `none`, `client` = name and version, `change_started` = `1`: the client understands STARTED, below; `change_caught_up` = `1`: the client understands CAUGHT_UP, section 4) |
| `0x02 READY` | server → client | `version: u16`; `server: str` (the product's name, with no version: nothing is told before AUTH; `GET /v1/capabilities` has the version); `max_frame: u32`; `options` as in HELLO, the chosen ones |
| `0x03 AUTH` | client → server | `scheme: str` (`token` or `bearer`); `credential: lp` |
| `0x04 AUTH_OK` | server → client | `tenant: str`; `principal: str` |
| `0x10 REQUEST` | client → server | `route: u8`; `path: str`; `params: varint count, (str, str)*`; `body: lp` (section 4) |
| `0x11 DESCRIBE` | server → client | a type descriptor (section 5), sent on the stream of the first result that uses it, before that result |
| `0x12 ROWS` | server → client | nodes (section 6) |
| `0x13 JSON` | server → client | `status: u16`; `body: lp`, the HTTP route's JSON answer (routes without a row form) |
| `0x14 ERROR` | server → client | `status: u16`; `problem: lp`, the HTTP route's `application/problem+json` body |
| `0x15 CHANGE` | server → client | one change record on the stream of a CHANGES request (section 4) |
| `0x16 END` | server → client | the stream ends: the last frame of a CHANGES stream after CANCEL, or of an empty result |
| `0x17 UNDESCRIBE` | server → client | `id: varint`: the descriptor is dropped (section 5); a later use of the type comes with a new DESCRIBE and a new id |
| `0x18 STARTED` | server → client | `position: str`: the first frame of the stream of a CHANGES request, sent when the server has fixed the stream's start (section 4, CHANGES); only when HELLO offered `change_started=1` (READY repeats it) |
| `0x19 CAUGHT_UP` | server → client | `position: str`: on the stream of a CHANGES request, once: the stream has delivered every change up to the head fixed when it opened (section 4, "A bounded read of the backlog"); only when HELLO offered `change_caught_up=1` (READY repeats it) |
| `0x20 CANCEL` | client → server | `stream: u32`: stops a request in flight or a change stream; answered with END on that stream |
| `0x21 PING` / `0x22 PONG` | both | `data: lp`, echoed |
| `0x23 CREDIT` | client → server | `n: varint`, on the stream of a CHANGES request that was opened with `credit`: the server may send `n` more CHANGE frames (section 3, "Flow control of change streams") |
| `0x30`-`0x3F` | both | DL/I programs through the server: DLI_SCHEDULE, DLI_SCHEDULED, DLI_CALL, DLI_RESULT, DLI_END, DLI_OUTCOME, DLI_DONE, DLI_LIBRARY, DLI_MEMBERS, DLI_LAYOUT, DLI_LAYOUT_NUMBER, DLI_CALL_AHEAD, DLI_RESULTS, DLI_SETTLE, DLI_WATCH, DLI_TAKE_BACK (`dli-programs.md`, section 3; draft); HELLO's option `dli_read_ahead` asks for GN/GNP read-ahead, READY's gives the most the server runs (`dli-programs.md` 3.6) |
| `0x41`–`0x42` | client → server / server → client | DLI_CALL_GROUP / DLI_GROUP_RESULT, an ordered group of database calls; HELLO and READY option `dli_call_group=1` (`dli-programs.md` 3.7) |
| `0x47`–`0x4A` | both | DLI_CALL_C, DLI_RESULT_C, DLI_CALL_AHEAD_C, DLI_RESULTS_C: DL/I calls and their answers as the bytes that differ from the last call of the program on the PCB; HELLO and READY option `dli_compact=1` (`dli-programs.md` 3.9) |
| `0x43`–`0x44` | client → server / server → client | DLI_CALL_GROUP_SYNC / DLI_GROUP_SYNC_RESULT, an ordered group closed by a commit point; option `dli_call_group=2` (`dli-programs.md` 3.7) |
| `0x45`–`0x46` | client → server / server → client | DLI_CALL_READS / DLI_READS_RESULT, independent retrievals through distinct database PCBs in one request; option `dli_call_reads=1` (`dli-programs.md` 3.8) |

Start-up runs HELLO → READY (or ERROR 400 for no common version), then AUTH → AUTH_OK (or
ERROR 401). The client then sends REQUEST frames. A REQUEST before AUTH_OK gets ERROR 401. A
client may send HELLO and AUTH together without waiting. The flow is CQL v4's (section 4.1.1
STARTUP, 4.2.2 READY, 4.2.3 AUTHENTICATE, 4.2.8 AUTH_SUCCESS) with the credential in the
first message, because the server knows one kind of credential.

**Authentication** takes exactly what the HTTP `Authorization` header takes: `token`/`bearer`
followed by an API key, or `bearer` followed by a JWT. They give the same principals,
profiles and tenant. There is no new kind of secret. One connection is one caller, except
that a service may make single requests for an end user (section 4, "On behalf of").

**Cancelling** happens on the same connection. PostgreSQL needs a second connection and a
key for this (section 54.2.8). Here the stream id names the request.

**Limits against slow and hostile clients** (all in the server configuration):

* `handshake_timeout` (default 10 s): HELLO through AUTH_OK must finish within it; otherwise
  ERROR (protocol error P11) and the connection closes. After authentication, a frame
  that starts but does not finish within the same duration gets ERROR 408 and the
  connection closes; later bytes do not extend that deadline.
* `idle_timeout` (default 300 s): a connection with no frame in either direction for that
  long is closed. Clients send PING to keep a quiet connection open.
* `max_connections` (default 1024 per listener) and `max_connections_per_address` (default
  256 from one client address, 0 for no limit of its own; `server-limits.md` 8): a connection
  beyond either gets a retryable ERROR 503 right after READY and is closed, if the
  listener's one refusal slot is free. That slot is also available on TLS listeners; extra
  sockets while it is occupied are closed before negotiation.
* Authentication failures: after a failed AUTH the server waits before it answers, 100 ms
  doubling per further failure from the same peer up to 5 s (the count drops after 10
  minutes without a failure), and closes the connection after the third failure on it. A peer
  is an address, or on a Unix socket the user id of the peer process. Each failure is a line
  of the audit log.
  The HTTP, Redis and SQL listeners apply the same back-off and share the count with this
  listener, so the front ends do not differ in what a guesser can try. A successful authentication does not
  reset the count. Clients behind one address (a NAT, a reverse proxy, Docker Desktop's port
  publishing) share it: after a few wrong keys, every later wrong key from that address waits
  up to 5 s until 10 minutes pass without a failure; a request with a correct key is not
  delayed. The answer to a failed AUTH is ERROR 401 with the problem type
  `https://olivia-db.com/problems/unauthorized` (the type HTTP uses) and the code `P12`.
* A frame header that announces a length above `max_frame` is answered with ERROR 413 and
  the connection closes without reading the body. Before AUTH_OK the bound is 16 KiB (or
  `max_frame` where that is smaller), whatever READY says: HELLO and AUTH are small.

**Flow control**: the server limits the requests in flight per connection (`max_streams`,
default 1024, sent in READY). Clients should cap outstanding requests at that value. One
more is answered with ERROR 429 (`P09`, `retryable: true`). Native REQUEST frames that need a
blocking worker, including change-stream polls, share the HTTP blocking pool
(`server-limits.md` 8). If no worker is available within `blocking_wait_ms`, the server
ends the request or poll with ERROR 503 (`busy`, `retryable: true`) without running that
work. A change-stream client can resume at the last position it received.

**Flow control of change streams.** Requests are limited by `max_streams`; the CHANGE frames of a
stream are limited by credit, as HTTP/2's WINDOW_UPDATE (RFC 9113, 5.2) and Reactive Streams'
`request(n)` do for their data:

* A CHANGES request with the parameter `credit=N` (a number of frames, 0 to 4 294 967 295) is
  **credit-controlled**: the server sends at most `N` CHANGE frames, then stops sending for that
  stream. The client grants more with `CREDIT` (`stream` of the header, `n: varint`) as it
  consumes frames; credit adds up and never goes beyond 4 294 967 295. Without `credit` the
  stream is as before: frames are pushed as they are found and TCP's back-pressure is the only
  limit (a slow reader of the connection also slows every other stream of it).
* A frame is one CHANGE record, so a record's descriptor frames (DESCRIBE) are not counted.
* **`limit`** (1 to 1000, default 100; another value or not a number is 422 `invalid-request` naming the
  maximum, as over HTTP) is the size of one read of the change log, the batch of `GET /v1/changes`. It does
  not end the stream and does not bound the number of CHANGE frames: a stream goes on until CANCEL, the
  server's end or an error, whatever `limit` is (with `credit=3` and `limit=2` the stream sends three CHANGE
  frames in two reads; without credit it sends every change after `from`, then waits for new ones). A client
  that wants a bounded read uses CAUGHT_UP (section 4) or `credit`.
* **A paused stream costs no buffer.** With no credit the server does not read the change log
  for that stream: it keeps the stream's position only, and reads from there when credit comes.
  It never holds more than one batch of records for a stream (at most `limit`, and at most the
  credit that is left).
* **A stream that stays paused** for `credit_timeout_ms` (the server's `native_limits`, default
  60 000; 0 is refused) is ended with ERROR 503, problem type `stream-paused`, `retryable: true`
  and a member `position`: the position after the last CHANGE frame it sent, to pass as `from` of
  the next CHANGES request. Nothing is dropped silently: the client either gets every record after
  its position, or an error that names where to resume.
* A CREDIT for a stream that has ended, or that was not opened with `credit`, is ignored (the end of
  a stream and a CREDIT for it cross on the wire). A CREDIT on stream 0 is P06; one whose body is not exactly one varint is P01; both close the connection.
* **CANCEL frees the event-stream slot.** The slot a CHANGES stream takes against the
  per-principal and server-wide limits of open event streams (`server-limits.md` 2) is free before
  the server handles the next frame of that connection after its CANCEL, so a client that cancels
  and opens again on one connection is not refused for the stream it cancelled.
* **A stream's slot is the server's**: the stream id, and the place it takes against `max_streams`
  (P09), is free again only when the server has sent END or ERROR on it, not when the client
  decides to stop reading or sends CANCEL. A client that opens a stream under an id before it has
  seen the END of the earlier one on that id, or that counts a cancelled stream as free, finds
  P09 (`more than max_streams streams in flight`) under load; it counts a stream as in flight until
  END or ERROR arrives.
* Over HTTP (server-sent events) the same pause is TCP's: the server reads the change log only as
  fast as the connection takes the events, and keeps no queue for a client that does not read.

## 4. Requests: the HTTP routes, one to one

A REQUEST names a route of the network API. `path` and `params` are the route's path
(after its prefix) and query parameters, and `body` is its request body. The answer is what
the HTTP route answers, as ROWS for reads with a row form and as JSON otherwise. One
handler serves both front ends. The test suite runs every case through both, and it
compares the rows, decoded by the Rust SDK into the JSON form, with the HTTP answer
byte for byte.

| route | HTTP twin | answer |
|---|---|---|
| `0x01 GET` | `GET /v1/aggregates/{path}` (a node; `tree=true`, `each=N`, `as_of`; a listing: `limit`, `after`, `from`, `prefix`, `to`, `where`, `order`, `group_by`; `count`, `aggregate`: JSON, sections 4.6 and 4.7; `shape`: JSON, `v1` or `v2` as over HTTP) | ROWS |
| `0x02 LOOKUP` | `GET /v1/lookup/{index}` (`key`, `from`, `to`, `prefix`, `after`, `limit`, `as_of`; `count`: JSON, section 4.5; `shape`: JSON) | ROWS (section 6.1) |
| `0x03 SEARCH` | `POST /v1/search/{aggregate}` | ROWS (section 6.1) |
| `0x04 TXN` | `POST /v1/txn` | JSON (the commit's version and results) |
| `0x05 WRITE` | `POST`/`PUT`/`PATCH`/`DELETE /v1/aggregates/{path}` (`params` `method`, optional `idempotency-key` and `txn-id` as on `0x04 TXN`; routes that do not support `idempotency-key` refuse it with 400 naming `Idempotency-Key`) | JSON |
| `0x07 DLI` | `GET /v1/dli/{path}` (DL/I databases, read only: a segment; `tree=true`; a listing: `limit`, `after`; section 6.4) | ROWS |
| `0x08 PROPOSAL` | `/v1/proposals[/{id}[/approve|reject|withdraw]]`: `path` is what follows `/v1/proposals` (empty, `{id}` or `{id}/action`), `params` `method` (`GET` default, or `POST`) and the listing's `status`, `limit`, `after` (`spec/schema.md` 6.3) | JSON |
| `0x06 CHANGES` | `GET /v1/changes` (`path`: the paths, separated by spaces, which paths never contain unencoded; `from`; `limit`; `credit`, section 3), as with `text/event-stream` | STARTED, then CHANGE frames until CANCEL, then END; each CHANGE body is one record in binary form (section 6.2), its descriptors sent on the stream before it |
| `0x09 VECTOR_SEARCH` | `POST /v1/vector-search/{index}` (section 4.1) | JSON |
| `0x0A LAYOUT_GET` | `GET /v1/layouts/{id}`: `path` is the layout id (one segment, not empty); `params` empty (section 4.2) | JSON |
| `0x0B ADMIN_LAYOUTS` | `GET /v1/admin/layouts` (empty `path`) or `GET /v1/admin/layouts/{id}` (`path` is one layout id); `params` empty (section 4.2) | JSON |
| `0x0C AGG_ERASE_SUBJECT` | `POST /v1/admin/aggregates/erase` (empty `path`; section 4.2) | JSON |
| `0x0D ADMIN_STATS` | `GET /v1/admin/stats` (empty `path`; section 4.2) | JSON |
| `0x0E ADMIN_CHECK` | `GET /v1/admin/check` (empty `path`; section 4.2) | JSON |
| `0x0F MEMORY_INDEX_PURGE` | `POST /v1/admin/memory/index/purge` (empty `path`; section 4.2) | JSON |
| `0x11 SWARM` | `POST /v1/swarm/{claim|heartbeat|release}` (`path` is the action; section 4.3) | JSON |
| `0x12 BATCH_GET` | `POST /v1/aggregates:batchGet` (empty `path`; section 4.4) | JSON |
| `0x13 ADMIN_REORG` | `/v1/admin/reorg` (empty `path`; `params` `method`: `GET` default or `POST`; optional `id` on GET) | JSON |
| `0x14 ADMIN_BULK` | `export` or `load` as `path`; `params` `method` (`GET`, or `POST` for `load`) and the HTTP parameters of `/v1/admin/bulk/{export,load}`; body is the JSON batch of a `POST` | JSON |
| `0x15 FIND` | `GET /v1/find/{type}` (`path` is the node type's path; `params` `by`, `key` and those of LOOKUP; the answer is the HTTP route's JSON: `index`, the index the server chose, and the entries of LOOKUP) | JSON |
| `0x16 CATALOG` | `GET /v1/data/catalog` (empty `path` and `body`; `params`: none but `traceparent`; capability `catalog.native`, section 4.12) | JSON |

**On behalf of.** A connection authenticated with an API key that has `act_for` may send
the parameter `on-behalf-of` in a REQUEST's `params`: the end user's token, `bearer <jwt>` or
the bare token, as the HTTP header `OliviaDB-On-Behalf-Of` carries it. The server takes the
parameter out of `params`, validates the token as an `Authorization` token, and refuses the
request, before the operation, with 401 (the token does not validate) or 403 (the key has no
`act_for`, the user's principal is not in it, or the user is of another tenant). Otherwise the
request is the end user's: the profile of the user's principal, the user's attributes
(`$user.*` in `rows` rules) and the user's tenant apply, and the audit line names the user's
principal and the service key. The rate limit of the request is the service's. An answer that
opens a stream (CHANGES, a read in row form) keeps the identity it opened with. The service
key's own validity is checked again as for any connection; the end user's token is verified
when the request starts.

**An answer to a write that does not fit a frame.** A TXN or WRITE whose success answer is
longer than `max_frame` is not an error: the transaction has committed, and ERROR 413 would
say "nothing happened" and invite a retry that applies the write twice. The server answers
200 with the same document where `results` is `[]` and `results_omitted` is `true`; the
`version` is the commit's. If even that does not fit, the answer is only
`{"version": ..., "results_omitted": true}`. A client that needs the per-operation results
reads the data back (GET). The 413 for an answer applies to reads only, which change
nothing.

GET, LOOKUP, SEARCH and DLI have a binary row form, and CHANGES has CHANGE frames. VECTOR_SEARCH,
TXN and WRITE use the HTTP JSON result. Write bodies are HTTP JSON too. A later version may send field values
as layout bytes, encoded by the client from the descriptor of the type's current layout
(open point 2).

### 4.1 Vector search

In a VECTOR_SEARCH request, `path` is the percent-encoded name of a declared vector
index. `params` must be empty. `body` is a UTF-8 JSON object:

| Member | Meaning |
|---|---|
| `query` or `vector` | exactly one: nonblank query text, embedded with the index's model, or a numeric array with the model's dimensions, finite float32 values and nonzero norm |
| `filter` | optional object of non-indexed value-field names of the indexed type and their decoded JSON scalar values; all must equal (JSON representations as read), with current field access checked |
| `where` | optional condition object, as in section 4.6 (`eq`, `ne`, `gt`, `ge`, `lt`, `le` over fields; `and`, `or`, `not`), applied inside the search to a candidate after the rows rules and with `filter`: only a node for which it is true is a result. A field the caller's profile does not show as stored is refused (403), as in a listing |
| `limit` | most results, 1–100, default 10 |
| `budget` | optional whole-result token budget, within the search grant and server limit; without it the lower applicable cap applies |
| `min_version` | unsigned native write version (a JSON integer or decimal string); wait for the index to have applied at least this version |
| `wait_ms` | maximum wait for index readiness, default 2000 with `min_version`, 0 otherwise; 0 polls once |
| `rerank` | boolean, default false; requires query text and a configured reranker |
| `exact` | boolean, default false; true requests the exact scan |
| `ef_search` | optional fixed search breadth for approximate graph traversal, 1–4096; cannot be combined with `exact: true`. Without it the server widens the breadth until the nearest results stop changing (and, with a filter, until enough candidates pass it) |

The result is a JSON frame even on a connection using ROWS for other reads:
`{"results":[...],"version":...,"applied_through":...,"tokens":...,"search_method":...}`.
When `filter` or `where` is given the answer also has `examined` (candidates read and tested that the caller may see) and `matched` (those that passed), so a caller can tell a selective condition from an empty index.
`search_method` is `"hnsw"` if the result used graph candidates or `"exact"` if it used a scan.
`"complete":false` is added when a filter kept fewer than `limit` of the graph's candidates, however
wide the server searched, and the tenant is too large for the exact fallback scan (the server's
`OLIVIADB_VECTOR_FALLBACK_ROWS`): the matches found are returned and `exact: true` scans for the rest. A result is a
native node (`path`, `type`, `key`, `fields`, `layout`) plus `distance`. Versions follow
the native JSON version convention: a decimal string (section 4.10). `version` identifies the snapshot for rights, filtering and the returned records;
`applied_through` is the last fully applied data version, which can be earlier.

Large eligible sets can use an approximate HNSW candidate search by default. It can miss
neighbors even when the index is up to date. An exact fallback can be used for small sets,
restricted profiles, unavailable graphs, or if too few eligible candidates are found.
All candidates, including approximate candidates, are subject to the same current rights,
text validity, and filter checks. Per-field distance is one minus cosine similarity.
Returned neighbors are ordered by the lowest
distance among the node's eligible indexed fields, ascending, then by stored path-key
order. Blank or zero-vector fields are not indexed. Document text is trimmed and
truncated at a character boundary. With reranking, take up to max(80, limit) eligible neighbors from the selected search, concatenate each neighbor's eligible indexed texts in declaration
order, and rank by descending `rerank_score` (ties keep distance order). `distance`
still reports cosine distance. Only complete nodes within the budget are returned.

A `min_version` above the latest version this node has committed cannot be reached by
waiting: it is refused at once with 422. An index still building, catching up on a partial batch, or below `min_version` when the
wait expires answers retryable 503. It does not answer with a partial scan or silently
drop filters. The aggregate's search grant and current read permissions apply (see
[schema section 4.9](schema.md#49-aggregate-vector-indexes)). HTTP uses the same JSON
objects and statuses. MCP `aggregate_vector_search` takes these members plus `index`.
In the native SQL projection, standalone `SELECT vector_search(index, json_text)`
returns the same response as a text value (not a table); it is unavailable in a
transaction or as-of query. `cosine_distance(json_vector_text, json_vector_text)`
computes distance between two explicit vectors without consulting an index.

### 4.1a Text search

`POST /v1/text-search/{index}` (a text index of `schema.md` 4.9a), a JSON body with `query`
(1–2048 bytes), optional `filter` and `where` (as in 4.1), `limit` (1–100, default 10), `budget`
and `vector_index`. `query` has plain words (any may match, ranked), `"quoted phrases"` (the words
next to each other, in order, within one field) and `word*` prefixes. Ranking is BM25 with
k1 = 1.2, b = 0.75 and idf = ln(1 + (N - n + 0.5) / (n + 0.5)); a caller with row rules gets N, n
and the average length over the records it may read. A query without a searchable word is 422.
Every indexed field must be visible and unmasked for the caller, else 403.

With `vector_index` (a vector index on the same type) the answer fuses the two rankings by
reciprocal rank fusion, score = sum of 1 / (60 + rank) over the lists a node is in, to depth 100
each; a node has `text_rank` and/or `vector_rank`, and `search_method` is `"bm25+vector"`.
The answer is `{"results":[node + "score"],"version","applied_through","tokens","search_method"}`.

### 4.2 Layout and operator routes

Routes `0x0A` to `0x0F` carry the HTTP requests named in the table, with the same
authorization, the same answers and the same audit record as the HTTP route; a server
that implements them gives no caller more than the HTTP route would. `params` must be
empty, and `path` must be as the table says (a route that takes no path with a
nonempty `path`, `LAYOUT_GET` with an empty one, and a layout id that contains `/` are
each P04). `body` is empty for the GET routes and, for the POST routes, the JSON object
the HTTP route takes (an empty body is `{}`).

| Route | Needs | Answer (the HTTP body) |
|---|---|---|
| `LAYOUT_GET` | `read` with an access profile | `{id, node_type, fields: [{name, number, type}]}` |
| `ADMIN_LAYOUTS` | `admin` | the list: `{layouts: [{id, node_type, registry: {kind, ...}, ...}]}`; with an id: that layout's `id` and `layout` |
| `AGG_ERASE_SUBJECT` | `admin` | body `{aggregate, subject}` asks for the erasure and answers status 202 `{input_required, request_state}`: another principal with the admin scope confirms it at the URL in `input_required` (`POST /v1/admin/confirmations/{nonce}`), then the same body with `request_state` added erases and answers `{nodes_deleted, key_destroyed, ...}`; an erasure is recorded with the deletion and completed when the store is served again, and `finished_interrupted` is true when this call completed an earlier one. The principal that asked cannot confirm; a confirmation is used once and expires after 15 minutes (as for `memory_erase_subject`) |
| `ADMIN_STATS` | `admin` | `{frozen, trees: [{tree, ...}], ...}` |
| `ADMIN_CHECK` | `admin` | `{result, exit_code, listing_indexes, ...}` |
| `MEMORY_INDEX_PURGE` | `admin` | body `{}`; answers `{purged: true, ...}` |
| `ADMIN_REORG` | `admin` | POST queues a rewrite (202); GET reads its report (200). See [Operational utilities](operational-utilities.md#online-reorganization). |

The answer is one JSON frame, or ERROR with the HTTP problem document (status in the
frame, `status` in the document). Aggregate erasure and index purge run at once, as on
HTTP; they are not the memory subject erasure that a second administrator confirms. A JSON
answer to a read longer than `max_frame` is ERROR 413 (`frame-too-large`); the client reads
that answer over HTTP or raises `max_frame`. For a write see section 4 ("An answer to a
write that does not fit a frame").

### 4.3 Swarm task claims

`SWARM` is the HTTP route `POST /v1/swarm/{action}` with the action as `path`: `claim`,
`heartbeat` or `release` (another `path` is P04). `params` must be empty and `body` is the
JSON object of the MCP tool of the same name (`swarm_claim`, `swarm_heartbeat`,
`swarm_release`): `task`; `epoch` for heartbeat and release; `lease_ms`; `visibility`
(`team`, the default, or `tenant`) and `team` (which of the caller's teams, when it has several).
It needs the `write` scope, and the answer, the audit record and the refusals are the HTTP
route's. A claim is visible to the claimant's team, or to the whole tenant only when
`visibility` is `tenant`; the same task name in another scope is another claim. Byte `0x10`
is a core extension (`PROFILE_HOT`) and is not assigned here.

### 4.4 Batch get

`BATCH_GET` is the HTTP route `POST /v1/aggregates:batchGet`: several nodes of native aggregates
read in **one snapshot**, for the case that a page of records each name another record (the
`ref` fields of a listing) and one request per target would cost one round trip each. `path`
and `params` must be empty (another `path` is P04). `body` is a UTF-8 JSON object:

| member | meaning |
|---|---|
| `paths` | required: 1 to 100 node paths, the path of a single read (`Customer/C-1`, `Customer/C-1/Account/A-1`); a listing path is an error of its item (422). With `tree`, 1 to 10 |
| `tree` | boolean, default false: each node with its subtree as `GET /v1/aggregates/{path}?tree=true` answers it |
| `each` | with `tree` only: at most this many children in each listing, as the single read's `each` |
| `as_of` | a version (a number, or a decimal string above 2^53 - 1), or a time (RFC 3339 text, section 4.10): every path is read at that version. Without it, at the newest version the node serves |

Any other member, an empty or longer `paths`, or a `paths` that is not an array of strings, is 422
for the whole call. The answer is the JSON object

```
{"version": V, "results": [ {"path": P, "status": 200, "node": N}
                           | {"path": P, "status": S, "error": PROBLEM}, ... ]}
```

with one item per path, **in the order asked** (a path asked twice is answered twice). `V` is the
version of the snapshot, the same for every item; no write that committed after it shows in any
item, and no item shows a version of a node older than another item's. A `node` is the object the
single read `GET /v1/aggregates/{path}` answers (with `tree`, the tree). A path that cannot be read
fails **alone**: its `status` is the status the single read would answer (403 not granted or a
read as of a time the profile does not allow, 404 missing or hidden by a row rule or an erased
subject, 422 invalid, 429 over the quota) and `error` the problem document of that answer
(`application/problem+json` members, including `retryable`); the other items are answered. The
rights of the caller's profile, its row rules, masks, `pii masked` and token rules apply to each
path as to a single read, so a batch shows nothing a single read would not. Every path counts as
one call against the profile's `quota`. The route needs the `read` scope (OAuth scope
`oliviadb.read`) and writes nothing, so a client may send it again after any failure. An answer
that did not arrive is repeated, not resolved. The MCP tool of the same name is
`aggregate_batch_get` (arguments: the members above), and its result is this answer.

Loading what a listing's `ref` fields point to takes two calls and the listing's own `version`:
the listing, then a batch of the distinct targets with that version as `as_of` where the profile
allows it, or without it where it does not (the two reads are then at two versions, and the
second may show a newer target than the page).

### 4.5 Index ranges and counts

`GET /v1/lookup/{index}` (the LOOKUP route) takes, besides `key` and `limit`, parameters that bound
a range of the index's entries, which are ordered by the index's parts (an entry of a
non-unique index ends with the indexed node's key, so equal parts keep the nodes' order).
`key` is the first parts, each equal (as before); the others bound the parts after those of
`key`. Parts are separated by commas and percent-encoded, as in `key`; a number of parts
shorter than the rest of the index bounds the leading ones.

| parameter | meaning |
|---|---|
| `from` | the entries whose parts after `key`'s sort at or after these (inclusive) |
| `to` | the entries whose parts after `key`'s sort at or before these; given fewer parts than the index has left, every entry whose leading parts equal them is included (inclusive) |
| `prefix` | instead of `from` and `to`: the first part after `key`'s is an **ascending string** that starts with this text (`entries with ref starting with "T:"`); 422 for another part type or a descending string |
| `after` | the `next` of an earlier answer: the entries behind it, within the same range |
| `limit` | at most this many results, 1 to 1000 (default 100) |

`from`, `to` and `prefix` name at most as many parts as the index has after `key`'s (422
otherwise), and `prefix` is not combined with `from` or `to`. The server examines at most 10 000
entries for one request, skipping those the caller's profile hides (a rows rule, an
ancestor the caller cannot see). When `limit` hits are found, or the 10 000 are spent, the
answer has `next`, an opaque text to pass as `after`; the last answer of a range has none. A
request never silently stops short: a range is read to its end by following `next`. A
`next` is bound to the range it came from (422 for an `after` outside it).

**`count=true`** answers one JSON object `{"index", "count", "scanned", "next", "version"}`
instead of the results: `limit` is the number of hits to count (1 to 1000, default 100), a hit
being an entry the caller may see; `count` is how many were found, and `scanned` equals `count`:
the number of entries examined, and where a hidden entry lay, are not told, as they would show
entries the profile hides. The server still examines at most 10 000 entries for one request,
skipping hidden ones. `next` is as above (null at the end of the range): it is present when `limit`
hits were found or the 10 000 were spent, and a `next` that follows an entry the caller was not
shown is opaque or sealed for the caller and the index (as the sealed `next` of 4.6: every server
of the store reads it), so it
does not carry the indexed values. The count of a longer range is the sum over its pages, which a
client reads at one `as_of` version. A count is a JSON answer on the native protocol too (the
request is the same, the answer is JSON, not ROWS). The caller needs the `lookup` grant, as for the
results.

A lookup over an index with a field the caller's profile does not show as stored (masked, left out
by `except` or `fields`, or with no `get` grant) is refused with 403, as `where` and `check` refuse
such a field, because the value asked for would be confirmed by a hit. This holds for results and
for `count=true` alike.

### 4.6 Filters and counts over a listing

A listing (`GET /v1/aggregates/{path}` ending with a type) takes two more parameters.

**`where`** is a JSON object, percent-encoded as a query parameter. A member is

* a field of the listed type with a value (equal) or an object of `eq`, `ne`, `gt`, `ge`, `lt`,
  `le` with values (several comparisons of one field are allowed: a range is
  `{"amount": {"ge": "1.00", "lt": "5.00"}}`); or
* `and` or `or` with a non-empty array of condition objects, or `not` with one condition object
  (`{"or": [{"status": "open"}, {"status": "frozen"}]}`, `{"not": {"kind": "fee", "amount": {"lt": "1.00"}}}`).

The members of one object all hold (an implicit `and`), and condition objects nest. A field of
the type that is itself named `and`, `or` or `not` is that field, not the operator. Values
are compared as `check` of a transaction compares them (`docs/network-api.md`): numbers,
decimals, strings, dates and timestamps by order, everything else by equality only (422
for an order). A value that is not valid for its field, an order the type has none of, a field
the type lacks, and a malformed `and`, `or` or `not` are 422 whether or not a node is examined (a
branch of an `or` is checked even if no node reaches it).

Truth is three-valued as in SQL (PostgreSQL, "Logical Operators"): a comparison of an absent
(null) field with a value is unknown, and `not` and the other operators keep unknown, so a node
matches only where the whole condition is true. `eq null` and `ne null` ask whether the value is
absent and are never unknown. So `not (status = "open")` does not match a node without a status.
The conditions are on the node as stored (a field the writer's layout lacked has the layout's
default).

A `where` has at most 8 levels of `and`, `or` and `not` inside one another and at most 64
conditions and operators in all (`server-limits.md`, section 13); more is 422.

* **What is bounded.** With `where`, `limit` (1 to 1000, within the grant's limit, default 100)
  is the most **matches** a page holds. The server examines nodes in key order from `after` until
  it has `limit` matches, reaches the end of the listing, or has examined 1000 nodes. `next`
  says where the server stopped, and is null only when it reached the end: **null is the only
  sign of the end**, and a page with fewer matches than `limit`, even none, may have a `next`.
  The grant's limit bounds the matches of a page, not the nodes examined. A filter is a page of
  the listing, never a search of all of it: nothing is cut silently, and the matches of a longer
  listing are the union over the pages followed by `next`. `count`, `aggregate` and `group_by`
  are unchanged: each page examines `limit` nodes, and a client follows `next` to the end.
* **Hidden nodes.** Where `rows` rules apply to the listed type, a node they hide is passed over:
  it is not in `scanned` (of a filtered or counted page), a counted page holds `limit` admitted
  nodes, and nothing names it (nor a tree's cut).
* **A `next` names no hidden node.** When the last node a filtered page examined is
  one the caller may not see (a `rows` rule), `next` is `!` followed by a cursor sealed for this
  caller and listing, as for an index lookup (4.5): opaque, given back as it is, and good for every
  server process that serves this store (the same one after a restart, and the other node of an
  HA pair or behind a load balancer). The key that seals it is derived from the store's master key
  and never leaves the server; a server with another master key answers 422, as it does for
  another caller or listing. Every other `next` is the key of the node.
* **What a filter may name.** Only a field the caller's profile shows as it is stored. A
  field that a mask replaces, or that the grant leaves out (`fields(...)`, `except`), is 403
  (`refused by access profile`): the matches would tell the value. A field the type lacks is
  422 with the member `field`. Rows rules apply first: a node the profile hides is neither
  returned nor counted, and an ancestor the caller cannot see makes the listing 404 as without
  a filter.
* **`order=desc`** lists in reverse key order (`order=asc`, the default, is key order): the newest
  postings of an account are `?order=desc&limit=20`. `after` is the `next` of an earlier answer and
  continues behind the last node returned, `where`, `count`, `aggregate` and `group_by` work as in
  key order (the `limit` nodes examined are the last ones), and each node with children is one
  entry, as ascending. It is for a listing, not a node or `tree=true` (422); another value is 422.
  The cost is that of the page, not of the listing: the server finds each entry backwards from the end.
* **`from`** is the inclusive lower end of a listing: the first key parts (as for `prefix` and `to`)
  of the first node returned, ascending, and the parts below which a descending listing stops. It
  combines with `after` (the later start wins), `to`, `order`, `where`, `count` and `aggregate`; a
  `from` after the last node gives an empty listing.
* **`where` is the listing's only filter**: not with `tree=true` or on a node (422). An index
  lookup (section 4.5) takes the same `where`, over the indexed node: the hits are the entries
  whose node matches, `limit` counts hits, and `next` continues.
* **`check`** of a transaction takes the same condition object as its `where`: a failed
  precondition is 412 and names, when the condition is only comparisons joined by `and`, the first
  that failed (`field`, `op`, `expected`), else the whole condition (`where`).

**`count=true`** answers `{"count", "scanned", "next", "version"}` instead of nodes: of the
`limit` nodes examined (with `where`, those matching it; without, those the caller may see),
`count` is how many; `next` as above. The grants of the listing apply as to the list itself
(`limit` within the grant). The total of a longer listing is the sum over the pages, read at
one `as_of` version by a client; the version is the answer's `version`. A count is a JSON
answer on the native protocol (section 4.5).

The same parameters are the arguments of the MCP tools `aggregate_read` (`where` as an object,
`count`) and `aggregate_lookup` (`from`, `to`, `prefix`, `after`, `count`).

### 4.7 Aggregates of a field over a listing

A listing takes one more parameter, **`aggregate=OP:FIELD`**, with `OP` one of `sum`, `min`, `max`
and `FIELD` a field of the listed type. It is a bounded read like `count`: the `limit` nodes
examined from `after` (with `prefix`, `to` and `where` as for the listing), the grants of the
listing apply to it as to the list itself, and the answer is JSON on the native protocol too
(section 4.5):

```json
{"count": 9, "scanned": 10, "next": null, "version": "...",
 "aggregate": {"op": "sum", "field": "amount", "value": "3.25", "values": 9}}
```

`count` is the number of nodes the aggregate was taken over (the caller may see them and they match
`where`); `values` is how many of them have a value of the field (an optional field may have none).

* **Null and empty.** A node without a value of the field is ignored, and the aggregate of no value
  (an empty range, nothing matching, every value absent) is `"value": null` with `"values": 0`, as
  PostgreSQL's `sum`, `min` and `max` ignore null inputs and are null for no input rows (PostgreSQL
  documentation, "Aggregate Functions", `sum`, `min`, `max`).
* **Types.** `sum` is for integer and decimal fields; its `value` is **text**: the exact sum as
  integer text, or as decimal text at the field's scale (`"3.25"` for decimal(9,2); an integer
  sum can exceed what a 64-bit number holds, so it is never a JSON number). It is exact, like
  PostgreSQL's `sum` of `numeric` (the same documentation page). A float field has no `sum`:
  its sum would depend on the order of the additions (422, the member `field`). `min` and `max` are
  for integer, decimal, float, string, text, date and timestamp fields, ordered as `where` orders them
  (4.6); `value` is the field's own value, as a read shows it (a decimal as text with its scale, an
  integer or a float as a number, a date as text). Booleans, enums, bytes and references have no
  order (422).
* **Overflow.** A decimal or integer sum is held in 38 digits (a signed 128-bit integer). A sum that
  does not fit is 422 `aggregate overflow` and no value: it never wraps. Ask for a smaller range
  (`limit`, `after`, `to`). The sum of the pages is exact in the client's own decimal type; a
  client that has none refuses a total that does not fit rather than round it.
* **Several pages.** One request is one page. The aggregate of a longer listing is the sum of the
  pages' sums, the minimum of their minimums or the maximum of their maximums, read at one `as_of`
  version by a client, following `next` (pages with `"value": null` add nothing).
* **What may be aggregated.** Only a field the caller's profile shows as it is stored: a field a mask
  replaces, or that the grant leaves out (`fields(...)`, `except`), is 403 (`refused by access
  profile`), as in `where`: the aggregate of one node is its value, and a minimum or a sum over a
  range narrows it. A field the type lacks is 422 with the member `field`. Rows rules apply first:
  a node the profile hides is in no aggregate. With `where`, the conditions are on fields the
  profile shows (4.6).
* `aggregate` is not with `tree=true` or on a node (422). It may be given with `count=true`; the
  answer is the same.
* **`group_by=KEY[,KEY]`** (at most four keys; with or without `aggregate` or `count=true`; a key is a field name, or
  `year(F)`, `month(F)` or `day(F)` of a `date` or `timestamp` field F: the value cut to the first day of its year, month or
  day, a timestamp in UTC, shown as a date, as PostgreSQL's `date_trunc` does; any other field type is 422; the key is
  named as written, `"month(posted)"`)
  counts, and aggregates, the nodes per distinct value of the fields, as SQL's `GROUP BY` does
  (PostgreSQL, "GROUP BY and HAVING Clauses"). The answer is the same object with `groups`:
  `[{"key": {"kind": "fee"}, "count": 3, "aggregate": {...}}, ...]`, one entry per distinct value
  in the order of the values (those of a type without an order in the order of their text), an
  absent value one group of its own, last (`"key": {"kind": null}`). A group's `aggregate` has the
  members of the request's, over the group's nodes; the answer's `count` and `aggregate` are
  those of all of them. The groups are those of the page's nodes: the groups of a longer listing
  are merged by key over the pages, adding counts and sums. A field is grouped by only if the
  profile shows it as it is stored (403 as in `where`); a field the type lacks, a field named
  twice and more than four fields are 422. `group_by` is not with `tree=true` or on a node (422).

The plan of an aggregate is the listing page (`profile check` shows `key_range_aggregate`, `limit`
nodes visited): no node beyond the page is read.

The same parameter is an argument of the MCP tool `aggregate_read`.

Not provided: sorting by anything but the key and its reverse (an index gives another order), aggregates over an
index range, `avg`, grouping with several aggregates, and a count or an aggregate of more than one page in one request. Each
is open (`sdk-dsl.md` 7).

### 4.8 Tree reads: depth, ancestors, descendants

**One version.** A tree read (`tree=true` of a GET or a BATCH_GET, over every protocol, and of a
DL/I path) is the state at one version, whatever is committed while it runs: no node is read at a
later one, so a transaction that rewrites a subtree is seen whole or not at all. The answer of a
read of native aggregates names that version (`version`), and the same read `as_of` it gives the
same tree while the version is kept.

Three parameters of `GET /v1/aggregates/{path}` on a node (a path ending with a key). They are
read-only, answered at one snapshot (`as_of` as for any read), and give the caller what its
profile gives a plain read of the same nodes: the same grants, row rules and masks.

**`depth=N`** with `tree=true` (also a member of BATCH_GET, 4.4): the subtree is read down to `N`
levels below the node, 0 to 1000. `depth=0` is the node alone and `depth=1` its children. A
node `N` levels below the start shows no `children` member, whether it has children or not; a
client that must know reads `descendants` (below) of that node. Without `depth` the whole
subtree is read, as before. `depth` is 400 without `tree=true`. It combines with `each` and with
the 1000-node limit, whose `next` members are as described there; in the row form (ROWS) the
nodes at the limit have no granted listings. The cost is that of the nodes shown: a read walks
the keys of the subtree range down to the limit and skips the deeper ones with one seek per
listing.

**`ancestors=true`** answers `{"ancestors": [...], "path": P, "version": V}`. `ancestors` is the
nodes on the path from the aggregate's root to the parent of the node, **root first**, the node
itself not included (a root has `[]`). Each member is a node as a plain read shows it (`path`,
`type`, `key`, `fields`, `layout`). An ancestor the profile has no `get` grant for is given by
`path`, `type` and `key` only, with no `fields` and no `layout`: they are the parts of the
node's own path. An ancestor a row rule hides makes the read 404, as a read of the node does.
The cost is one point read per ancestor, so the depth of the node. The answer is JSON on the
native protocol too (no ROWS).

**`descendants=true`** answers `{"count": N, "by_type": {TYPE: n, ...}, "complete": B, "path": P,
"version": V}`: the nodes below the node that the caller may see, in all and by node type name
(a name that occurs at two levels is one member). A child listing the profile grants no `list`
for, and a node a row rule hides, are not counted, nor anything below them: the number is that of
`tree=true` with no limit. The server reads the keys of the subtree in one pass and the values
only of node types a row rule applies to, so the cost grows with the size of the subtree and is
bounded: at most 1 000 000 nodes are examined, and `complete` is false when the subtree has more
(the counts are then those of the nodes examined, in key order). A count is not a DL/I call;
the nearest DL/I reading is a loop of GNP calls under the node. The answer is JSON on the native protocol too.

`ancestors` and `descendants` are refused with 422 on a listing, with each other and with
`tree`, `each`, `depth`, `count`, `aggregate`, `where`, `after`, `prefix` and `to`.

### 4.9 Move and copy of a subtree

`move` and `copy` are operations of a transaction (`POST /v1/txn`, and the same request over the
native protocol and the MCP tool `aggregate_txn`), with the members of the operations of the
OpenAPI document: `op`, `path` (the node), `to` (its new path) and, for a twin, `position`
(`first`, `last`, `{"before": key~ordinal}` or `{"after": key~ordinal}`, as for an insert).

* The node at `to` is the node at `path` with every node below it. Both are of the **same node
  type** (422 otherwise); `to` is inside the subtree of `path` or is `path` itself (422); its parent
  exists (404) and it does not (409). A `to` that ends with the name of a twin type places the node
  by `position`.
* The whole operation is part of the transaction that holds it. The subtree is **at one place**
  in every snapshot: at `path` before the transaction's version, at `to` from it (`move`), or at
  both (`copy`). The server writes every key of the subtree under the new path (a path key is its
  parent's key followed by its component, `path-keys.md`) and, for a `move`, deletes the old ones,
  with the synchronous index entries and the listing index entries of each node; values are
  copied as stored. Nothing outside the subtree is written, and no sibling is renumbered.
* A unique index that holds the value of a copied node refuses the copy (409, naming the
  index and the existing node), as an insert would; nothing is written.
* Rights: a `move` needs `delete` of every node type of the subtree and `insert` of the
  destination's; a `copy` needs `get` and `insert`. A subtree a `rows` rule of the profile
  hides in part is refused (403). The refusal names the right that is missing, and names a node
  below `path` or `to` only to a caller that may `get` it.
* Refused, by name (422, or 409 where noted): a data-subject aggregate; a subtree with a node
  that has a `ref` value **by path** (a reference is a position; relocating it would point it
  elsewhere; a reference by index and one that is a key part, schema 4.15 and 4.16, are not positions
  and move with the node); a `move` of a node that another node refers to by path or by key part
  (409; references by index follow it); a node whose unique index value that references go by would
  change (409); more than 10 000 nodes (413 `txn-too-large`, before anything is written).
* The result of the operation is `{"op", "path", "to", "nodes"}`. The change stream shows the
  deletes and inserts of the nodes at the version of the transaction.
* **`rewrite_refs`** (a `move` only; 422 on a `copy`) changes the key of a node together with the
  references to it: `{"op": "move", "path": "Customer/C1", "to": "Customer/C9", "rewrite_refs": true}`.
  `to` has the **same parent** as `path` (422 otherwise): the node is renamed. A `ref` value is the
  keys of the levels of its target, so every `ref` value that leads to the node or to a node below it
  is rewritten to the path the node has afterwards, in the same transaction, as the referencing rows
  of a foreign key `ON UPDATE CASCADE` take the new value (PostgreSQL 16, 5.4.5 "Foreign Keys").
  A reader of one snapshot sees the old key with the old references, or the new key with the new
  ones, never a reference to a node that is missing. The referring nodes are found through the
  server's reference entries (no scan); the reference entries, the index entries and the listing
  entries of the nodes written follow. References inside the subtree to nodes inside it keep their
  value where it is relative to the node (`ref ../Account`) and are rewritten where it is not. The
  answer has `rewritten`, the number of nodes outside the subtree that were written. The nodes
  written count as records of the transaction (`txn_limits.max_records`, and the profile's `txn
  scope`): a rename with more referring records than the bound is refused whole with 413
  `txn-too-large`, and the bound is raised for it, not split (open: a rename in steps, with the old
  key answering until the references are rewritten). The profile must grant `delete` of the subtree's
  types, `insert` of the destination, and `update` of the changed `ref` fields on every referring
  type (403, naming the referring node). A reference that is a **key part** (schema 4.15) is not
  rewritten, because the referring node's own key would change: such a node refuses the rename
  (409, `referenced`, naming it). As of reads follow the snapshot rule above: as of a version before
  the rename, the old key and the old values; as of the rename or later, the new ones. Open: the
  change stream shows the deletes and inserts of the renamed nodes and an update of each referring
  node, not one rename event.
* Cost: one read and one write per node of the subtree (and one delete per node for a `move`),
  plus the index entries that hold the node's path; it does not depend on anything outside the
  subtree. Records written are the aggregate records of `path` and `to`, counted against the
  profile's `txn scope` and the server's `txn_limits.max_records`.

### 4.10 `as_of` by version or by time

`as_of` of a node, a listing, a tree and `batchGet` is a **version** (digits) or a **time**, an RFC 3339
date-time (`2026-11-30T23:59:59Z`, any fraction up to nine digits, `Z` or an offset). A version is the
commit time in milliseconds since 1970 shifted left by 16 bits, with a counter in the low 16 bits:
`(ms << 16) | counter`. A time is read as the newest version of its millisecond, `(ms << 16) | 0xFFFF`
(a fraction below a millisecond is dropped), so a read as of a time sees every commit up to and
including that millisecond. The server converts; a client may do the same arithmetic.

* **A time that has passed** with no commit since reads the newest state, which is the state at that
  time; so does a version of such a time. The newest state is also the answer for a time inside the
  last millisecond that was committed.
* **A time still to come** is 412 with the problem type `not-yet-visible` and `retryable` true: asking
  again once the time has passed succeeds. The server first waits for the moment to arrive on its own
  clock, for at most one second, so a client's "now" that is a few milliseconds ahead of the server's
  clock is answered with the newest state; a moment further ahead than that is the 412. It is a different problem type from `precondition-failed`
  (a failed `check`, `unchanged` or version condition), and a client maps the two to different
  errors by the type, not by the status.
* A time or version older than the history kept is 410; text that is neither a version nor a time
  is 400 (as is a time before 1970).
* A version in an answer (`version` of a node, a listing, a count, `batchGet`, a transaction, a change)
  is always a decimal string, whatever its size (a transaction of checks alone writes nothing and
  answers `"0"`); a request may send a version as a number or a decimal string. The OpenAPI document
  types every version of an answer as a string.

**A change-stream request that names nothing, or a place not reached.** A path that nothing on the
server streams is 422 `invalid-request` naming it, with what the server does stream to this caller.
An `agg_` or `mem_` position newer than the newest committed version (a position of another
installation, or of a server restored from an older backup) is 400 `invalid-request` with the members
`reason: "position-ahead"`, `position` and `newest_position`: an empty answer would skip, without a
word, the changes committed up to that position. Both are refusals of the request (on the native
protocol, ERROR on its stream).

**Starting a change stream.** `from` is `start`, `now` (the default) or a position. The server
resolves it **before** it acknowledges the request: STARTED carries the position the stream
starts after (`now` becomes the position of the newest change at that moment; `start` and a
position are repeated as they are, normalised). Every change committed after the server sent
STARTED, by anyone, is delivered on the stream, and none committed before it is delivered when `from` was
`now`: a client that sends a write after it has received STARTED therefore sees that write's
change, and a client that wants the changes since a point reads the position first and opens the
stream `from` it (the same position is the `position` of `GET /v1/changes?from=now` over HTTP). STARTED is
the first frame of the stream, before any DESCRIBE or CHANGE; a request that fails (ERROR) has no
STARTED. A server that was not offered `change_started=1` sends no STARTED (a client of an older version);
the start is then resolved when the server first reads the log, as before, and a write made right after
the request may fall before it.

**A bounded read of the backlog.** A client that wants the changes up to now, and then to stop (a catch-up
before it serves, a batch job), offers `change_caught_up=1` in HELLO. The server fixes the **head**, the
position `from=now` would give, when it opens the stream, and sends CAUGHT_UP, once, as soon as the stream has
delivered every change up to the head, or a read of the log finds nothing after its position. CAUGHT_UP comes
after the CHANGE frames it covers and carries the position to resume from: a CHANGES request with
`from` = that position receives exactly the changes after it. Changes committed after the head was fixed
are delivered as before, before or after CAUGHT_UP, and do not postpone it. A stream that the client
cancelled, or whose credit ran out before the head, has no CAUGHT_UP: a client tells exhaustion from truncation by whether it
received CAUGHT_UP. The server sends it once per stream; a consumer that needs another marker opens a
new stream from the position. A server that was not offered `change_caught_up=1`, or that does not
list `watch.caught-up` (4.12), sends none; a client that needs the marker checks the capability first and
does not guess the end from a period of silence.

**A position that is too old.** A CHANGES request (or `GET /v1/changes`) whose `from` is older
than the changes the server keeps is 410, problem type `gone`, with the members `reason`
(`position-expired`), `position` (the `from` refused) and `oldest_position` (the oldest `from` the
server accepts now; it moves as history is reclaimed). The same answers a running stream that falls
behind the history, with the position it had reached. A server older than 0.7 sends `gone` without
these members.

Over HTTP, the event stream of `GET /v1/changes` (`Accept: text/event-stream`) begins with an event
`started` whose data is `{"position": "..."}`, with the same meaning; a client that does not know the event
type ignores it, as server-sent events require.

**Which reads take it.** A node, a tree, a listing (with `where`, `count`, `aggregate`), `batchGet`, LOOKUP and
FIND (over HTTP, the native protocol and the MCP tools), and SQL (`AS OF VERSION`, `AS OF TIMESTAMP`, which takes
RFC 3339 or `YYYY-MM-DD HH:MM:SS[.ffffff]` in UTC). The profile must allow `as_of` on each. A lookup as of a
version reads the index as each write left it; an `async` index holds the newest state only, and `as_of` on it is
422. Text and vector search rank the current index and take no `as_of` (422). A read as of a version before a
subject's erasure does not give the erased values.

**How far back.** The server keeps old versions for the time set by its `history` setting (30 days by default,
server-limits.md section 15) and, for aggregates, for the longest `history` (spec/schema.md) of the aggregates it
serves when that is longer; `GET /v1/capabilities` gives the time for aggregates as `limits.history_ms`, and
omits the member when nothing is released. A version older than the
versions kept is 410 `gone` on every read above, with `oldest_version` (decimal string) and `oldest_time` (RFC
3339: a read as of that time is answered); SQL reports it as `22023`.

### 4.11 Conditions on a write, version guards, `returning`, and where a refusal came from

The operations `update`, `put` and `delete` of `POST /v1/txn` (and the body of a single `PATCH`, `PUT` or
`DELETE` of a node) take members that state what must hold, so that a debit is one operation, with no read
before it and no second operation after it.

* **`where`**: conditions on the node as it is when the operation runs (after the earlier operations of the
  transaction), for `update`, `put` and `delete`. A condition object as in 4.6 (a field with a value or with
  comparisons, `and`, `or`, `not`), or an array of at most 16 of them, all of which must be true. An item of
  the array may be `{"name": "open", "cond": {...}}`, to give the condition a name the refusal repeats; a field
  of the type that is called `cond` is written inside such an item. An `update` or `delete` of a node that is
  not there is 404 before any condition is looked at (a `delete` with `if_exists` deletes nothing); a `put`
  that would create the node fails a `where`, because the condition is about a node that is not there (412).
* **`after`**: the same, on the node as the operation leaves it (`update`, `put`): the values after `fields`
  and `add` are applied, and before the node is written. `delete` has no `after` (422).
* **`require`** (`update`, `put`, `delete`): the names of conditions the schema declares on the node's type
  (`condition NAME: ...`, spec/schema.md 4.21), evaluated before or after the change as declared; all must
  be true. The refusal is 412 `condition-failed` with `condition_name`, `phase`, `condition` (the place in
  `require`), `declared: true` and `path`. Capability `txn.require`.
* **`add` needs the field in clear.** `add` on a field the caller's profile shows masked, or does not let it
  `get`, is refused (403): the range check of the sum would tell the value.
* **Values in comparisons.** In `where` and `after` (not in a listing or a `check`) the value of a comparison
  may be an operand: a literal; `{"field": "overdraft"}`, a field of the same node; `{"neg": X}`;
  `{"plus": [X, Y, ...]}` (2 to 8); `{"minus": [X, Y]}`; `{"coalesce": [X, Y, ...]}` (2 to 8, the first that is
  not absent). `neg`, `plus` and `minus` are for integer, decimal and float64 fields: integers and decimals are
  exact (a decimal at the scale of the compared field; a literal with more fraction digits is 422; a result of
  38 digits or more, or beyond 128 bits, is 422), float64 is binary floating point (a non-finite result is
  422). Integers and floats do not mix. A field named in an operand must be one the profile shows (403
  otherwise, as for the compared field). The truth of a comparison follows SQL's three-valued logic as in 4.6:
  an absent operand makes the comparison unknown, which is not true, `not` of it is not true either, and
  `coalesce` is how a rule gives an absent value a meaning (`balance >= -coalesce(overdraft, 0)` is
  `{"balance": {"ge": {"neg": {"coalesce": [{"field": "overdraft"}, "0.00"]}}}}`). At most 64 conditions and
  operands, 8 levels (server-limits.md 13). A condition needs the `get` grant of the node, as `check` does.
* **A field of another node.** An operand `{"field": "currency", "of": "Customer/C2/Account/A9"}` is the value of
  that field of the node at `of`, read in the same transaction, as the operations before this one left it
  (for `after` too). `of` may use `$name` parts bound by earlier operations. The node need not be written by the
  transaction; a change of it by a concurrent transaction conflicts with this one, so the condition holds at the
  commit. The value is compared as a literal of the compared field (a value that is not one is 422); an absent
  value is unknown, as above, and `expected` of the refusal is that value. The read needs the `get` grant of
  that node and the field shown unmasked (403); a node that is not there, or that a `rows` rule hides, is 404
  `node-missing` with its `path`. Capability `txn.condition-of`.
* **`if_version`** (`update`, `put`, `delete`): the node must not have changed since that version (a number or
  a decimal string): the test of an `unchanged` operation, in the operation. Both judge the versions committed
  before the transaction: a write committed since, also one of the same value, is a change, and the
  transaction's own writes play no part, so the answer says nothing of what a node holds. A node that is not
  there now and was not there then has not changed. `scope` is `"node"` (the default) or `"aggregate"`: with `aggregate` the
  node **and everything below it** must be as it was, so a child changed, added or removed since is a change
  (a delete of a parent whose child was posted after the caller read it is refused). `unchanged` takes the
  same `scope`. A node of the subtree written or removed since that version is a change, and a node a
  concurrent transaction adds below it conflicts with a transaction that has passed the guard. A subtree of
  more than 100 000 nodes is 413 `txn-too-large` (`scope: server`); a profile with a `rows` rule on a type of
  the aggregate cannot use `scope: aggregate` (422: a change of a node the profile hides would show). A version
  newer than the transaction reads is 412 `not-yet-visible`; one older than the history kept is 410
  (`gone`): the caller's copy is stale either way, and a client may treat the two alike.
* **`returning`** (`insert`, `update`, `put`): `true`, or an array of field names. The answer's `values` holds the
  fields after the operation (with the fields `add` added to, as before): for `true` every field the profile
  shows unmasked; a field that is named and not shown is 403, an unknown one 422. Each value is written as a read of
  the node writes it, not in the form the request gave it: an integer above 2^53 - 1 in absolute value is a decimal
  string, a decimal has the digits of its scale. On an insert the values are
  those the node was written with, so a field `auto commit_time` shows the time the server assigned (one time
  for the whole transaction); the part the server assigned to an `auto per_parent` key (insert at `+`) is in the
  answer's `path`. A caller without the read scope is answered only
  values that the operation's `fields` gave: `true` holds those, a named field beyond them (a time or a key
  part the server assigned among them) is 403, and the result of `add` is not answered.
* **The read scope.** `as`, `where`, `after`, `require`, a `check` operation and an `If-Match` with an entity
  tag read what is stored: without the read scope they are 403, before anything is written. `if_version`,
  `unchanged`, `if_exists` and `If-None-Match` stay. A conflict (409) then does not name a node that the
  request did not name.
* **Answers.** `results` has one element per operation, in the order of `ops`.

**Refusals.** A failed `where` or `after` is 412 with the problem type `condition-failed` and the members
`path`, `phase` (`where` or `after`), `condition` (its place in the list; 0 for a single object),
`condition_name` (when it has one), and, when the failed condition is a plain conjunction, `field`, `op` (the
comparison) and `expected` (the literal; absent when the value is computed). A failed `if_version` is 412
`precondition-failed` with `path`, `reason: "changed"`, `since` and, for the aggregate, `scope: "aggregate"`;
this is the lost update, a different problem type from a condition that does not hold, so a client can retry
the one and refuse the other. A malformed condition is 422 with `condition` too.

**Fields not seen in clear.** A field the profile masks, or leaves out of its `get` grant, is not to be
learned from the answer to a write. A `put` that replaces a node counts such a field as changed whenever it
is sent with a value, so the `update` grant must cover it, also when the value is the stored one; a mask
that shows the value whole hides nothing and does not count. `add` on such a field is refused (403).

**A mask is not a value.** On a node that exists, a write by a caller whose `get` grant shows a field only
masked is refused with 422 `invalid-request`, `reason: "masked-value"` and `field`, in two cases: it sends for
the field exactly the mask that caller is shown while the stored value is another one (`put`, `update`, a
merge or a replacement, alone or in a transaction); or it is a replacement (`put` without `merge`) that leaves
the field out, or sends it as null, while the node has a value of it (a typed client reads a masked number or
date as absent). The way out is `update` of the other fields, or the real value; to delete the field, `update`
it with null. A missing grant is still 403 and is answered first. A caller without a `get` grant of the field
was shown no mask, and a new node has no stored value: neither is checked. Every mask is text; none is a
number, a null or a date.

**One mutation per key.** Two mutating operations (`insert`, `update`, `put`, `delete`, `move`, `copy`) that name the same key once their `$name` parts are replaced, when at least one of them has a `$name`, are refused before the second runs: 422, `reason: "alias"`, `alias_of` the place of the first. A plain repeat of a path, with no `$name` in either, is the caller's own and stays allowed.

**Where a refusal came from.** Every problem of one operation of a transaction (a single write is operation 0)
has `op_index`, the place of the operation in `ops`; it is not the member `op` of a failed `check` (that is
the comparison). Problems that said only a status say why in a stable word, `reason`: 404 `node-missing` (the
node), `parent-missing` (its parent); 409 `exists`, `unique-index` (with `index` and `existing`),
`referenced` (a `restrict` rule; with `target`, `existing`, `field`); 403 `dependents-hidden` (a delete or a
key change would take or rewrite a node the profile's `rows` rules hide; nothing names it); 412 `changed`; 422 `alias`,
`idempotency-not-kept` (an idempotency key from a profile without `idempotency keep`; nothing was
written). A client branches on
`type` and `reason`, never on `detail`. All of them are in the problem body of the native ERROR frame as well.
A refusal also names the node it is about in `path`: the node itself for 404 `node-missing`, 409 `exists` (with `existing`, the same
path) and 409 `unique-index` (the node written; `existing` is the node that holds the key), the missing parent for 404 `parent-missing`,
as the 412 problems already do.

**What a refusal does not name.** A refusal of a write names a node only when the request named it or
the caller may read it (spec/schema.md, "txn scope"). Otherwise `existing`, `target` and `cycle` are
left out, the node is written as "a node you may not read" in `detail`, and the status and `reason`
do not change. So a client must not depend on `existing` to recognise its own earlier write: it sends
the write with an idempotency key (`txn.idempotency`), or inserts at a key that no other writer uses
and takes 409 `exists` for that path as its own.

**All conflicts of a transaction.** A 409 with `reason` `exists` or `unique-index` of `insert`, `update` or
`put` does not stop at the first one: the server runs the remaining operations (writing nothing) and lists
every such conflict it found in the member `conflicts`, in the order of the operations, at most 32. Each
element has `op_index`, `reason`, `path`, `existing` and, for a unique index, `index`. The other members of the
problem are those of the first element, as before. A later operation that fails for another reason does not
replace the 409. Conflicts of `move` and `copy` are reported alone. Capability `errors.conflicts`.

### 4.12 Capabilities

A client learns what the server does before it uses an option an older server would ignore or refuse.

Since 0.7.0 the answer of `GET /v1/capabilities` also has `server`: the `version`, the `commit` (twelve
characters, `-dirty` for a changed checkout, or `unknown`) and the build `profile` (`release` or `debug`).
It is for support and logs; a client decides what to send from `features` and `limits`, never from it.
`GET /v1/capabilities` answers `{"features": [...], "limits": {...}}`, and the READY frame's options hold the
same: `features` (the names, comma separated) and `txn_max_records`, `txn_max_bytes`. The two list the
same names, `txn.id` included: a client of the native protocol reads them from READY and sends no request
for them. `limits` has
`txn_max_records`, `txn_max_bytes` (what one transaction may write: 413 `txn-too-large` over them) and
`txn_default_records`, `history_ms` (4.10). Names of this version: `txn.conditions` (`where`, `after`, operands, 4.11), `txn.require` (conditions declared in the schema, asked by name, 4.11),
`txn.idempotency` (`idempotency_key` in the body of a transaction, or the request parameter `idempotency-key`: a repeat of the same request answers the first answer, across HTTP and the native protocol and after a restart; another body under the key is 409; spec/schema.md 6.4), `catalog.fields` (the data catalog says what the profile reads and writes, section 5), `catalog.native` (the route `0x16 CATALOG`, the data catalog over the native protocol), `txn.idempotency-lookup` (`lookup: true` asks for the stored result of a key, spec/schema.md 6.4; a WRITE takes the parameter `idempotency-key` too), `txn.aggregate-version` (`scope: aggregate`), `txn.returning` (also on an insert), `keys.auto` (`auto per_parent` keys, insert at `+`, and `auto commit_time` fields), `errors.provenance`
(`op_index`, `reason`), `versions.string` (4.10), `watch.start-ack` (STARTED, section 3), `watch.caught-up` (CAUGHT_UP, section 4), `list.from`,
`list.desc` (4.6), `asof.time` (4.10), `read.fetch` (4.14), `limits`. A name that is not in the list is not offered; a client of
a newer version ignores names it does not know. `txn.condition-of` (an operand `{"field", "of"}`, 4.11), `errors.conflicts` (every conflict of a transaction in one 409, 4.11). `txn.id` (transaction handles: a receipt for every write, asked by one string, 4.15; offered only by a server whose store keeps receipts).

### 4.13 Integers and floats on the wire

JSON numbers (RFC 8259, section 6, which lets an implementation set limits on the range and
precision of the numbers it accepts and asks that they be stated) follow one rule on every route,
for typed fields, state documents, memory results and bulk bodies alike:

* **Integers in a request.** An integer literal (no fraction, no exponent) lies in
  -2^63 ..= 2^64 - 1, what int64 and uint64 hold. A larger one is refused with 422
  `invalid-request` whose `detail` names the member (`value.x[1].big`) and the literal; it is never
  stored as a float. A typed field also refuses a value outside its own type (uint64 below 0, int64
  above 2^63 - 1) with 422 and `field`. A decimal string is taken where a number is, for the same
  range.
* **Integers in a result.** An integer whose absolute value is above 2^53 - 1 (in either sign) is a
  decimal string, and one at or below it is a number, so a client whose numbers are doubles
  (`Number.isSafeInteger`) never rounds one. A client returns its native integer type (`int(x)`,
  `BigInt`, `long`).
* **Floats.** A float64 is written as the shortest decimal text that reads back as the same binary64
  (IEEE 754-2019, section 5.12.2: at most 17 significant digits suffice) and read with round to
  nearest, so a value round trips bit for bit. A number with a fraction or an exponent is a float
  whatever its size; one that is not finite is refused. A document that a caller stored is returned
  as written: only the scores and similar single-precision members the server computes are shortened
  as float32.

### 4.14 Fetch plans

`GET /v1/aggregates/{path}?fetch=PLAN` on a node reads the node and the children the plan names, all at one
version (`as_of` as for any read; no other parameter goes with it). `PLAN` is up to 32 items separated by
commas; an item is child type names separated by dots, from the node down, at most 254 of them (no schema
nests child types deeper; a longer item is 422 `invalid-request`):

```text
fetch=Account,Card                       the node with all its accounts and cards
fetch=Account.Posting(desc,limit=20)     each account with its newest 20 postings
fetch=Account,Account[A1].Posting        all accounts, and the postings of account A1
```

A segment is `Type`, `Type(OPTIONS)` (`asc`, the default, `desc`, `limit=N`) or `Type[KEY]` (one child, the
key percent-encoded as in a path, without options).

* **Answer.** The node as a plain read gives it, with `children`: `{Type: [nodes]}`, and the same member in each
  node the plan reads below. A type the plan names is there, `[]` when there is none; a type it does not name
  is absent, so "not read" and "none" differ. `version` is the version every part was read at.
* **Cut listings.** `next` maps a listing's path to the `next` a plain listing with the same order would give
  (`after` with `as_of` = `version` continues). A plan reads at most 1000 nodes below the node; a listing it
  stops before has `""`.
* **Selections.** `selected` lists the listing paths that hold only children the plan selected by key. Where
  the type is also listed, a selected child outside the listed page follows the page. A key that names no
  visible node adds nothing.
* **Rights.** Every node and listing is the caller's plain read of it: the same grants (`list` for a listing,
  `get` for a child by key), row rules, masks and grant limits. A refusal of any part refuses the request
  (403 names it); each listing counts as a read for quotas.
* **Errors.** 422 `invalid-request`: a name that is not a child type there, two different options for one
  listing, options on a selected child, a listing path as the node, any other parameter.

On the native protocol the answer is JSON (no ROWS). Capability `read.fetch`.

### 4.15 Transaction handles

An optional capability: no released server offers it (0.7.0 included, in either edition).

Capability `txn.id`. A server that lists it keeps, for every write of `POST /v1/txn` and of the
single-node write routes, a **receipt** that the writer can
ask for with one string, the **transaction handle**, without the profile keeping idempotency keys
(`schema.md` 6.4). A server that does not list it refuses a request that names a handle (422) and makes
none. A server of an earlier version does not know the member at all, so a client never sends one
without the capability.

A cluster or a pair lists `txn.id` only when every node that can take a write knows it: a server without it
ignores `txn_id` silently, so a write taken by such a node and a question asked at another would answer
`never` for a write that happened.

**Format.** A handle is the bytes

```text
0x01 | random: 16 bytes | route: UTF-8, 0 to 2048 bytes
```

written in base64 with the URL-safe alphabet and without padding (RFC 4648, section 5), with the unused
bits of the last character zero. It has 23 to 2754 characters. `0x01` is the version of the format.
`random` is 128 bits from a cryptographic random source, new for every handle. `route` is empty, or the
path of one root node as a request writes it: `/TYPE/KEY`, two segments, percent-encoded as in a path.
The route tells a server that keeps data in ranges where the receipt lives: in the range of that root,
whether or not the transaction writes it. With an empty route the key is made from the random bits and
lies in the same ordered key space as every other key; it is not a hash taken modulo the number of
ranges. Either way a split or merge moves the receipt with its key, and one handle has exactly one home.
Two handles with different routes are two different handles.
A client takes as route the root of the first operation, in the order sent, whose path begins with two
segments written literally (no `+`, no `$name`), and no route when there is none, such as a `POST` of a
root on its collection. To everyone but the server that reads the route, the handle is an opaque string:
compare it and send it back, do not take it apart.

**Refused** (422 `invalid-request`, the detail begins `txn_id:`): a character outside the alphabet,
padding, non-zero unused bits; fewer than 23 or more than 2754 characters; a first byte other than
`0x01`; a route that is not UTF-8 or not of the form above; on a write, a route that does not name a
root of an aggregate of the schema; a handle together with an idempotency key; a header or parameter
that names another handle than the body; any handle on a server that does not list the capability.
A refusal for form records nothing.

**Where it goes.** The member `txn_id` of `POST /v1/txn`. A single-node write (`POST`, `PUT`, `PATCH`,
`DELETE` of `/v1/aggregates/...`) takes the header `OliviaDB-Txn-Id`, the native WRITE and TXN the
request parameter `txn-id`. It is never part of a URL.

**Made by the server.** A write that brings no handle and no idempotency key gets one from the server:
the success reply has the member `txn_id`, the HTTP reply the header `OliviaDB-Txn-Id`, and a 504
`outcome-unknown` problem the member `txn_id`, over both front ends. A writer whose connection dies
before the reply has not learnt it and cannot ask: a writer that must know sends its own handle.

**Scope.** A handle is scoped by tenant, principal and profile, like an idempotency key. Another
caller's handle is to a caller one it has never used: the same answers, and nothing about the other's.

**Receipt.** With the writes, in the same commit, the server records under the handle a hash of the
request (the operations and values, in the order sent) and its `results` with the commit version. A
refusal that the transaction itself decided on the data, and that a repeat could not change by waiting
(404, 409, 412, 413 or 422, `retryable` false), is recorded too, for a handle the writer sent: the hash
and the problem, with no writes. It is recorded only if what the refusal was read from still holds when
it is recorded. A request refused before the transaction runs (form, authentication, grants, quota,
unavailability) records nothing and leaves the handle unused. A handle the server made gets a receipt
only for a commit. Receipts do not expire. A server may leave results too large for its receipt out of it
(over 16 KiB here): answers from that receipt have `results: []` and `results_omitted: true`, a single
write's answer then only `version` and the members named above.

**The same handle again.** A write with a handle that has a receipt and the same hash writes nothing and
answers from the receipt: after a commit 200 with the stored `results`, the commit's `version` and
`"replayed": true` (the form of an idempotency replay); after a refusal the same problem with the member
`replayed: true`. With another request under it: 409 `txn-id-conflict`, `retryable` false. A handle that
is closed (below): 409 `txn-id-closed`, `retryable` false; the writer that still wants the write takes a
new handle. A repeat that arrives while the first is running answers as above once the first is decided,
or 409 `in-progress` (`retryable` true). Of two requests with one handle at most one is applied.

**Asking.** `POST /v1/txn` with `{"lookup": true, "txn_id": <handle>}`, no `ops` and no
`idempotency_key`, over both front ends; it needs the write scope. 200 with `txn_id` and `state`:

| `state` | members | meaning |
|---|---|---|
| `committed` | `results`, `version`, `replayed: true` | the write is committed |
| `refused` | `problem`: the problem body the write got, or would have got | nothing was written and nothing will be |
| `never` | | no write with this handle was applied, and none ever will be |

`never` is not an observation but an act: before it answers, the server **closes** the handle, so that a
request still on its way is refused when it arrives. A writer that asks while its first request may
still be travelling therefore stops it. While the outcome cannot be said yet (the request is running, or
the part of the store that must answer is not reachable) the answer is 409 `in-progress`, 503 or 504:
ask again. No other answer says anything about the outcome. Stored values are answered only to a profile
that may still perform that operation on that path (403), as for an idempotency key, and fall under
erasure as they do; a server that cannot erase them says so in its documentation.

**Data in logs.** The route is a key. A server writes a handle into logs, metrics, traces and audit
records only where it may write the key, and else at most the first 22 characters, which hold the
version and random bits only, followed by `...`. A client's errors and logs may hold the whole handle:
the caller has the key already.

### 4.16 Key text in paths and references

A key part is written as its UTF-8 bytes with `A-Z a-z 0-9 - . _ :` as they are and every other
byte as `%XX`, upper-case hex (`~` too, which marks a twin). Parts of a level are joined by `,`,
levels by `/`. The server writes this form in paths and in references, whatever equivalent
escaping the request used; a client compares and decodes it, and accepts `%3A` for `:`. `:`
separates nothing, so a part may hold it anywhere. The cases are `conformance/key-text.json`.

## 5. Type descriptors

A descriptor tells the client how to read nodes of one type that were written with one
layout and are shown under one grant. The server numbers descriptors per connection, sends
each once, before the first ROWS frame that uses it, and refers to it by number afterwards.
A connection holds at most `max_descriptors` of them (default 4096), except while a single result needs more types than that: such a result holds all of its descriptors until it ends, and the excess goes when the next descriptor is needed or used. When a new one is
needed beyond that, the server evicts the least recently used descriptor that no result in
flight refers to, and sends UNDESCRIBE for it before any later frame. Ids are not reused on
a connection, so a client never confuses an old descriptor with a new one. A client that
receives a node whose descriptor id it does not hold has a broken stream (protocol error
P10). It closes the connection. This is the per-statement
metadata of CQL (v4 section 4.2.5.4, v5 `result_metadata_id`) moved to per type, because a
tree mixes types.

```
descriptor = id:varint
             layout:32 bytes      ; the SHA-256 of the writer layout (schema.md 4.2, 4.3)
             aggregate:str  type_path:str  type_code:u16
             bucket:u8  ordinal:u8         ; bytes of the bucket before the key parts; 1: an ordinal
                                           ; (twins, path-keys.md) follows them
             key: varint count, keypart*
             fixed_len:varint
             fields: varint count, field*
             variants: varint count, variant*
             defaults: varint count, (field, value:lp)*           ; fields of the type's current
                                                                  ; layout that the writer's lacks
                                                                  ; (their place in the current
                                                                  ; layout), and their default
             children: varint count, (type_code:u16, name:str)*   ; the child types, by code
             presence: varint count, (field:varint, offset:varint, bit:u8)*
                                                                  ; optional fields (schema.md 4.1,
                                                                  ; "Presence bytes"); the section may
                                                                  ; be left out of a descriptor that
                                                                  ; has none
keypart    = name:str  type:str  descending:u8  collation:str     ; path-keys.md format 2
field      = number:varint  name:str  type:str  place:u8  offset:varint  length:varint  scale:u8
             shown:u8                                             ; 0 hidden, 1 shown, 2 masked
place      : 0 fixed area (offset and length in it), 1 tail (offset: the index in the tail)
variant    = discriminator:varint  values: varint count, str*  fields: varint count, field*
```

`type` is the logical type as in `schema.md` 4.1 (`string(20)`, `decimal(18,2)`, `timestamp`,
...). The encodings are those of the layout table (`decimal` packed, `timestamp`
microseconds big-endian, ...). The grant enters the descriptor only through `shown`. A
different grant on the same type and layout gives another descriptor, which happens with
field grants and masks.

A default's `value` depends on the field's `shown`. A shown field's default is its
`backfill`, or without one its type's default (`schema.md` 4.5), as layout bytes of the type: a fixed field's bytes, or for `text`
and `ref` the empty tail entry (one zero byte). A masked field's default is the masked text
in UTF-8, the text JSON shows. A hidden field's default is empty. A reader shows these values
for every node the descriptor describes, as the JSON answer does.

**What a profile does not show is not named.** A field that no reading grant of the profile
(`get`, `list`, `range`, `watch`) shows on the type keeps its slot (number, place, offset,
length) with an empty `name`, and its `type` without the names a type carries: an enum is
`{"enum":[]}`, a reference `{"on_delete":"restrict","ref":""}`. Several fields of a descriptor may have the empty
name; a client never reads a value by it. The variants of a discriminator that is not named
list no values. A child type the profile reads nowhere has an empty name. `GET /v1/layouts/{id}`
names the same fields and no others, and for a type the profile reads nowhere answers 404 as for
a layout the registry does not have. `GET /v1/data/catalog` needs the read scope; it leaves out a
`check` or `condition` whose expression names a field the profile does not show and then has
`"rules_omitted": true` on the type (a caller with the admin scope is given every rule).

**The data catalog** (capability `catalog.fields`, from 0.7.1). `GET /v1/data/catalog` lists under
`aggregates[].types[]` the node types that some grant of the profile covers, for reading or for
writing, and the types above them, which are in their paths. A type no grant covers is not
listed, and an aggregate with no listed type is not listed. Besides `name`, `parent` and `layout`,
a type has these members, each a set of field names (key parts included) without an order that
means anything:

| member | holds | absent |
|---|---|---|
| `fields` | the fields that some read of the type shows: a keyed read, a listing, a subtree read or a watch | the profile reads no node of the type |
| `masked` | those of `fields` it shows as a mask | none |
| `partial` | those of `fields` that some reading grant leaves out, so that a read may not have them although another does | none |
| `writable` | the fields the profile may write: every field where it may insert, else those an `update` grant names | it writes none |

and `"rows": true` where `rows` rules of the profile apply to the type or a type above it: a node
that is not found or not listed may exist. No member names, counts or places a field that the
profile neither reads nor writes: from the answer it cannot be told from a field the schema does
not have. A `propose` grant makes its type listed; `writable` is about writes made directly.

The catalog also has `"idempotency_keep": "<duration>"` when the caller's profile declares
`idempotency keep` (`schema.md` 6.4), and no such member when it does not.

A server without the capability has none of these members: that they are absent says nothing.

**Over the native protocol** (capability `catalog.native`, from 0.7.1) the route `0x16 CATALOG`
(section 4) is this HTTP route: the same caller gets the same status and the same document, and
the same refusals (403 without the read scope, 400 for a parameter the route does not take). A
`path` or a `body` that is not empty is P04. The answer is one JSON frame, so a catalog longer
than the server's `max_frame` is 413, as for any read; a client that meets it asks over HTTP, or
the operator raises `max_frame`. A server without the capability does not know the route and answers
it P04 (400): the stream ends and the connection stays, and a client that has read READY does
not send it.

**In an answer**, a field the profile does not show has no member in `fields`, while a field
that is absent from the node has the member with `null` (`schema.md` 4.1).

**Optional fields.** `presence` lists the layout's optional fields: the field's number, the
offset of its presence byte in the fixed area, and the bit in that byte (0 least significant;
set: the field has a value). A field that is listed and whose bit is clear is absent: a client
shows it as `null`, whatever its slot holds. A descriptor of a layout without optional fields
ends after `children`, as before (a decoder that finds the end of the descriptor's frame
there has no presence section). A client that does not know the section reads an absent field
as its type's default, because the slot and the empty tail entry hold the default
(`schema.md` 4.1); nothing before it moves. A `defaults` entry of an optional field has the
empty value when `shown` is 1: the field is absent in nodes of the writer's layout (a field
added as optional). Absent fields are masked as present ones are (`shown` 2 gives the masked
text), and a hidden field's presence bit is cleared in the rows, as its bytes are zeroed
(section 7).

**What a client refuses.** A client does not trust the numbers of a descriptor or of a row.
It reports a protocol error, and no other error, and allocates nothing whose size one number
alone gives, when: a presence bit is not 0 to 7; a field's offset or length, the fixed length or
a presence offset is above 2^31 - 1; the scale in `decimal(p,s)` is not a whole number from 0 to
255; the length in `bytes(n)` is not a whole number from 0 to 2^31 - 1, or is more than the key
component holds; an integer, decimal, date or timestamp key part is longer than 16 bytes or
outside 128 bits (date and timestamp: outside 64 bits). A packed decimal with more digits than
a 128-bit integer holds has no value. `conformance/native-refusals.json` holds these cases.

Size: about 60 bytes plus 25 per field. The bench schema's three types are under 400 bytes,
sent once per connection.

## 6. Rows

```
rows    = flags:u8  [version:u64]  [next:str]  [base:str]  node*        ; every ROWS frame of a result
flags   : bit 0 version present (reads: the snapshot's version)
          bit 1 next present (a full listing page: the HTTP answer's `next`, the last node's
          level as a path segment, which the next request passes as `after`; a `str`)
          both only in the result's last frame (the one without the more bit): a listing knows
          its next page when it ends, and frames before it are sent as they fill
          bit 2 base present, in the result's first frame only: the canonical path text of the
          depth-0 nodes' parent (empty for roots), as JSON's `path` writes it
          bit 3 async state present, bit 4 tokens present, bit 5 cuts present: the result's
          last frame only (the fields below); a client that does not read a bit whose field
          is present cannot find where the nodes start (protocol error P13 or a short frame)
head    = flags:u8  [version:u64]  [next:str]  [base:str]
          [applied_through:u64 pending:u8]  [tokens:u64]  [cuts]   ; in this order; a field is
                                                                   ; there when its flag is set
cuts    = varint count, (listing:str, next:str)*       ; a tree read that cut a listing, last frame
node    = desc:varint  depth:varint  key:lp  value:lp  nflags:u8  [lists]  [masks]
nflags  : bit 0 lists present, bit 1 masks present, bit 2 parent present, bit 3 score present,
          bit 4 hit present
lists   = varint count, type_code:u16*                     ; granted child listings of this node
masks   = varint count, (field_number:varint, text:str)*
parent  = str        ; this depth-0 node's parent path (instead of base; "" for a root)
score   = u32        ; the bits of an IEEE 754 binary32, big-endian (SEARCH; the HTTP answer's
                     ; score has that precision)
hit     = str        ; LOOKUP: the path of the indexed node, when it is not this node
```

* **cuts**: the last frame's flags have bit 5 set when a tree read cut a listing, and then
  `cuts` follows the other fields of the last frame (after `tokens`). A listing is cut by
  `each` (it has more than `each` children) or by the limit of a tree, 1000 nodes below the requested node (the node itself is not
 counted, so 1001 nodes in all): the tree then stops there, and every listing it did not finish is
  cut, in the children it still had to show. Each entry is the canonical path of a cut
  listing (`Customer/C9/Note`) and the `next` that continues it, which is what the HTTP
  answer's `next` member of the tree node maps (the `next` a plain listing gives after the
  same last child; pass it as `after`). The `next` is the empty text for a listing the limit
  stopped before its first child: list it from its start (an empty `after` is no `after`).
  A listing that ends exactly at `each` children, or at the limit, is not cut and has no
  entry; without a cut the bit is clear. A client builds the node's `next` member from the
  entries.
* **depth** is 0 for the request's node, or for each node of a listing, and the parent's depth
  plus 1 below it. Nodes come in key order, which is pre-order (`path-keys.md`, "Order"), so a
  node's parent is the nearest earlier node with depth one less. Paths are not repeated. The
  client builds them from the components when it needs them.
* **key** is the node's own path component as stored: type code, bucket, key parts in
  `path-keys.md` format 2 (or format 1), and the ordinal. The client decodes the parts with
  the descriptor's `key`. Every node, at depth 0 too, carries only its own component; the
  path of a depth-0 node is the result's `base`, its type's name and its component's text
  (the canonical path, as the HTTP answer's `path`, even where the request named the node
  by a position).
* **value** is the node's data as its writer's layout encoded it: the stored value without
  its version header (`schema.md` 4.3), with its `string(n)` fields trimmed (section 6.3). A
  sealed node (an aggregate under a data subject's key) is opened by the server first, and an
  erased one is left out, as in JSON.
* **lists**: for a node whose type has child types, in a tree read, the listings the profile
  grants. JSON shows a granted listing without children as `[]`, and these bytes carry that
  information.

What the server does per node in the fast path is one copy of the key from the block and of
the value with its padding left out (section 6.3). There is no path parse, no field decode
and no text. Estimated size for the dossier above:
204 nodes × (a component of about 16 bytes, 65 bytes of data, 5 of framing) ≈ 17.5 KB,
against 65.9 KB of JSON and 28.5 to 29.3 KB of PostgreSQL DataRow text.


### 6.1 Lookups and searches

**LOOKUP** answers ROWS with one entry per record, in the HTTP answer's order. An entry is the
record's root node, at depth 0 with base "", carrying `hit` when the indexed node is a
descendant of the root. When the caller's profile does not show the root, the HTTP answer has
the paths only, and so does the entry:

```
entry   = node | 0x00 record:str hit:str        ; descriptor id 0: no node, the record's
                                                 ; path and the indexed node's
```

The last frame's `next` (section 4.5) continues a range the limit or the scan bound stopped.
The last frame's flags may also have bit 3, `async`, set: the index is asynchronous, and
`applied_through:u64 pending:u8` follow `base`. These are the HTTP answer's
`applied_through` and `pending`.

**SEARCH** answers ROWS: the ranked nodes in the HTTP answer's order, each at depth 0 with its
`parent` and its `score`. The last frame's flags have bit 4, `tokens`, set, and
`tokens:u64`, the tokens the answer used, follows the other fields of the last frame. The ranking and the token budget are those of the HTTP route: the
budget counts the tokens of each node's JSON form, so both front ends return the same nodes.

### 6.2 Change records

The native protocol streams the changes of native aggregates. A CHANGES request with any
other path is refused with the HTTP route's status for mixed streams (422), and those changes
are read over HTTP. A CHANGE body is one record of the change stream:

```
change  = cflags:u8  position:str  version:u64  op:u8  id:16 bytes  parent:str  [before]  [after]
cflags  : bit 0 before present, bit 1 after present, bit 2 erased (the data subject's key is
          destroyed; then neither is present, and the node's identity follows `parent`:
          path:str  type:str  node_key:str, the HTTP record's `path`, `type` and `node_key`
          (the key's JSON object as text); the record has no `layout`)
op      : 1 insert, 2 replace, 3 delete
before, after = node      ; at depth 0, its own component, the fields as written: the
                          ; descriptor's defaults do not apply to change records
```

An erased record is delivered like any other (`op` is 3, delete) and a consumer that resumes
from a position before the erasure gets past it; it has no `before` or `after`, as the HTTP
record `"erased": true` has none.

`id` is the record's `key` of the HTTP stream (its 16 bytes, which the HTTP record shows in
hexadecimal). `parent` is the canonical path of the node's parent. The collection, type, key
and layout come from the descriptor and the component. The descriptors are sent on the
CHANGES stream before the first CHANGE frame that uses them. A record whose before and after
show the same fields to the caller is not sent, as over HTTP.

### 6.3 Fixed strings travel without their padding

A `string(n)` field is stored as n bytes, its UTF-8 text followed by spaces (`schema.md`,
"Layouts of the schema language"). Trailing pad blanks are not significant, as in SQL `CHAR`
(the JSON answer shows the text without them), so the protocol does not carry them. This
holds for every node value the protocol sends: ROWS nodes and the `before` and `after` of
CHANGE records.

Let S be the fields of the node's descriptor (`fields`, not variant cases) with place 0
(fixed area) and type `string(n)`, in increasing offset. On the wire, the value is the layout
value with each field of S replaced by its trimmed form; every other byte (other fixed
fields, the variant areas, the tail) is sent as it is, in the same order:

```
trimmed  = len:varint  bytes          ; the field's first len bytes
len      : shown 1: n minus the number of trailing 0x20 bytes of the field
           shown 0 or 2 (hidden, masked): 0
```

A decoder restores the layout value exactly. It walks S in offset order, copies the bytes
before each field as they are, reads `len` and the bytes, and fills the rest of the n bytes
with 0x20 for a shown field, or with zero bytes for a hidden or masked one (section 7's copy
holds zeros there, and so does the restored value). The `value` length prefix counts the
bytes on the wire. A `len` above n, or a value that ends inside a field of S or before the
fixed area ends, is a protocol error (P13, client side). Nothing else changes: the
descriptor's `defaults` carry layout bytes as before, and decoded fields, JSON and the never-
leak rule are those of the restored value.

Only spaces (0x20) are left out. Other trailing bytes, a zero byte included, are text and are
sent.

### 6.4 DL/I segments

`GET /v1/dli/{path}` (route `0x07 DLI`) reads the DL/I databases a server serves, read only
(the network API document, "DL/I databases"). The server holds the stores of those databases
open exclusively while it runs (`storage-format.md`, "Store lock"): a DL/I program in another
process cannot open them then, and a server cannot start on a store a program holds.

**Paths.** `path` is `DBD/SEG/key/SEG/key/...`: the database, then per level a segment type
and the segment's text. The text of a segment is the text of its sequence field: the field's
value as its type shows it (below; `C` without its trailing blanks), or `x:` and the field's
bytes in upper-case hexadecimal when they are not a value of the type or do not read back as
the same bytes. A segment type whose sequence field is not unique adds `~` and its ordinal;
one without a sequence field has `~` and its ordinal only. The ordinal is the twin's number
among the twins of the same text under the same parent, from 1, in bijective base-255
digits 0x01 to 0xFF (1 is `01`, 255 is `ff`, 256 is `0101`) in lower-case hexadecimal. A
request may also give `[n]` for a segment of a type without a sequence field: the n-th
twin under its parent. Path segments are percent-encoded as in aggregate paths. A path that
ends with a segment names that segment: with `tree=true` the answer is the segment and every
segment under it, in hierarchic sequence. A path that ends with a segment type is a listing
of that type under its parent (`limit`, at most 1000, default 100; `after`: the `next` of the
previous page, or the text of a segment to start after; an empty `after` is none), in
hierarchic sequence. A listing goes on from where the segment of `after` was: one deleted
since is passed over, and the page begins with the first segment that follows. A twin's
ordinal is its position, which a delete before it moves: where the type's segments have
ordinals, `next` is not a segment text but an opaque continuation that names the stored
position, valid for the caller and listing it was given to. A request is refused (422) when
`after` is a text with an ordinal that names no segment, a text the sequence field cannot
hold, or a continuation of another caller or listing.

**JSON.** The answers have the form of aggregate answers: a segment is `{"path", "type",
"key", "fields", "layout", "version"}`, under `tree=true` with `"children": {SEG: [...]}`
for every child type the caller is sensitive to (an empty array when there are none); a
listing is `{"nodes", "next", "version"}`. `key` holds the sequence field's text under the
field's name, and `"~"` the ordinal's hexadecimal digits where the segment has one. `fields`
are the segment's fields that the caller sees, valued as the schema language's layout table
shows its types (`decimal` as a string, `bytes` as lower-case hexadecimal).

The rows are those of section 6, with these differences.

* **Descriptors**: `aggregate` is the DBD name and `type_path` the segment type's path from
  the root segment type (`PART/STOCK`); `type_code` is the segment type's number in the DBD
  (its SEGM statements counted from 1); `bucket` is 0; `ordinal` is 1 for a type whose
  segments carry an ordinal. `key` is one part when the type has a sequence field, named
  after it, of type `string(2n+2)` for a field of n bytes: the segment's text, as JSON's
  `key` shows it. The type's fields are the segment's FIELD statements in DBD order, numbered
  from 1, without the system-defined names that begin with `/`, every one of them whatever
  the caller sees, laid out by the schema language's layout table (`schema.md` 4.1); the
  descriptor's `layout` is that layout's SHA-256. Field types follow TYPE=, whose values are
  X, P, C, F and H (IMS 15 System Utilities, SC27-6798-00, chapter 2, FIELD statement,
  TYPE=, PDF p. 131): `C` is `string(2n)` (a `string` length counts bytes of UTF-8, and a byte of
  the data's code page is up to two of them), `P` is `decimal(2n-1,0)`, `H` of 2 bytes is
  `int16`, `F` of 4 bytes is `int32`, and `X`, any other type and `H` or `F` of another
  length are `bytes(n)`.
* **value**: the server re-encodes the segment's fields into that layout (characters from
  the database's character set to UTF-8, packed decimal with sign `C` or `D`, binary in the
  database's byte order to `binary-be`), so a client decodes DL/I rows as it decodes
  aggregate rows. Bytes outside every field are not sent.
* **Sensitivity**: the caller's view (a PSB with SENSEG, SENFLD and OliviaDB's ROWS and MASK
  statements, one per principal) decides as a profile does in section 7. A segment type the
  PSB is not sensitive to is not sent, nor its subtree, and a path through it is not found
  (404), as is a database no PCB names. A field outside the PSB's field-level sensitivity
  (SENFLD; with PROCOPT=K only the key) is `hidden`, a masked field (MASK) is `masked`. A
  segment that fails the ROWS predicates of its database (over the fields of the segment and
  its parents) is not sent, nor its subtree. The never-leak test of section 7 covers DL/I rows.
* **Values that are not of their type**: a field whose bytes are not a value of its type (a
  packed field with a bad digit or sign, a control character in a character field) is sent as JSON shows it, `x:` and the bytes in upper-case hexadecimal: the
  node's descriptor gives the field `shown` 2 and the node carries that text in `masks` (such a
  node has a descriptor of its own). A field the caller does not see stays hidden, and one
  that is masked shows its mask of that text.
* **base**: the depth-0 nodes' parent path; for root segments it is the DBD name.
* **version**: the OliviaDB version the read was made at; all rows of a result are of that one
  committed version.

## 7. Profiles: grants, masks, rows

* **Fast path**: the profile neither masks nor filters the type's fields, and has no row rule
  on the type. The bytes are copied as stored.
* **Field grants** (`fields(...)`, `except`): the descriptor marks those fields `hidden`. In the
  server's copy of the value, a hidden fixed field's bytes are zeros and a hidden tail field
  has length 0. A hidden field's stored bytes never leave the server. The presence bit of a
  hidden or masked optional field is cleared in the copy (it would tell whether the field has a
  value), and the descriptor's `shown` decides what a client shows.
* **Masks** (`mask ... redact | token | partial(n) | partial(n, fixed)`, `pii masked`): the masked text is a string
  that may not fit the field's type or width, so it travels in the node's `masks`. The field's
  bytes in the copy are zeros, as for a hidden field, and the descriptor marks it `masked`.
  The text is the one JSON shows.
* **Row rules** hide whole nodes. The server reads the rule's field from the bytes, and a
  hidden node and its subtree are not sent, as in JSON.

The test for "never leak" checks every masked or hidden field of every node of a randomized
store under every profile: the field's stored bytes, when not all zeros or spaces, must not
occur in the response (the bytes on the wire, with fixed strings trimmed, section 6.3). The
rows decoded to JSON must equal the HTTP answer, and each restored value must equal section
7's copy of the stored value byte for byte.

## 8. Errors

ERROR carries the HTTP status and the HTTP problem body (`kind`, `detail`, `retryable`,
`version`, and the extension members `index`, `existing`, `grant`, `limit`, `field`,
`target` and the others the network API names) unchanged, so both front ends report errors
with the same codes, words and members.

Errors of the protocol itself have the kind `protocol-error` and a `code`:

| code | status | meaning | after it |
|---|---|---|---|
| P01 | 400 | malformed frame or body | connection closed |
| P02 | 400 | unknown opcode | connection closed |
| P03 | 400 | a flag bit that is not defined | connection closed |
| P04 | 400 | unknown route | the stream ends, connection stays |
| P05 | 400 | no common protocol version (HELLO) | connection closed |
| P06 | 400 | stream id 0, or a stream id already in flight | connection closed |
| P07 | 400 | a frame the state does not allow (HELLO twice, AUTH before HELLO, REQUEST before AUTH_OK is P12) | connection closed |
| P08 | 413 | frame longer than `max_frame` | connection closed |
| P09 | 429 | more streams in flight than `max_streams` | the stream ends, connection stays |
| P10 | none | (client side) a node refers to a descriptor id the client does not hold | the client closes |
| P11 | 408 | handshake not finished within `handshake_timeout` | connection closed |
| P12 | 401 | a request before AUTH_OK, or a failed AUTH | the stream ends (closed at the third failure) |
| P13 | none | (client side) a node value that does not restore (section 6.3: a trimmed length above n, a value that ends inside a fixed string or the fixed area) | the client closes |

When the server closes the connection after an error, it sends that ERROR on the stream
of the offending frame (0 when it has none) first. An error on one stream leaves the others
running.

## 9. Server and clients

* **Server**: the same async runtime as HTTP (tokio). A connection is a task with a reader
  and a writer. Reads that finish in microseconds (one node, a full-key lookup of a unique
  index: `native::small_read` in the core) run on that task. Trees, listings and searches go
  to the blocking pool and stream their frames back through a bounded channel. The row
  encoder writes into a byte sink: a socket buffer, a frame being built, or a shared-memory
  slot.
* **The DL/I path**: a DL/I call already returns binary data, namely the segment's bytes in
  the I/O area as the segment's layout has them (`schema.md` 4.6, the IMS layouts). It shares
  with the rows the principle that the data is the stored bytes. It also shares the code of
  section 7's copy (hidden and masked fields zeroed in a copy of the value) and the
  shared-memory transport. It does not share the framing: a DL/I call returns one segment
  together with its PCB feedback, not a stream of nodes.
* **Rust SDK first** (`oliviadb-rust`, crate `oliviadb`): an async connection with multiplexed
  streams. A result's frames are kept as received, and each node is a view that borrows from
  them (`&[u8]` key and value). Accessors are resolved once per descriptor
  (`desc.field("amount")` gives an offset and a type), and a string is a `&str` into the frame
  with the padding trimmed. A decimal is read from its packed bytes without allocating. Typed
  code (`oliviadb codegen`, `sdk-dsl.md`) reads a node whose descriptor names another layout of
  its type by the descriptor's numbered fields. The Java, Python and JS SDKs follow with the same decoder.
* **The bench** measures OliviaDB through the native protocol, as PostgreSQL is measured
  through its own. The JSON over HTTP numbers stay as a second row.

## 10. Tests

* Both front ends run one suite. The rows, decoded to JSON by the Rust SDK, equal the HTTP
  answers byte for byte.
* Never leak (section 7).
* **Fuzzing of the frame and handshake parser**: a `cargo fuzz` target (`native_frames`) for
  long local runs, and a property test with a seed corpus of valid and broken frames
  (truncated, oversized, unknown opcodes and flags, reused streams, out-of-order handshakes)
  that the cheap CI job runs for a short time on the stable toolchain. The parser must
  never panic, allocate beyond `max_frame` or accept a frame the state does not allow.
* Limits: handshake and idle timeouts, `max_connections`, `max_streams`, `max_descriptors`
  eviction with UNDESCRIBE, and the auth back-off, each driven by a test client and observed
  through the frames and the closed socket, never by fixed sleeps.

## 11. Decisions (review of 2026-12-02)

1. `path-keys.md` format 2 is made final. Clients decode key components with the
   descriptor's key parts. Its open list is settled in `path-keys.md` before any code.
2. Version 1 keeps JSON write bodies. Writes with field values as layout bytes are version 2,
   after the read numbers.
3. Default port 7655 (section 1). Plaintext beyond loopback only with an explicit switch and
   a start-up warning.
4. A per-connection descriptor cap with least-recently-used eviction and UNDESCRIBE (default
   4096; section 5).
5. No HTTP/2 for the JSON API: applications that care about speed use this protocol.
