<!-- SPDX-License-Identifier: Apache-2.0 -->
# Protocols

Every feature, with its switches, is toured in [Features](features.md).

One server, several ways in. Every one of them runs under the caller's access profile: the
same grants, field masks, row rules and transaction scope, whichever protocol carries the
call.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, choose the protocol for my application. Show me how
    to enable it and give the application only the rights it needs.
    ```

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/protocols.svg"

<figcaption>Applications, COBOL programs, AI agents and SQL tools reach one oliviadb-server, each through its protocol</figcaption>
</figure>

## The protocols

The two primary protocols, recommended by default: the **native protocol** for services
(through the typed clients) and **MCP** for AI agents (agent memory and state through it). Then
**DL/I** for programs written for IMS, then **SQL** and the **HTTP API**, then the facades
(Redis protocol, Mem0-compatible routes).

**The native protocol** ([specification](spec/native-protocol.md)). Length-prefixed binary
frames on one long-lived TLS connection (or a Unix socket), many requests in flight at once.
Reads come back as **rows**: each node's stored key and value bytes, described once per
connection by a type descriptor, decoded only when a field is read; the server does no JSON
and no field decoding on the way out. Writes and transactions are the HTTP routes' (their
JSON answer). The change stream is binary. Layouts and operator operations use JSON on
the same native connection (see below). For ordinary agent memory and state, use MCP or
HTTP. Clients: Rust, Java, Node.js, Python.

**MCP** ([MCP server](mcp.md)). The Model Context Protocol for AI agents, over HTTP
(`POST /mcp`) or stdio (`oliviadb-mcp`): memory and state tools; on the server, tools
to read, look up, search and transact on aggregates and to read DL/I views. The caller's
access profile or view PSB controls the data tools. Set `mcp_data: false` to leave only
memory and state in MCP sessions. Operational sources through agent views are an
Enterprise feature.

**DL/I** ([DL/I quick start](dli-quickstart.md)). `CBLTDLI` and its siblings, for COBOL,
PL/I-style, C, Rust, Java and Python programs written for IMS. **In process**:
`liboliviadb_dli` opens the store itself, the fastest path, one process per store. **Through
the server**: the same library in client mode sends each call over the native protocol, so
many programs share the databases with program isolation and the server's view
([DL/I programs](network-api.md#dli-programs)).

**PostgreSQL wire protocol** ([SQL projection](sql.md)). The store's data as SQL tables, read only by
default, for psql, JDBC, ODBC and BI tools: data an OliviaDB schema describes, and data a DBD/PSB
describes beside the DL/I programs that use it, through the `sql` section of `oliviadb-server`;
a store no server holds through `oliviadb-sql-server` (on the standby of a pair, so reports do
not load the primary).

**HTTP and JSON** ([network API](network-api.md), [by example](http-examples.md)). Every
feature: aggregates (reads, listings, lookups, search, writes, transactions), the change
stream (JSON batches or server-sent events), agent memory and state, DL/I views, operator
reports. Any language with an HTTP client; an OpenAPI document at `/v1/openapi.json`.
TLS 1.3; API keys or JWTs.

**Redis protocol** ([facades](facades.md)). RESP2/RESP3 over native aggregates: a key is a
node's path, a node a hash, `MULTI`/`EXEC` a transaction. For applications that already
speak Redis.

**Mem0-compatible routes** ([network API](network-api.md#mem0-compatible-api)). The agent memory behind the routes of the
Mem0 platform API, for agent frameworks already written against it; new agents use MCP.

## Side by side

|  | Native protocol | MCP | DL/I in process | DL/I through the server | PostgreSQL wire | HTTP / JSON | Redis protocol |
|---|---|---|---|---|---|---|---|
| For | services in Rust, Java, Node.js, Python | AI agents | IMS batch programs | IMS programs sharing databases, online | reports, BI, ad-hoc SQL | any application, scripts, other languages | Redis clients |
| Data | aggregates, DL/I views, layout registries, operator reports | memory, state, aggregates, DL/I views, operational views | DL/I databases | DL/I databases | aggregates; data a DBD/PSB describes | aggregates, memory, state, DL/I views | aggregates |
| Reads | binary rows, decoded per field; JSON layouts and operator reports | JSON tool results | the program's I/O area | the program's I/O area | text rows | JSON documents | hashes |
| Writes | yes (JSON acknowledgements) | memory, state, aggregates via `aggregate_txn` | yes | yes | no by default; data described by a DBD/PSB as DL/I calls with `"writes": true` ([writes as DL/I calls](sql.md#writes-as-dli-calls)) | yes | yes |
| Transactions | as `POST /v1/txn`: the records the profile's `txn scope` admits | `aggregate_txn` within the profile's `txn scope`; one transaction per call | sync points (CHKP, end of program) | sync points, program isolation | read only; with writes on, a statement or `BEGIN` ... `COMMIT` as one unit of work | `POST /v1/txn`, the records the profile's `txn scope` admits | `MULTI`/`EXEC`, `WATCH` |
| Streaming | change stream (binary), row results over several frames | watch resources and stdio subscriptions; HTTP watch events via SSE, no MCP change stream | – | – | – | change stream (batches, SSE) | – |
| Typing | the schema's types in descriptors | JSON | the segment layouts | the segment layouts | SQL column types | JSON per the schema; typed clients generated | strings |
| Latency | no per-request connection, no JSON on reads; the highest throughput of the network protocols on a get and a page ([evidence](performance.md#every-protocol-of-one-server)) | one HTTP exchange | a function call | one round trip per call | as PostgreSQL clients | one HTTP exchange per call; JSON encoding on both sides | one round trip |
| Port (default) | 7655 | 8443 (`/mcp`) | – | 7655 or a Unix socket | 5432 | 8443 (image) | configured (`resp_listen`) |

## Per-frame network overhead of the native protocol

What was checked for the native protocol (issue 203), what each check found, and the test that
keeps it so. Nothing here is a speed claim: the checks are of what reaches the network, counted.

| Check | Result | Kept by |
|---|---|---|
| `TCP_NODELAY` on the server's accepted native connections, plain and TLS | set on every accepted TCP socket before TLS starts (`wire.rs`, `serve`). Unix sockets have no Nagle algorithm | the HTTP listener's own test (`http_nodelay.rs`) counts its accepted sockets; the native listener is read in code, not counted: open |
| `TCP_NODELAY` on the clients in this repository | set in the DL/I library's remote client (`oliviadb-dli-ffi`, `remote.rs`), the command-line client (`oliviadb-ops`, `client.rs`) and the benchmark clients. The Python client sets it on plain and TLS sockets (`native.py`, `connect_tcp`, `connect_tls`), the Java client on plain and TLS sockets (`NativeClient.java`, `connect`); a Unix socket has no Nagle algorithm | code reading, below | code reading |
| A frame is encoded into one buffer | the server's `encode` and the DL/I library's `send` build header and body in one `Vec`, so no writer can send them apart | `wire.rs` test `frames_queued_together_are_one_transport_write_and_one_tls_record` |
| Frames queued together are one write | the connection has one writer. What a task answers and what the streams answer are moved into one outbox and written with one `write` of everything queued (up to 64 KiB gathered from the stream queue), then one flush; no `writev` is needed because the frames are already contiguous | the same test: three frames, one write to the transport |
| One TLS record per write | the TLS layer cuts plaintext into records of at most 16 KiB (RFC 8446, section 5.1): the three frames above are one record, a 40 KB frame is three | the same test parses the records the transport received |
| Nagle and delayed-ACK stalls under pipelining | none by construction on the server (no small write follows an unacknowledged one: the writer sends everything queued at once with `TCP_NODELAY` set). 300 pipelined requests are answered in order | `pipelined_requests_are_answered_in_order`; a stall is a time and is not asserted |

The Python and Java clients (other repositories, read in code, not counted by a test):

| Check | Python (`oliviadb/native.py`) | Java (`NativeClient.java`) |
|---|---|---|
| `TCP_NODELAY` | on the TCP socket after `create_connection`; on the TLS socket after the handshake (the handshake's own flights go with Nagle on: one message each way at a time, so nothing waits) | `setTcpNoDelay(true)` on the socket, and on the plain socket before the TLS layer wraps it |
| One buffer per frame | `_frame` is `struct.pack(header) + body`, one `sendall` per frame; HELLO and AUTH are two frames in one `sendall` | `frame(...)` builds one array, one `write` and one `flush` per frame; HELLO and AUTH go in one array |
| Writes per frame | one | one |
| TLS records | one `sendall` is cut by the TLS library into records of at most 16 KiB; a small frame is one record | the same, by the JDK's TLS layer |

Neither client splits a frame, writes a header apart from its body, or flushes twice. Nothing in
them needed a change; a test that counts their writes would need a socket stand-in in each
repository, and is open. The DL/I bindings of both languages load the library of this repository
(ctypes, JNI), so they send what the library sends, compact frames included.

What the audit did not find: a frame split over two writes, a write per frame of a batch, a second
record for a header. What it could not check: the kernel's own behaviour on a loaded network, which no test here counts.

## Bytes of a DL/I call on the native protocol

A DL/I call of section 3.2 of the DL/I programs specification carries the PCB's mask, the I/O area
and every SSA whole, and its answer the mask and the I/O area whole, though from one call to the
next a program changes a few bytes of them (issue 202). The compact frames (`dli_compact`, section
3.9) send the bytes that differ from what both ends held after the program's last call on the PCB.
The library asks for them on a connection to another host, and not over a Unix socket or to a loopback address, where bytes cost
nothing (`OLIVIADB_DLI_COMPACT=0` or `1`, or the connect option `compact`, decides);
a server that does not offer them, and a client that does not ask, use the old frames, so old and
new ends interoperate. Counted:

| What | Frames of 3.2 | Compact |
|---|---|---|
| a `GU` repeated on a small test database (mask 42 bytes), request body | 106 bytes | 14 bytes |
| the same, answer body | 70 bytes | 11 bytes |
| the library's `read_ahead.c` walk (45 requests, all kinds of call): request bytes at the server | 2648 | 1519 |
| the same: answer bytes at the server | 5435 | 3333 |

(`compact_call_frames_carry_the_difference_from_the_last_call` in the server's `dli_programs.rs` and
`compact_frames_send_fewer_bytes_for_the_same_run` in the library's `c_abi_client.rs`; the second
counts at the server, `srvcount::DLI_BYTES_IN` and `DLI_BYTES_OUT`, and fails on the old encoding.)
The saving grows with the PCB mask and the I/O area: a database PCB with a long key feedback area
is a few hundred bytes per call in the old frames. The Python and Java DL/I bindings use the
library, so they send compact frames with the library of this version and need no change.

Cost of the compact frames, counted as instructions retired (macOS `proc_pid_rusage` for the server,
`time -l` for the bench, which do not depend on the load of the host) per `GU` by key: one caller, Unix
socket, 5,000 DL/I customers (`oliviadb-bench run --target olivia-dli --workload get`, the difference
between a 2 s and an 8 s run over the difference of their calls). Thousands of instructions per call,
the range of three rounds in which the versions alternated (`OLIVIADB_DLI_COMPACT=1` forces the
frames in the bench):

| | server | client |
|---|---|---|
| 0.5.5 | 60.8 to 62.0 | 38.6 to 41.2 |
| this version, default (no compact frames over a Unix socket) | 60.0 to 61.6 | 40.1 to 41.9 |
| this version, `OLIVIADB_DLI_COMPACT=1` (what 0.6.0 did by default) | 74.4 to 78.5 | 51.8 to 54.8 |

The codec itself, in isolation (`cargo build --release -p oliviadb-engine-dli --example codec_bench`, then
`/usr/bin/time -l` on it: instructions retired for 200,000 repetitions of one GU's work, the client
encoding the call, the server decoding it and encoding the answer, the client decoding it; three
runs, no spread beyond 0.2 %): 32,500 instructions per GU before and 23,200 after the codec compares
eight bytes at a time, builds a field once and no longer copies the call for the client.

An earlier session on a busier host, with 0.6.0 itself: server 63 to 69, client 52 to 58 against 56 and
42 to 43 for 0.5.5 (the absolute figures move with the length of the runs, the ratios do not).

## Native layouts and operator routes

Enable `native_listen` (TCP) or `native_socket` (Unix socket) in the server configuration.
The routes below use the version 1 REQUEST envelope from the
[native protocol specification](spec/native-protocol.md#4-requests-the-http-routes-one-to-one).
They take no query parameters. Use an empty body for reads and the same JSON request
body as HTTP for POSTs. Success returns a single JSON frame; refusals return ERROR
with the same problem document as HTTP.

| Route byte | REQUEST path | HTTP twin | Required scope |
|---|---|---|---|
| `0x0A LAYOUT_GET` | layout id | `GET /v1/layouts/{id}` | `read` with an access profile |
| `0x0B ADMIN_LAYOUTS` | empty to list; layout id for detail | `GET /v1/admin/layouts` or `GET /v1/admin/layouts/{id}` | `admin` |
| `0x0C AGG_ERASE_SUBJECT` | empty | `POST /v1/admin/aggregates/erase` (202 and a `request_state` until another admin principal confirms; then repeat with it) | `admin` |
| `0x0D ADMIN_STATS` | empty | `GET /v1/admin/stats` | `admin` |
| `0x0E ADMIN_CHECK` | empty | `GET /v1/admin/check` | `admin` |
| `0x0F MEMORY_INDEX_PURGE` | empty | `POST /v1/admin/memory/index/purge` | `admin` |
| `0x11 SWARM` | `claim`, `heartbeat` or `release` | `POST /v1/swarm/{action}` (task claims, [agent memory](agent-memory.md#task-claims)) | `write` |

The operator routes use the same audit log and authorization as HTTP. Layout
administration is read-only. Aggregate erasure and index purge run immediately, as on
HTTP; they are not the separate [memory subject erasure](agent-memory.md) that requires
confirmation by a second administrator. See [layouts](layouts.md) and the
[network API](network-api.md) for request and response fields. A layout list, source text
or report that exceeds `native_limits.max_frame` returns 413; use a larger frame limit
or read it over HTTP.

## What to use

* **A service in Rust, Java, TypeScript (Node.js) or Python**: the native protocol through the
  official client and its typed code, the recommended default. In the [measurements](performance.md)
  it read whole aggregates at 3.2 times HTTP's rate and 1.78 times PostgreSQL's, and the
  clients decode rows lazily.
  **One exception: a high-availability pair.** A node of a pair (`--serve`) serves the HTTP API
  and does not open the native listener, so a service that must fail over between two nodes
  uses the same typed client over **HTTP**, with both nodes' URLs
  ([High availability](ha.md#the-native-protocol-and-a-pair)). The typed code and the API
  are the same; only the transport differs. For one `oliviadb-server`, use the native protocol.
* **AI agents**: MCP, under an agent profile with masks and row rules; agent memory and agent
  state go through it. Give an agent a narrow profile for any writes through
  `aggregate_txn`.
* **Existing IMS programs**: DL/I. In process for batch jobs that own their databases; through
  the server as soon as several programs, or programs and network clients, share them.
* **Reports and BI**: the SQL projection (on the standby of an HA pair); on data described by a
  DBD/PSB, SQL writes as DL/I calls for test data, small corrections and migration checks.
* **Another language, a script, a browser, a serverless function**: HTTP and JSON.
* **Feeding other systems** (search, warehouse, caches): the change stream, over the native
  protocol or HTTP (SSE), resumed from its position.
* **An application already written for Redis, or an agent framework written against Mem0**:
  the Redis facade or the Mem0-compatible routes, as a step towards the native protocol or MCP.
