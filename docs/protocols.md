<!-- SPDX-License-Identifier: Apache-2.0 -->
# Protocols

Every feature, with its switches, is toured in [Features](features.md).

One server, several ways in. Every one of them runs under the caller's access profile: the
same grants, field masks, row rules and transaction scope, whichever protocol carries the
call.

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
JSON answer). The change stream as binary records. Agent memory and state stay on HTTP.
Clients: Rust, Java, Node.js, Python.

**MCP** ([MCP server](mcp.md)). The Model Context Protocol for AI agents, over HTTP
(`POST /mcp`) or stdio (`oliviadb-mcp`): memory tools (remember, recall, facts, watches) and
read access to operational data through agent views with their masks and row rules (the sources of systems of record are in OliviaDB Enterprise).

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
| Data | aggregates, DL/I views | memory, operational views | DL/I databases | DL/I databases | aggregates; data a DBD/PSB describes | aggregates, memory, state, DL/I views | aggregates |
| Reads | binary rows, decoded per field | JSON tool results | the program's I/O area | the program's I/O area | text rows | JSON documents | hashes |
| Writes | yes (JSON acknowledgements) | memory only | yes | yes | no by default; data described by a DBD/PSB as DL/I calls with `"writes": true` ([writes as DL/I calls](sql.md#writes-as-dli-calls)) | yes | yes |
| Transactions | as `POST /v1/txn`: the records the profile's `txn scope` admits | per tool call | sync points (CHKP, end of program) | sync points, program isolation | read only; with writes on, a statement or `BEGIN` ... `COMMIT` as one unit of work | `POST /v1/txn`, the records the profile's `txn scope` admits | `MULTI`/`EXEC`, `WATCH` |
| Streaming | change stream (binary), results over several frames | watches | – | – | – | change stream (batches, SSE) | – |
| Typing | the schema's types in descriptors | JSON | the segment layouts | the segment layouts | SQL column types | JSON per the schema; typed clients generated | strings |
| Latency | lowest over the network: no per-request connection, no JSON on reads ([against PostgreSQL](performance.md)) | one HTTP exchange | a function call | one round trip per call | as PostgreSQL clients | one HTTP exchange per call; JSON encoding on both sides | one round trip |
| Port (default) | 7655 | 8443 (`/mcp`) | – | 7655 or a Unix socket | 5432 | 8443 (image) | configured (`resp_listen`) |

## What to use

* **A service in Rust, Java, TypeScript (Node.js) or Python**: the native protocol through the
  official client and its typed code, the recommended default. It is the fastest way to read
  whole aggregates, and the clients decode rows lazily.
* **AI agents**: MCP, under an agent profile with masks and row rules; agent memory and agent
  state go through it. For data agents write, give them a service of yours on the native
  protocol with a narrow profile.
* **Existing IMS programs**: DL/I. In process for batch jobs that own their databases; through
  the server as soon as several programs, or programs and network clients, share them.
* **Reports and BI**: the SQL projection (on the standby of an HA pair); on data described by a
  DBD/PSB, SQL writes as DL/I calls for test data, small corrections and migration checks.
* **Another language, a script, a browser, a serverless function**: HTTP and JSON.
* **Feeding other systems** (search, warehouse, caches): the change stream, over the native
  protocol or HTTP (SSE), resumed from its position.
* **An application already written for Redis, or an agent framework written against Mem0**:
  the Redis facade or the Mem0-compatible routes, as a step towards the native protocol or MCP.
