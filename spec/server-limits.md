<!-- SPDX-License-Identifier: Apache-2.0 -->
# Server limits

What the servers of the core (`oliviadb-server`, `oliviadb-sql-server`, `oliviadb serve
--local`) hold for a caller, for how long, and what a caller gets when a limit is reached.
Clients may rely on the behaviour described here; the numbers are defaults that an operator
can change where a setting is named. A limit reached is never a silent drop: the request is
refused with the status or error given below.

## 1. Watches

A watch (`POST /v1/watches` of the network API, the MCP tools `watch_create` and `data_watch`)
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

* One stream more than either limit is refused with **429** (problem type
  `too-many-requests`, `retryable` true, `Retry-After`) before anything is streamed; the
  `detail` says which limit. A stream's place is given back when it ends (the client closes
  it, or the watch it follows is gone).
* A `GET /v1/changes` answered as JSON (one batch) is not a stream and is not counted.
* **Watch stream ids.** Each `change` event of `GET /v1/watches/{id}/events` has as `id:` its
  position (section 1). A client resumes with `Last-Event-ID: p` and gets the events after
  position `p`; when some of them were dropped (`p + 1 < first`), the stream goes on from the
  oldest kept, and the ids show the gap.

## 3. SQL projection (`oliviadb-sql-server`)

The PostgreSQL wire protocol listener. The settings are keys of its configuration file; the
defaults are PostgreSQL's own where PostgreSQL has the setting.

| Limit | Default | Setting |
|---|---|---|
| Open connections | 100 (as PostgreSQL's `max_connections`) | `max_connections` (at least 1) |
| Open connections from one client address | no limit of its own | `max_connections_per_address` (0: none) |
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
callers out. Keys given inline in the configuration (`jwt.jwks`) are fixed until restart. The
accepted algorithms are a fixed allow list either way.

## 6. Metrics

`GET /metrics` (Prometheus text format, version 0.0.4) is an operator's report, like
`/v1/admin/stats`: it is answered only after authentication and only to a caller with the
admin profile (OAuth scope `oliviadb.admin`). Without a credential it is **401**, with a
credential without the admin profile **403**. `/healthz`, `/readyz` and `/v1/openapi.json`
need no credential.

## 7. Transactions

A transaction (`POST /v1/txn`, a single write, the typed clients' `txn`, `MULTI`/`EXEC` of the
Redis facade, a write over the native protocol) is all or none and serialisable over any records
its caller's profile may write (`schema.md` 6.2). The server bounds what one transaction may
hold:

| Limit | Default | Setting (`txn_limits` in the server's configuration) |
|---|---|---|
| Records of one transaction under `txn scope cross` without `max` | 16 | `default_records` |
| Records of one transaction, whatever the profile says | 256 | `max_records` |
| Bytes one transaction writes (keys and values, index and reference entries included) | 4 MiB (4,194,304) | `max_bytes` |

Each setting is optional and, when present, a positive integer; `default_records` may not
exceed `max_records`. Anything else is a configuration error and the server does not start.
A profile whose `max N records` exceeds `max_records` is a configuration error too: the server
does not start and names the profile.

* **Over a bound.** A transaction over its profile's bound, over `max_records` or over
  `max_bytes` is refused with **413** (problem type `txn-too-large`, `retryable` false); the
  `detail` names the limit and how far the transaction went. Nothing is written. Records are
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
