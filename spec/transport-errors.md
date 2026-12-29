<!-- SPDX-License-Identifier: Apache-2.0 -->
# What a client does when a request fails on the way

One table for the four client libraries, over HTTP, the native protocol (blocking and async) and
change streams. `conformance/transport-errors.json` holds the same rows as data; every library
runs it against a small fault server, so a row cannot be repaired in one place and stay broken
in another.

## 1. Terms

* **Not sent**: the client knows the server did not carry the request out. A connection that was
  refused, or that ended before the request was written, is not sent. A request that was written
  and got no answer is not "not sent", whatever the cause.
* **Retrying client**: the HTTP client, and the native clients that reconnect (the reconnecting
  client or pool). A single native connection (`connect_tcp`, `connect_tls`, `connect_unix`)
  does not retry; it raises at once, with the same class, `retryable` and text.
* **Retried**: the retrying client tries again itself until both the retry time (`retry_for`,
  default 15 s) and the rounds (`retries`) are used up, with a pause that grows to at most 1 s.
  **One address is a node like any other**: a pair behind one address, or a restart, is ridden
  out. With several addresses the next node is tried first. A failure of the connection or its
  handshake that is not retryable (a certificate, a refused credential) may be tried once on each
  other address and is then final: no waiting and no second round. A request the server answered
  with a final error is never sent to another address.
* **Read**: a GET, a POST route that only reads, a native read operation. **Keyed write**: a
  write with an idempotency key, safe to send again. **Plain write**: any other write.

## 2. The causes

| id | cause | not sent | `retryable` of the final error | retried | error class | the text contains |
|---|---|---|---|---|---|---|
| `refused` | nothing listens on the port | yes | yes | yes | unavailable | `host:port` once; `refused` |
| `closed-in-setup` | the connection ends during the TLS or native handshake | yes | yes | yes | unavailable | `host:port` once; the step (TLS handshake or handshake) |
| `setup-timeout` | the peer accepts and never answers the handshake | yes | yes | yes | unavailable | `host:port` once; `time` (timed out, timeout) |
| `reset-after-send` | the request is read, the connection is closed with no answer | no | reads and keyed writes: see 3 | reads, keyed writes | see 3 | `host:port` once |
| `timeout-after-send` | the request is read, no answer within the request timeout | no | as above | reads, keyed writes | see 3 | `host:port` once; `time` |
| `unknown-host` | the host name does not resolve | yes | yes | yes | unavailable | the host name |
| `untrusted-cert` | the certificate chain is not trusted | yes | **no** | **no** | unavailable | `host:port` once; `certificate`; `ca_file` (JavaScript, Java: `caFile`) |
| `wrong-name` | the certificate is for another name | yes | **no** | **no** | unavailable | `host:port` once; `certificate` |
| `missing-ca-file` | the CA file given does not exist | yes | **no** | **no** | configuration error | the path |
| `tls-to-plain` | TLS to a port that speaks plain text | yes | **no** | **no** | unavailable | `host:port` once; `TLS` |
| `plain-to-tls` | plain native protocol to a TLS port (the peer answers with a TLS alert) | yes | **no** | **no** | unavailable | `host:port` once; `TLS` |
| `refused-credential` | 401, or ERROR 401 to AUTH | yes | **no** | **no** | authentication | `401`; the server's detail |
| `503-retry-after` | 503, `retryable: true`, `Retry-After` | yes | yes | yes, after `Retry-After` | unavailable | the server's detail |
| `503-bare` | 503, `retryable: true`, no `Retry-After` | yes | yes | yes, after 1 s | unavailable | the server's detail |
| `503-final` | 503, `retryable: false` | yes | **no** | **no** | unavailable | the server's detail |

* Every error is the library's own error class (`OliviaDbError`, `OliviaDbException`, `Error`),
  never the transport library's, with the underlying error as its cause, and its text is never
  empty after the last colon.
* A configuration error is raised before any use of the network where the library can
  (the HTTP builder), otherwise at the first connect. It is never a retryable `unavailable`.
  Java: `UncheckedIOException`; Rust: `Error::Config`; Python: `OSError`; JavaScript: `Error`
  with the file system's code.
* An HTTP library that does not say whether a connection ended during its TLS handshake
  (`http_may_not_tell`; the Rust HTTP client) must not claim "not sent": it treats the failure as
  `reset-after-send`. A plain write then raises **outcome unknown** and is not repeated; a read
  and a keyed write are sent again; only the handshake step is missing from the text. The fixture
  demands this of the plain write (`if_it_cannot_tell`).
* `plain-to-tls` over HTTP cannot be told from `reset-after-send` by every HTTP library; the
  row binds the native protocol only.

### 2.1 Two addresses, and why the rule is not "never ask the second"

The first version of the table read: "a row that is not retried fails without asking the second
address". It now reads: a request **the server answered** with a final error (and a plain write
that was sent) is never sent to another address; a final failure **of the connection or its
handshake** (certificate, name, TLS or plain mismatch, refused credential at the handshake) may
be tried once on each other address, without waiting, and is then final.

The reason: the two nodes of a pair have their own certificates and settings. While one is being
rotated or is misconfigured, the other serves; the request was not carried out, so asking it is
safe, and refusing to ask would turn one bad node into an outage. What must not happen is a loop:
no pause, no second round, and the error stays not `retryable`.

## 3. A request that was written and got no answer

| request | what the retrying client does | what it raises when it gives up |
|---|---|---|
| read | sends it again | unavailable, `retryable` yes |
| keyed write | sends it again | outcome unknown |
| plain write | nothing | outcome unknown, at once; no other node is asked |

Once one copy of a keyed write was sent and got no answer, a later copy that does not connect or
is refused (401, 429, 503, `retryable` or not) says nothing about the first: whatever ends the
retries so, the client raises **outcome unknown**.

## 4. Change streams

* Opening a stream, the first time and again, is a read: the rows of section 2 apply to it, with
  the retrying and the move to another node.
* A stream that was open and ends with a retryable error (`shutting-down`, a dropped
  connection) either resumes by itself from the last position, or raises that error with
  `retryable` yes so that opening again, which is retried, resumes.
* After an error that is not retryable the stream is over: further iteration yields nothing and
  opens no connection.
