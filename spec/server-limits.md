<!-- SPDX-License-Identifier: Apache-2.0 -->
# Server limits

What the servers of the core (`oliviadb-server`, `oliviadb-sql-server`, `oliviadb serve
--local`) hold for a caller, for how long, and what a caller gets when a limit is reached.
Clients may rely on the behaviour described here; the numbers are defaults that an operator
can change where a setting is named. A limit reached is never a silent drop: the request is
refused with the status or error given below.

## 1. Watches

A watch (`POST /v1/watches` of the network API, the MCP tools `memory_watch` and `data_watch`)
records the changes to the memory entities or operational data paths it names. It is read
with `GET /v1/watches/{id}` (the MCP resource `oliviadb://{tenant}/watch/{id}`) and streamed
with `GET /v1/watches/{id}/events` (section 2).

| Limit | Default | Setting (`watch_limits` in the server's configuration) |
|---|---|---|
| Entities or paths one watch names | 64 | `max_targets` |
| Watches of one principal (tenant and principal) | 16 | `max_per_principal` |
| Watches of one server | 1024 | `max_total` |
| Events a watch keeps | the latest 1000 | `max_events` |
| Time a watch is kept without being read | 1 hour | `idle_ms` (milliseconds) |

Each setting is optional and, when present, a positive integer; anything else is a
configuration error and the server does not start.

* **Creating.** A watch that names more than `max_targets` entities or paths is refused with
  422. A principal that holds `max_per_principal` watches, or a server that holds `max_total`,
  refuses one more with **429** (problem type `too-many-requests`, `retryable` true,
  `Retry-After`); the problem's `detail` says which limit. Watches past their idle time are
  deleted before the count is made, so they do not hold places.
* **Lifetime.** Reading a watch (`GET /v1/watches/{id}`, the MCP resource, or an open event
  stream of it, which reads it as it goes) makes it used. A watch not used for `idle_ms` is
  deleted when watches are next created or polled; reading it then answers 404 (`no such
  watch`). There is no explicit delete; a client that no longer needs a watch stops reading it.
* **Events kept.** A watch keeps its latest `max_events` events. When one more arrives the
  oldest is dropped. Every event has a **position** among all the events the watch saw
  (0, 1, 2, ...), whether or not it is still kept.
* **The answer.** `GET /v1/watches/{id}` answers an object with `entities` or `paths` (what
  the watch names), `cursor` (how far the watch has read the store), `events` (the kept
  events, oldest first) and **`first`**: the position of `events[0]`. `first` is 0 until an
  event has been dropped; a client that last saw position `p` and reads `first > p + 1` has
  missed `first - p - 1` events.

## 2. Event streams

Server-sent event streams (`GET /v1/watches/{id}/events`, and `GET /v1/changes` asked for as
`text/event-stream`) hold a connection and the server's work for as long as they are open.

| Limit | Default | Setting (`stream_limits` in the server's configuration) |
|---|---|---|
| Open streams of one principal (tenant and principal) | 8 | `max_per_principal` |
| Open streams of one server | 256 | `max_total` |

The interval at which open streams look for new changes (a change reaches an open stream within
one interval of its commit) is the top-level `change_interval_ms`, not a limit.

* One stream more than either limit is refused with **429** (problem type
  `too-many-requests`, `retryable` true, `Retry-After`) before anything is streamed; the
  `detail` says which limit. A stream's place is given back when it ends (the client closes
  it, or the watch it follows is gone).
* A `GET /v1/changes` answered as JSON (one batch) is not a stream and is not counted.
* **Work of open streams.** A stream does not look for changes on a timer of its own: one
  notifier per server compares what could change (the agent memory's latest transaction time,
  and the version of the operational data where the server knows it) every
  `change_interval_ms` (250 ms unless the configuration sets it, 10 to 60000: a smaller or
  larger value, or one that is not a whole number, stops the server at start) while any
  stream is open, and wakes the streams when it moved; a
  stream also looks at its keep-alive comment (`: keep-alive`, every 15 s). Where the version
  of the operational data is not known, the notifier wakes the streams every interval.
* **Watch stream ids.** Each `change` event of `GET /v1/watches/{id}/events` has as `id:` its
  position (section 1). A client resumes with `Last-Event-ID: p` and gets the events after
  position `p`; when some of them were dropped (`p + 1 < first`), the stream goes on from the
  oldest kept, and the ids show the gap.

**HTTP/2 streams of one connection.** The server's SETTINGS announce 200 concurrent streams
(`SETTINGS_MAX_CONCURRENT_STREAMS`), for event streams and ordinary requests together; it is not
configurable. A client library waits for a free stream before it sends one more; a stream opened
anyway is reset (RFC 9113, 5.1.2). The limits of this section and of section 8 apply as well.

## 3. SQL projection (`oliviadb-sql-server`)

The PostgreSQL wire protocol listener. The settings are keys of its configuration file; the
defaults are PostgreSQL's own where PostgreSQL has the setting.

| Limit | Default | Setting |
|---|---|---|
| Open connections | 100 (as PostgreSQL's `max_connections`) | `max_connections` (at least 1) |
| Open connections from one client address | no limit of its own | `max_connections_per_address` (0: none) |
| Connections that have not authenticated yet | at most three quarters of `max_connections` in all, shared as section 8 says; no limit per client address | `max_unauthenticated_per_address` (0, the default: none) |
| Time to authenticate | 60 s (as PostgreSQL's `authentication_timeout`) | `auth_timeout_ms` (at least 1) |
| Time an authenticated session may stay idle | no limit (as PostgreSQL's `idle_session_timeout` 0) | `idle_timeout_ms` (0: none) |
| Size of a message before authentication | 10,000 bytes | fixed |

* **Connection limits.** A connection over `max_connections` or
  `max_connections_per_address` gets an ErrorResponse with severity `FATAL` and SQLSTATE
  **53300** (`too_many_connections`, PostgreSQL 16 documentation, Appendix A, "PostgreSQL
  Error Codes", https://www.postgresql.org/docs/16/errcodes-appendix.html) whose message names
  the limit, and is closed. No session is started for it.
* **Authentication deadline.** The exchange from the connection's start until
  AuthenticationOk (startup message, SASL/SCRAM-SHA-256 messages) must end within
  `auth_timeout_ms`, counted from the start: the time left is checked before every read, so a
  client that sends a byte now and then cannot stretch it. Past it the connection is closed.
* **Messages before authentication.** The startup message is 8 to 10,000 bytes, and every
  message before AuthenticationOk at most 10,000 bytes, its length field included; a longer
  declared length closes the connection without reading the message. After authentication a
  message may declare up to 64 MiB. Whatever the length, the server's buffer grows with the
  bytes that arrive, so a declared length that is not sent costs no memory.

## 4. Local DL/I socket (`oliviadb serve --local SOCKET`)

DL/I programs on the server's host attach through a Unix socket and exchange calls through
slot files in the directory `SOCKET.slots`.

* **Modes.** Whatever the umask: the directory `SOCKET.slots` is `0700`, the socket `0600`
  and each slot file `0600`, all owned by the server's user. The socket is created inside the
  private directory, given its mode there and only then moved to `SOCKET`, so it is never
  reachable with another mode.
* **Peer check.** Before anything is read from a connection the server asks the kernel for
  the connecting process's user and primary group (`getpeereid` on macOS and the BSDs,
  `SO_PEERCRED` on Linux). It accepts the server's own (effective) user, users named with
  `--local-allow-uid UID` (repeatable), and, with `--local-group GID`, processes whose primary
  group is that group. Anyone else gets a refusal naming their user id and the connection is
  closed. With `--local-group` the socket and slot files are given to that group with mode
  `0660` and the directory `0750`.
* `--local-allow-uid` and `--local-group` without `--local` are a usage error.

## 5. Signing keys of an OAuth issuer (JWKS)

When the server's configuration names the issuer's keys as a file (`jwt.jwks_file`), the
file is read again on use when at least one second has passed since it was last read. A key
removed from the file is refused from then on, and a key added is accepted, without a
restart. A file that cannot be read or parsed, or has no `keys` array, leaves the keys as
they were (the server says so on standard error), so a half-written file does not lock
callers out. The
accepted algorithms are a fixed allow list either way.

When the configuration names the issuer's key set by URL instead (`jwt.jwks_url`; not both with
`jwks_file`), the server fetches it (RFC 7517) in the background:

* **Where from.** `https://`; `http://` only to a loopback address. No redirect is followed, no
  user or password in the URL. The answer must be status 200 with a JSON object whose `keys`
  array is not empty; anything else is a failed fetch. At most 1 MiB is read. `jwks_ca_file`
  adds trusted certificate authorities to the system's.
* **When again.** After the freshness the answer states (`Cache-Control: max-age`, less `Age`,
  RFC 9111; `no-store` and `no-cache` state none), or after `jwks_refresh_s` (default 3600) when
  it states none, kept within `jwks_min_refresh_s` (default 30) and `jwks_max_refresh_s`
  (default 86400). A failed fetch is retried after `jwks_min_refresh_s`, doubling up to
  `jwks_refresh_s`.
* **Rotation.** A token whose `kid` the set does not hold makes the server fetch again at once,
  at most once per `jwks_min_refresh_s`, so a stream of tokens with made-up `kid` values cannot
  make it fetch in a loop. That token is refused (401); a token with the new `kid` is checked
  against the new set once it has been fetched. A configuration reload fetches again at once.
* **Failure.** A failed fetch leaves the last good set in use, for at most `jwks_max_stale_s`
  (default 86400) after the fetch that produced it. After that every token is refused (401)
  until a fetch succeeds: the server fails closed. The failures are in the metrics
  (section 10).
* **No set yet.** The first fetch is made when the server starts, on the standby of a pair
  too; a failure is logged and does not stop the start. Until a fetch has succeeded a token is
  not judged: it is answered 503 `unavailable`, `retryable: true` (native protocol: ERROR 503,
  which does not count as a failed AUTH; Redis protocol: `TRYAGAIN`), not 401.

## 6. Metrics

`GET /metrics` (Prometheus text format, version 0.0.4) is an operator's report, like
`/v1/admin/stats`: it is answered only after authentication and only to a caller with the
admin scope (OAuth scope `oliviadb.admin`). Without a credential it is **401**, with a
credential without the admin scope **403**. `/healthz`, `/readyz` and `/v1/openapi.json`
need no credential.

## 7. Transactions

A transaction (`POST /v1/txn`, a single write, the typed clients' `txn`, `MULTI`/`EXEC` of the
Redis facade, a write over the native protocol) is all or none and serialisable over any records
its caller's profile may write (`schema.md` 6.2). The server bounds what one transaction may
hold:

| Limit | Default | Setting (`txn_limits` in the server's configuration) |
|---|---|---|
| Records of one transaction under `txn scope cross` without `max` | 100, or `max_records` when that is smaller | `default_records` |
| Records of one transaction, whatever the profile says | 256 | `max_records` |
| Bytes one transaction writes (keys and values, index and reference entries included), when it ends | 4 MiB (4,194,304) | `max_bytes` |
| The same while it runs, counting what a later operation replaces | 16 times `max_bytes` | `max_bytes` |
| Node values one transaction answers (`read`, `returning`, `add`) | 16 times `max_bytes` | `max_bytes` |
| Nodes all `move` and `copy` operations of one transaction rewrite together | 200,000 | fixed |

Each setting is optional and, when present, a positive integer; a `default_records` that is written may not
exceed `max_records`. Anything else is a configuration error and the server does not start.
A profile whose `max N records` exceeds `max_records` is a configuration error too: the server
does not start and names the profile.

* **Over a bound.** A transaction over its profile's bound, over `max_records` or over
  `max_bytes` is refused with **413** (problem type `txn-too-large`, `retryable` false); the
  `detail` names the bound that stopped it and says that the transaction writes more, and `limit`
  carries that bound: `max_bytes`, or 16 times it when the transaction was stopped while it ran or for what it answers
  (an operation that can only add to what is written is held to `max_bytes` at once). A refusal while the operations run carries
  `op_index`, the operation that passed the bound. A refused `copy` or `move` says how to do
  it in parts. It gives no count, which
  would tell what the caller may not read: the length of stored fields, or how many records
  refer to a deleted one. A delete refused for its size still shows that there is more behind
  the record than the request names. Nothing is written. Records are
  counted as distinct (aggregate, root key) pairs, including those that cascades and
  reference rules write.
* **Kill switch.** `"cross_txn": false` in the server's configuration (default `true`): the
  server does not start with a schema in which a service or agent profile says `txn scope
  cross`, and names the profile. An operator removes such profiles, or the setting, to start.
  Programs (imported PSBs) are not affected: their sync points are DL/I's.
* **Audit entry.** Every committed transaction that wrote more than one record writes one line
  to the audit log (`audit_log`), besides the request's own line:
  `{"ts_ms", "event": "txn", "tenant", "principal", "profile", "purpose", "records":
  [[aggregate, root key], ...], "version", "attempts"}`, records in key order, `version` as
  a decimal string. Without an audit log nothing is written.
* **Metrics** (`/metrics`, section 6), per committed transaction, labelled `records="one"` or
  `records="several"`: `oliviadb_txn_commits_total` (transactions), `oliviadb_txn_attempts_total`
  (attempts they made: 1 when no conflict was met), `oliviadb_txn_pessimistic_total` (attempts
  that ran with locks after optimistic attempts conflicted); `oliviadb_txn_records_total`
  (records the several-record transactions wrote); `oliviadb_txn_refused_total{status}`
  (transactions refused by a scope, a bound or a limit: 403 or 413).

## 8. Connections and deadlines of the listeners

The HTTP listener (`listen`: the network API, MCP, the console) and the native protocol's
listener (`native_listen`, `native-protocol.md` 3) bound how many connections they hold and
how long a connection may take before it does useful work, so that clients that connect and
then send nothing, or send slowly, cannot hold the server's connections and tasks.

| Limit | HTTP default (`http_limits`) | Native default (`native_limits`) |
|---|---|---|
| Open connections of the listener | 1024 (`max_connections`) | 1024 (`max_connections`) |
| Open connections from one client address | 256 (`max_connections_per_address`, 0: none) | 256 (`max_connections_per_address`, 0: none) |
| Connections that have not authenticated yet, in all (native and Redis protocol) | not applicable; Redis protocol 100 | three quarters of `max_connections` |
| The same from one client address | not applicable; Redis protocol: none (`max_unauthenticated_per_address`, default 0) | none (`max_unauthenticated_per_address`, default 0) |
| From the accepted connection to the end of the TLS handshake | 10 s (`handshake_timeout_ms`) | within `handshake_timeout_ms` (10 s), which also covers HELLO through AUTH_OK |
| An HTTP/1 request head or a partial native frame | 10 s (`header_timeout_ms`), including the wait for the next head on a keep-alive connection | 10 s (`handshake_timeout_ms`), from the first byte |
| A request's whole body, from the end of its head | 60 s (`body_timeout_ms`) | not applicable (frames) |
| No request in flight | 60 s (`idle_timeout_ms`) | 300 s with no frame either way (`idle_timeout_ms`) |

Each setting is optional; when present a positive integer (milliseconds for `*_ms`), except
`max_connections_per_address` and
`max_unauthenticated_per_address`, which may be 0 for no limit of their own. Anything else is a
configuration error and the server does not start, naming the key.

* **Over a connection limit, HTTP.** The connection is closed as soon as it is accepted:
  nothing is read from it and nothing is sent (no TLS handshake, so no HTTP status can be
  given). A place is given back when one of the counted connections ends.
* **Over a connection limit, native.** As `native-protocol.md` 3: ERROR 503 right after READY,
  then the connection is closed. Its handshake is bounded by `handshake_timeout_ms`.
* **Handshake.** A connection that has not finished the TLS handshake within
  `handshake_timeout_ms` of being accepted is closed without an answer.
* **Request head.** An HTTP/1.1 request whose head has not been received whole within
  `header_timeout_ms` of waiting for an HTTP/1 request head is not served and the
  connection is closed. This can close a quiet HTTP/1 connection before `idle_timeout_ms`.
* **Body.** A body not received whole within `body_timeout_ms` is answered **408** (problem
  type `request-timeout`, `retryable` true); the `detail` names the setting. Nothing of the
  request is carried out.
* **Idle.** An HTTP connection is idle while no request is in flight on it: before its first
  request, between requests of a kept-alive connection, and while a request head is still
  arriving. A request is in flight from the end of its head until its answer has been sent
  whole, so an open event stream (section 2) is never idle. An idle connection is closed
  after `idle_timeout_ms`, whatever bytes trickle in meanwhile.
* **One client address** is the peer's IP address as the listener sees it. Behind a reverse
  proxy or a load balancer every client has the proxy's address: raise
  `max_connections_per_address` there, or set it to 0 and let the proxy limit clients.
### HTTP request rates and the shared blocking pool

Past the connection limits, the HTTP listener bounds how many requests a client may send.
HTTP and the native REQUEST opcode share one limit on blocking work:

| Limit | Default (`http_limits`) |
|---|---|
| Requests a second from one client address, and the burst after a quiet time | 20000 (`requests_per_second_per_address`), 40000 (`burst_per_address`) |
| Requests a second of one caller, and its burst | 10000 (`requests_per_second_per_caller`), 20000 (`burst_per_caller`) |
| Requests worked on at a time (memory, agent state, aggregates, MCP) | 256 (`max_blocking`) |
| How long a request waits for one of those places | 5 s (`blocking_wait_ms`) |

* Each rate is a token bucket: it holds up to the burst and refills at the rate. A request
  that finds it empty is answered **429** (problem type `rate-limited`, `retryable` true) with
  `Retry-After` in whole seconds (at least 1, RFC 9110 10.2.3), and is not carried out. The
  exact wait, usually a few milliseconds for a bucket that refills at thousands a second, is in
  the `retry-after-ms` header and the problem's `retry_after_ms` member (whole milliseconds, at
  least 1); a client that can sleep that long should, instead of a whole second. A rate of 0
  switches that limit off. The server logs the rates it runs with at start.
* The address's rate is counted before the request's credentials are read (so wrong keys
  count too); `/healthz`, `/readyz`, `/v1/openapi.json` and the console's files are not
  counted. An IPv6 client counts by its /64 prefix, an IPv4-mapped address as its IPv4
  address. The caller's rate is counted after authentication: by the API key's `id` when it
  has one (section 10), else by tenant and principal.
* At most 65 536 buckets are kept for each kind; past that, buckets that are full again (a
  client quiet long enough) are forgotten first.
* A request that finds no place within `blocking_wait_ms` is answered **503** (problem type
  `busy`, `retryable` true) and is not carried out. HTTP adds `Retry-After: 1`. Native
  change streams take a place for each poll, not for the lifetime of the stream. Native
  reads that can complete on the receiving task need no blocking place.
* Behind a reverse proxy every client has the proxy's address: raise or switch off the
  address's rate there and let the proxy limit clients.

* **Connections that have not authenticated yet** (native, Redis protocol, SQL).
  `max_unauthenticated_per_address` (default 0: no limit) is a limit per client address of
  connections not authenticated yet. With all unauthenticated places taken, a newcomer waits for one
  to free itself; after 1 s one from an address holding fewer takes the oldest place of the address
  holding the most, and a newcomer that waited is refused after 2 s. At most 128 newcomers wait: while
  they do, one more does not wait. From an address holding fewer places it takes the oldest place of
  the address holding the most at once; from the address holding the most (or as many) it is refused
  at once.
* The Redis-protocol facade (`resp_listen`) takes `max_connections`,
  `max_connections_per_address` and `handshake_timeout_ms` of `http_limits`, counted for its
  own listener, and closes a connection over a limit at once, as HTTP does. Its connections
  have no idle deadline (as Redis's own `timeout 0`) once authenticated. Until then a connection
  is closed `handshake_timeout_ms` after it was accepted, may send commands of at most 8 arguments
  of 64 KiB, and is one of at most 100 such connections (with all taken: the rule below). A line is at most 64 KiB, a command at
  most 8 MiB. The SQL projection has the limits of section 3.

## 9. Context packs and pages

What a caller's reads leave behind, and how much one read may ask for. The bounds are
fixed (not settings) and hold for the network API, MCP and embedded use alike.

| Limit | Bound |
|---|---|
| Time a context pack (`memory_recall`'s `pack`) can be expanded | 24 hours (its handle's lifetime) |
| Packs kept for `memory_expand`, per principal (tenant and principal) | the newest 256 |
| Packs kept by one server | 16,384 |
| Items or namespaces of one agent state page (`limit` of `state_list`, `state_namespaces`, `state_search`) | 1 to 1000 |
| Keys of one `state_get_many` call | 1 to 100 |
| Items of one `state_put` call with `items` | 1 to 1,000 |
| Where a page starts (`offset` of `state_namespaces`, `state_search`) | at most 10,000 (deeper pages are read with the cursor `next`) |
| Components of a search vector (`vector` of `state_search`) | at most 4096 |
| Components of a stored vector (`vector` of `state_put`) | stored also when more than 4096; a search by vector leaves such a vector out and names its namespace in `skipped_namespaces` |
| Nesting of an agent state document: objects and arrays in the value, a path of `state_update` and the value put at it counted together | at most 100 levels (422) |

* **Deep documents.** A write that would give a document more levels changes nothing. A document
  nested more deeply than a server can read, stored by 0.6.10 or earlier, is listed with a null
  `value`, `unreadable`: `too-deep` and, to a caller with no mask, its stored JSON as the string
  `value_text`. It cannot be changed by `state_update`; `state_put` over it and the deletes work,
  and `GET /v1/admin/check` and `oliviadb check` name it.
* **Packs.** A recall keeps its pack's references so that `memory_expand` can open them. When
  a principal holds 256 packs, its oldest is dropped for a new one; when the server holds
  16,384, the oldest of all is. Expanding a pack that is no longer kept, or has expired, is
  refused as an unknown reference (the error says the pack is no longer kept); recall again.
* **Pages and vectors.** A `limit`, `offset` or vector beyond its bound is refused with
  **422**, the error naming the bound; nothing is clamped silently.
* **Cursors: the way to read everything.** Each answer of `state_list`, `state_namespaces`
  and `state_search` carries `next`: an opaque cursor for the following page, or `null` on
  the last one. The next request is the same request with `after` set to it (and `offset`
  0 or absent: a cursor with a non-zero `offset` is refused with **422**). Reading page after
  page so has no depth bound, and the pages hold together while others write: an item (a
  namespace) that is there for the whole reading and keeps its place is returned exactly
  once; one written or deleted meanwhile may be returned or not. The place of an item is its
  key (lists, and searches without a query or vector: the caller's own items, then the
  tenant's, each in namespace and key order), its namespace (namespaces), or its score and
  key (ranked searches: a vector search's scores are the item's own, while a text query's
  depend on the other items, so a ranked page after writes may miss or repeat an item whose
  score moved across the cursor).
* **What a cursor is bound to.** A cursor is sealed (authenticated encryption under the
  tenant's key) with the operation, the tenant, the principal and the request's other
  arguments (namespace and `reverse`; prefix, suffix and `max_depth`; namespace prefix,
  query, vector, filter and `semantic`). It opens only for that caller and that request: a
  changed, made-up, another tenant's or another principal's cursor, or one passed to another
  request, is refused with **422** `invalid cursor`. A cursor does not expire and holds only a
  position, never an item's value. Cursors start with `~c1.`; `after` of `state_list` that
  does not start so is a key (the older form: the page starts after that key, before it when
  `reverse`).
* **Offsets.** `offset` stays for small listings within its bound; a reader that needs
  everything uses cursors.

## 10. API keys: ids and expiry

An entry of `api_keys` in the server's configuration may have, besides `sha256` and its
identity:

| Key | Value | Effect |
|---|---|---|
| `id` | a string, unique among the keys | names the key in the audit log (`"key"` of each request's line) instead of the key itself |
| `expires` | an RFC 3339 timestamp (`2026-12-31T00:00:00Z`) | from that instant the key is refused with **401** (`API key <id> expired`) over every listener, without a restart |

* **Audit line of a request.** Besides `ts_ms`, `tenant`, `principal`, `user`, `auth`, `key`,
  `method`, `path`, `status` and `traceparent`, every line of the audit log has `protocol`:
  `http`, `mcp`, `native`, `resp`, `dli` or `sql`. An `mcp` line has an `mcp` array with, per
  JSON-RPC message, the `rpc` method, the `tool` of a `tools/call` and the arguments that name
  data (`path`, `paths`, `index`, `namespace`, `namespace_prefix`, `aggregate`); values are
  never logged. A `sql` line is a login (`method` `SQL LOGIN`, `sqlstate` `28P01` and status 401
  when it failed, with `peer`) or a statement (`method` `SQL <verb>`, `tables`, `sqlstate` `ok`
  or the error's, `sql_user`); the statement text and its parameters are not logged. A request
  refused with 401 for its key carries `key`: the `id` of an expired key of this server, or
  `sha256:` and 8 hex digits of the hash of an unknown key, never the key itself.
* Two entries with one `id`, or an `expires` that is not a timestamp, are a configuration error:
  the server does not start and names the key.
* A rotation with an overlap is two entries of one identity, the old one with `expires`.
* **A second file for identities.** `identities_file` names a JSON object with `api_keys` and/or
  `jwt` (as a rule), relative to the configuration's directory; its members count as members of the
  configuration, and one given in both is a configuration error. The path is opened anew at every
  read, so a file replaced or a symbolic link repointed is what a reload sees.
* **TLS versions.** Every listener takes TLS 1.3 only, except the SQL (PostgreSQL protocol)
  listener, which takes TLS 1.3 and TLS 1.2, the latter with ECDHE key exchange and an AEAD
  cipher only (RFC 9325 section 4.2). `sql.require_tls13` (default `false`) makes it take TLS 1.3
  only; `true` without a certificate is refused at start.
* **Reload without a restart.** `SIGHUP`, and `POST /v1/admin/reload` (admin scope; answers
  `{"api_keys": N, "added": [...], "removed": [...], "reloaded": [...]}`), are one reload: it
  reads `api_keys` of the configuration file and its `identities_file` again, `sql.users` and the
  files of `tls`, and opens the audit log again; `reloaded` names what was read (`api_keys`,
  `tls_certificate`, `sql_users`, `audit_log`). The files are read and checked first: when one
  does not load, the keys, the certificate and the SQL users stay as they
  were (the route answers **422**, a `SIGHUP` is logged as refused). A key removed is refused
  from the next request on over HTTP; a session already authenticated on the native, Redis or
  SQL listener keeps its identity until it closes. A new SQL login is checked against the users
  just read. Everything else in the file is read at
  start only, `jwt` included: a reload that finds sections changed since the start adds their
  names, sorted, in `"restart_needed"` to its answer (`["dli", "jwt"]`). A file with a `jwt`
  block and no `api_keys` has an empty list of keys and is accepted. A takeover in a pair is a
  reload, compared with what the node read at its start. Each reload writes one audit line: `protocol` `admin`, `method` `RELOAD`,
  `path` `api_keys`, `status` 200 (or 422), `key` the id of the key that asked (none for
  `SIGHUP`), `source`, and `added` and `removed` as key ids (a key without an `id` is named
  `sha256:` and the first 8 hex digits of its stored digest). Keys are never written.
* **Metrics.** `oliviadb_api_keys` (keys in force), `oliviadb_api_key_expires_in_seconds{key}`
  (per key with an `expires`; negative once expired: alert on a value below the rotation lead
  time), `oliviadb_api_key_reloads_total{result="ok|refused"}`. With `jwks_url`:
  `oliviadb_jwks_fetches_total{result="ok|failed"}`, `oliviadb_jwks_keys`,
  `oliviadb_jwks_age_seconds` (since the last good fetch; -1 before the first) and
  `oliviadb_jwks_expired` (1 while tokens are refused for want of a set). The server also
  warns on standard error at start and at each reload of keys that expire within 14 days.
* The configuration holds the SHA-256 of each key, which is a lookup, not a password hash: keys
  are meant to be random (at least 128 bits, for example `openssl rand -hex 24`). A key is
  compared by digest, without stopping at the first difference.

## 11. Models behind a network service

An embedder or a reranker of the `models` block may be a model behind a network service (an
object with `provider`: `openai` for the OpenAI embeddings API, `cohere` for the Cohere
rerank API). The server's client of each:

| Key | Default | Range | Effect |
|---|---|---|---|
| `timeout_ms` | 10 000 | 100 to 600 000 | connecting, sending and reading one request together; also the longest wait for a free connection |
| `budget_ms` | 20 000 | 1 000 to 600 000 | the most one request takes in all, its tries and the waits between them included; a wait that would run past it is not started and the request fails as unavailable (retryable) naming the budget. The default is below the 30 s that most HTTP clients of agent frameworks allow |
| `retries` | 2 | 0 to 10 | further tries after a refused connection, a timeout, `408`, `429`, `500`, `502`, `503` or `504`; none after any other answer |
| `batch` | 64 texts (embedder), 100 passages (reranker) | 1 to 2048 | texts or passages of one request |
| `concurrency` | 4 | 1 to 256 | requests to the service at a time, per model |
| `max_input_chars` | 6 000 (embedder) | 64 to 1 000 000 | the longest text sent as one input; a longer text is embedded by parts of this size (at most 48 000 characters of it in all) and its vector is the mean of the parts' unit vectors at unit length. An answer `400`, `413` or `422` to a text halves the parts, down to 128 characters, and asks again |
| `dims` | required (embedder) | 1 to 16 384 | components of every vector; an answer with another number is a failure |

* The tries wait 250 ms, 500 ms, 1 s, 2 s, 4 s (at most 4 s, plus up to a quarter at random),
  or the answer's `Retry-After` in seconds, at most 10 s.
* An answer that retrying will not change (a `4xx` other than `408` and `429`, an answer that is not
  the API's JSON, another number of dimensions than `dims`) fails the memory call as **502**
  `model-refused` with `"retryable": false` and a text for the operator; a service that does
  not answer, is slow or answers `408`, `429` or `5xx` fails it as `503` retryable.
* Per model the server counts requests, failures, failures since the last success and the last
  error (`GET /v1/admin/stats`, `models.embedder` and `models.reranker`); `/healthz` and
  `/readyz` stay `200` and add `models_failing` (the model, its id, `consecutive_failures`, the
  last error) while a model's last 3 or more requests failed.
* An answer's head is at most 64 KiB and its body at most 256 MiB; more is a failure.
* The key comes from the environment variable `api_key_env` names, read at start, and is sent
  as `Authorization: Bearer`. It is never written to the log or to an error, and an answer
  that repeats it has it replaced by `[redacted]`. The server refuses to start when the key
  would go over plain `http` to a host other than a loopback address, unless the block says
  `insecure_http: true`.
* `send_masked: true` sends the text through the memory's personal-data masker first (the
  start is refused without one).
* At start the embedder is asked for one vector: an answer with another number of dimensions,
  or a refusal (`4xx` other than `429`), stops the start; a service that does not answer is
  logged and the server starts.
* A memory or agent-state request whose model fails is answered **503** `unavailable`
  (`retryable`), with nothing written.

## 12. Aggregate vector search

These limits apply to one server over all protocols (native VECTOR_SEARCH, MCP
`aggregate_vector_search`, HTTP, and SQL). They are not tunable.

| Limit | Value |
|---|---|
| Indexed fields per declaration | 8 |
| Index name | 1–128 UTF-8 bytes, without NUL |
| Vector dimensions | 1–2048 |
| Text sent for each field or query | 8192 UTF-8 bytes; oversized queries refused, indexed fields truncated |
| Ordinary equality filters per query | 8 |
| Results and token budget | 100 results; 100 000 tokens, or the search grant's lower bound |
| Index readiness wait | 0–5000 ms, default 2000 ms with `min_version`, 0 without |
| Active vector queries per server (scans and model calls; a wait for readiness holds none) | 4 |
| Vector queries of one caller (tenant and principal) at once, waits included | 2 (429 `rate-limited`, retryable) |
| Exact scan per call | 1 000 000 entries and 4 GiB of stored vector payload, whichever comes first |
| Per-call HNSW search breadth override | 1–4096 |

Overlarge declarations or unsupported models are refused. An ill-formed JSON
request gives 400, invalid arguments give 422, and a query that exceeds a scan
limit gives 413 (`vector-index-limit`). Saturation, an unavailable index snapshot,
a missed readiness deadline or a failed model call gives retryable 503. A `min_version`
above the latest version the node has committed gives 422 at once.
The wait limit applies only to index readiness, not to the subsequent scan or model
calls. SQL's scan and statement time limits also apply.

Stored components use four bytes each; a vector also has a 32-byte text digest,
with one presence byte per record, path keys, tree overhead and subject sealing
where applicable. Disk use depends on compression and retained history. Scan work
is linear in indexed vectors/dimensions; the retained neighbor set is bounded by the
result or rerank limit. An HNSW graph may retain an in-memory copy of non-sensitive
vectors and their graph edges. It uses a separate, configurable memory estimate; the
exact scan limits still apply when the graph is not used. SQL scan and time limits
also apply to graph traversal.

## 13. Boolean conditions in `where`

A `where` (listing, index lookup, `check` of a transaction; `native-protocol.md` 4.6) holds at most
**8 levels** of `and`, `or` and `not` nested in one another and at most **64 conditions and
operators** in all, counting every comparison and every `and`, `or` and `not`. A condition over
either limit is refused with 422 before any node is read; the limits are not settings.

The `where` and `after` of a write (`native-protocol.md` 4.11) have the same limits, and an operand (a field, `neg`,
`plus`, `minus`, `coalesce`, a literal inside them) counts as one of the 64 and its nesting as levels. A `scope:
aggregate` guard reads at most **100 000** nodes of the subtree, else 413 `txn-too-large`.

## 14. Times to live

The `ttl_ms` of `state_put` (the request's and each item's) and of `state_append` is 1 to
**3 153 600 000 000** ms (100 years of 365 days). A larger value is refused (422 over HTTP, a
tool error over MCP) naming the member, and nothing of the call is written. Added to the server's
clock, a value near 2^64 would wrap and the document would be expired as it is written. A
document that is not to expire is written without `ttl_ms`.

## 15. History kept

A server releases versions of records that newer versions have replaced, once they are older than the
`history` setting of its configuration. The current version of a record is never released.

`history` is a duration or `all`, or an object with one of these per kind: `memory` (agent memory), `state`
(agent state), `aggregates` and `dli` (DL/I databases). A kind the object does not name has the default. A
member that is not one of these four is an error that names it; later versions may add members.

| | |
| --- | --- |
| Default | 30 days |
| Smallest value | 1 day |
| `all` | nothing is released |

Agent state and aggregates are stored together: that store keeps the longer of the two values, and the
longest `history` of the schema's aggregates when that is longer still.

A version is also kept, however old, while something in the server still has to read it: an asynchronous
index or a derived view that has not reached it (reported as an error once it is older than `history`, with
the command that rebuilds it), a backup that is being taken, and a unit of work that writes. A request that
only reads does not keep a version longer than `history`.

A request for a version or a position older than the versions kept is refused (410 `gone`,
native-protocol.md 4.10); it is never answered with a newer one.

A data directory a server has just created holds nothing older than itself: for agent state and
aggregates the oldest version kept is the one of its creation, from the first request on, also with
`history` `all`. An `as_of` before it is 410 with `oldest_version`, not the answer for a record that
was not there.

Releasing does not start at once:

* the first start on a data directory written without this setting (an upgrade or a restore): after 7 days;
* after `history` has been made shorter: after 24 hours; the start reports from which time on history
  will be released. Making it longer again brings nothing back;
* after the server has been stopped for more than a day: after 24 hours;
* while the wall clock and the monotonic clock disagree by more than an hour, or the clock has gone
  backwards: not at all.

A start whose windows differ from those the data directory was last run with says so, per kind (agent
memory; agent state and aggregates): for a shorter window the old and the new value, the time from which
versions are released and which; for a longer one that what was released does not come back.
The first start on a data directory written without this setting says the same of the data already there.
`GET /v1/admin/stats` has the member `history`: the windows in force (`memory`, `state_and_aggregates`,
`dli`, which is `all`: DL/I databases release nothing) and `released_from`, the time before which nothing
is released, or null.

`known_at` of agent memory is not a request for a replaced version: it reads the claims, which are kept
until they are forgotten or erased, and is answered whatever `history` is.

In a high-availability pair only the primary decides what is released; the standby applies the same
boundary. Erasure of a data subject does not depend on this setting.

## 16. DL/I server over TCP (`oliviadb serve`)

The protocol of the stand-alone DL/I server has no authentication. The server therefore listens
on a loopback address only: an address another host can reach, or a host name with one among its
addresses, is refused at start, unless `--allow-remote-unauthenticated` is given (one warning at
start).

| Limit | Default | Setting | When it is reached |
|---|---|---|---|
| Request line, the newline included | 4,194,304 bytes | fixed | a response with `ok` false; the connection is closed and its unit of work backed out; no more of the line than the limit is held |
| Open TCP connections | 1024 | `--max-connections` (at least 1) | one more gets a response with `ok` false and `retryable` true, and is closed |
| Time from a connection's start to its first request | 60 s | fixed | the connection is closed |

The request line of the local socket's `attach` (section 4) is bounded by the same 4,194,304 bytes.

### 16.1 The operator's requests

`unfreeze`, `pitr_begin` and `stats` with `reset` true are the operator's requests. The server
takes them from a session of the local socket whose peer user id is the server's own; a user or
group admitted to the socket for programs does not make them. Over TCP they are refused (`ok`
false, `retryable` false, and nothing is done) unless the server was started with `--tcp-admin`,
which warns at start that it goes away in 0.8.0.

`pitr_begin` makes a baseline only in a new directory below the server's `--pitr-dir`: an
absolute path without `..` whose parent, links followed, is that directory or lies below it.
Without `--pitr-dir` it is refused, whoever asks.

Where there is no Unix socket (Windows) the operator's requests are taken only with `--tcp-admin`;
without it a freeze is lifted by restarting the server, and a baseline is taken while it is
stopped.

The other requests are open to every connection. `status` and `stats` tell it the run's id, the
process id (`hello`), the uptime, the latest version, the number of sessions, a freeze with the
error and the file it happened on, the block cache, and per PSB, PCB and function the call counts,
status codes and latencies; no segment data or key.
