<!-- SPDX-License-Identifier: Apache-2.0 -->
# Network API

The network API is OliviaDB's HTTPS interface: one address that takes everything an application
does with OliviaDB, as JSON. Your records (the aggregates of your schema), agent memory and agent
state, the change stream, read access to DL/I databases and the operator's reports are all
routes under `/v1/`.

It is not the first way in. Services use the **native client** of their language (typed code
over the binary protocol, [typed clients](typed-clients.md)); AI agents use the **MCP server**
([MCP](mcp.md)); DL/I programs keep their calls ([DL/I](dli-quickstart.md)). The
[protocols](protocols.md) page compares them all. Use the network API when:

* your language has an HTTP client and no OliviaDB library, or you want no library at all
  (a shell script, a serverless function, a browser behind your own backend);
* you work with agent memory or agent state, which only the network API serves;
* you want to try a call by hand with `curl` before writing code.

For reads and writes of records from a service, the native protocol is the recommended way and
faster ([client libraries](sdks.md#which-client)); it serves the same records under the same
rules.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/network-api.svg"

<figcaption>An application sends HTTPS requests with its API key; every route family reaches the same store under the key's access profile, and answers come back as JSON</figcaption>
</figure>

## How it works

1. Your application opens an HTTPS connection to the server (`oliviadb-server`; in the
   container image, port 8443).
2. Each request carries a credential: an API key in the header `Authorization: Token <key>`,
   or an OAuth access token as `Authorization: Bearer <token>` (see
   [Authentication](#authentication)). The key names who is calling (a tenant and a principal)
   and what it may do (its profiles).
3. The server checks the request against the caller's access profile: which records it may
   read or change, which fields it sees, how many rows a listing may return.
4. The answer is JSON. An error is JSON too (`application/problem+json`), with an HTTP status
   and a `retryable` member that says whether sending the same request again is safe.

## Your first request

You need a running server and an API key. With the container image of
[Get started](run.md) both are there: the server listens on `https://localhost:8443`, and the
key is in the container (`docker exec oliviadb cat /data/api-key`). Set two variables, and let
`curl` trust the image's self-signed certificate:

```sh
export OLIVIADB_URL=https://localhost:8443
export OLIVIADB_KEY=$(docker exec oliviadb cat /data/api-key)
docker cp oliviadb:/data/tls/server.pem oliviadb-ca.pem
export CURL_CA_BUNDLE=$PWD/oliviadb-ca.pem
```

The requests below use the `Shelf` aggregate of [the HTTP examples' schema](http-examples.md#the-schema)
(a shelf with its books); with the image's demo schema, use one of its aggregates instead.
They ask whether the server is up, create one shelf, and read it back:

<!-- test: http/00-first-request.sh -->
```sh
curl -fsS -w '\n' "$OLIVIADB_URL/healthz"
curl -fsS -w '\n' -X POST "$OLIVIADB_URL/v1/aggregates/Shelf/first" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' \
  -d '{"fields": {"label": "My first shelf", "count": 0}}'
curl -fsS -w '\n' "$OLIVIADB_URL/v1/aggregates/Shelf/first" -H "Authorization: Token $OLIVIADB_KEY"
```

It prints three answers (your versions and layout id differ):

```json
{"status":"ok"}
{"path":"Shelf/first","version":"117731298176532480"}
{"fields":{"count":0,"label":"My first shelf"},"key":{"id":"first"},"layout":"sha256:f4ed0c00...","path":"Shelf/first","type":"Shelf","version":"117731298176532480"}
```

* `/healthz` needs no key: it answers as soon as the server is up.
* In `/v1/aggregates/Shelf/first`, `Shelf` is the aggregate type of the schema and `first` the
  record's key. A child is addressed below its parent: `Shelf/first/Book/9780000000017`.
* `POST` creates the record (201; 409 when it exists), `GET` reads it, `PATCH` changes fields,
  `DELETE` removes it with everything below it.
* The answer names the record (`path`, `key`), its `fields`, the `layout` the fields were
  decoded with, and the `version` it was read at (a transaction time; pass it as `?as_of=` to
  read the record as it was then).
* `curl -f` turns an HTTP error into a non-zero exit code; leave it out to see the error's JSON.

### Read, look up, search and follow changes

With the same schema and variables, make a single transaction on the shelf above.
Then read the new book three ways: directly by path, by its indexed ISBN, and by
a text query. The change feed shows how the book was added. These examples run in
order; the change request needs the schema's `watch Shelf/**` grant.

<!-- test: http/00a-network-txn.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/txn" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"ops":[{"op":"update","path":"Shelf/first","fields":{"count":1}},
              {"op":"insert","path":"Shelf/first/Book/9780000000093","fields":{"title":"Field guide","price":"8.50"}}]}' \
  | python3 -c 'import json,sys; assert len(json.load(sys.stdin)["results"]) == 2'
```

<!-- test: http/00b-network-read.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/aggregates/Shelf/first/Book/9780000000093" \
  -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["title"] == "Field guide"'
```

<!-- test: http/00c-network-lookup.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/lookup/book_by_isbn?key=9780000000093" \
  -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["results"][0]["record"] == "Shelf/first"'
```

<!-- test: http/00d-network-search.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/search/Shelf" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"query":"Field guide","budget":500}' \
  | python3 -c 'import json,sys; assert any(r["path"] == "Shelf/first/Book/9780000000093" for r in json.load(sys.stdin)["results"])'
```

<!-- test: http/00e-network-changes.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/changes?path=Shelf/first/Book&from=start&limit=10" \
  -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; r = json.load(sys.stdin); assert r["position"]; assert any(c["op"] == "insert" and c["path"] == "Shelf/first/Book/9780000000093" for c in r["changes"])'
```

Pass the returned position as `from` on the next batch. More requests, each
one run in CI: [HTTP API by example](http-examples.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a small HTTP client for our service that reads
    OLIVIADB_URL and OLIVIADB_KEY, creates and reads a Shelf record over the network API,
    retries 429 and 503 answers after their Retry-After, and treats 504 as "outcome unknown"
    (read before writing again). Test it against a local oliviadb-server.
    ```

## Turn it on, change it, turn it off

The network API is `oliviadb-server`'s HTTPS listener; the server always has it.

| What | How |
|---|---|
| Address | `"listen": "0.0.0.0:8443"` in the server's configuration file (`oliviadb-server --config FILE`); the image listens on 8443 |
| TLS | `"tls": {"cert": "server.pem", "key": "server.key"}`; without it the server answers plain HTTP only on a loopback address (`127.0.0.1`) and refuses to start on any other |
| Who may call | `"api_keys"` (each stored as the SHA-256 of the key: `oliviadb-server --hash-key`), `"jwt"` for OAuth tokens; the image makes one key in `/data/api-key` and, with `OLIVIADB_ADMIN_KEY=1`, an operator key |
| What each caller may do | the access profiles of `"schema"` (a `.olv` file); see [Access profiles](#access-profiles) |
| Limits | `"http_limits"` (connections, request rate, work at a time): [limits](limits.md) |
| The data over MCP | on: `POST /mcp` offers the data tools (`aggregate_read`, `dli_read`, ...) under the same profiles; `"mcp_data": false` turns them off ([MCP server](mcp.md#data-of-the-server)) |
| Other front ends on the same server | `"native_listen"` (the native protocol), `"resp_listen"` (the [Redis facade](facades.md)); each is off unless configured |
| Off | not available: to keep clients away, do not publish the port (`docker run` without `-p 8443:8443`) or listen on `127.0.0.1` |

## Reference

The server is the binary `oliviadb-server --config FILE` (crate `open/crates/oliviadb-server`).
The enterprise binary `oliviadb-agent-server` (crate
`oliviadb-enterprise/crates/oliviadb-agent-server`) adds the replica's databases as layer-1 data
under agent PSBs. Contract: [`spec/oliviadb-api.openapi.json`](spec/oliviadb-api.openapi.json)
(OpenAPI 3.1, Apache-2.0), generated from the MCP tool catalogue, so request bodies are exactly
the MCP tools' arguments and responses their structured results (a test fails when the file is
stale).

### One implementation, two transports

Each request is authenticated, becomes a session of the caller's identity over the
process's shared core (`oliviadb_mcp::Core`: memory, the handle sealing key, watches, packs,
confirmation nonces) and calls the same tool code as `tools/call`
(`oliviadb_mcp::Server::call_tool`). Policies, masks, sealed handles (bound to the principal),
the injection guard and the erasure step-up are the MCP server's. A `Provider` decides
what a session sees besides memory: `oliviadb-agent-server` attaches the agent view of the
principal's agent PSB with the caller's user attributes (views cached per principal and
attributes).

## Routes

| route | tool / meaning | profile (scope) |
|---|---|---|
| `POST /v1/memory/remember` | `memory_remember` (`Idempotency-Key` = step id when the body has none) | memory |
| `POST /v1/memory/recall` | `memory_recall` (`valid_at`, `known_at`, `min_ts`) | read |
| `POST /v1/memory/expand` | `memory_expand` | read |
| `POST /v1/memory/feedback` | `memory_feedback` | memory |
| `POST /v1/memory/facts`, `/facts/retract`, `/attributes` | `memory_assert`, `memory_retract`, `memory_attribute` | memory |
| `POST /v1/memory/consolidate` | `memory_consolidate` | admin |
| `POST /v1/admin/subjects/export`, `/erase` | export; erase: 202 with the confirmation URL and `request_state`, repeated after approval (`purge`: the recall index's purge after it) | admin |
| `GET`, `POST /v1/admin/confirmations/{nonce}` | the confirmation URL of an erasure (`<public_url>/v1/admin/confirmations/<nonce>`, `public_url` in the configuration, default the listen address): GET shows the waiting request, POST confirms it; another principal than the one that asked (403 for that one), 404 when unknown, expired or used | admin |
| `POST /v1/admin/memory/index/purge` | `memory_index_purge`: flush and full compaction of the memory trees (spec `memory-index.md`, "Erasure") | admin |
| `POST /v1/state/put`, `/update`, `/append`, `/delete`, `/get`, `/list`, `/namespaces`, `/search` | [agent state](agent-memory.md#agent-state): namespaced JSON documents (`state_*` tools); a tenant-visible item is read under each caller's masks; only its creator deletes it, and only its creator changes it unless it is `"shared": true` and the change is conditional on its version (403 `forbidden` otherwise) | memory (writes) / read |
| `GET /v1/path?p=` | the path language (memory and layer 1, `?as_of=`, pages) | read |
| `GET /v1/data/catalog`, `POST /v1/data/recall` | layer-1 catalog and search | read |
| `POST /v1/watches`, `GET /v1/watches/{id}`, `GET /v1/watches/{id}/events` | watches; events as SSE (`id:` position, resume with `Last-Event-ID`) | memory / read |
| `GET /v1/changes?path=&from=&limit=` | the change stream (CDC) of layer 1, of native aggregates or of agent memory (`path=MEMORY`) under the paths: a JSON batch, or SSE with `Accept: text/event-stream` (`id:` position, resume with `Last-Event-ID`); see "Change stream" | read |
| `GET /v1/aggregates/<path>` | native aggregates: a node, a listing (`limit`, `after`, `prefix`), `?as_of=`, `?tree=true`; see "Native aggregates" | read |
| `POST`, `PATCH`, `DELETE /v1/aggregates/<path>`, `POST /v1/txn` | native aggregates: insert, update, delete, several writes as one transaction | memory |
| `GET /v1/lookup/<index>`, `POST /v1/search/<aggregate>` | native aggregates: entry through a declared index; ranked text within a token budget | read |
| `POST /v1/vector-search/<index>` | [native aggregates: nearest neighbors through a vector index](vector-search.md) | read |
| `GET /v1/layouts/<id>` | a layout of the registry by the id a node answer names: its numbered fields with their types (typed clients read older versions by it) | read |
| `POST /v1/admin/aggregates/erase` | native aggregates: erase a data subject (crypto-shredding); needs the confirmation of a second admin principal (202, then repeat with `request_state`) | admin |
| `GET /v1/dli/<path>` | DL/I databases, read only: a segment (`DBD/SEG/key/...`), `?tree=true`, a listing (`limit`, `after`); see "DL/I databases" | read |
| `POST /mcp` | MCP over HTTP (Streamable HTTP, revision 2026-07-28; `docs/mcp.md`) | as the tool called |
| `GET /v1/admin/stats`, `/v1/admin/check` | operator reports: the server's own storage (each tree of memory, agent state and native aggregates: counters, last version, write freeze; the storage check of `oliviadb check`, same JSON shape, code `storage`; `src/reports.rs`), or the provider's when it has them (`oliviadb-agent-server`: the replica's statistics and integrity check) | admin |
| `GET /console` | the read-only web console's page and script (no data; `docs/docker.md`) | unauthenticated |
| `GET /metrics` | request counters by route and status, requests in flight (Prometheus text format) | admin |
| `GET /healthz`, `/readyz`, `/v1/openapi.json` | unauthenticated | – |

Integers above 2^53 - 1 (transaction times such as `wts`, fact ids, cursors) are sent as
decimal strings in results: a client whose numbers are doubles (JavaScript) would round
them, and a rounded `min_ts` names another time. Arguments that take such a value
(`min_ts`, `known_at`, `valid_at`, `fact_id`, `expected_version`) accept a number or the
string; the schema types them `["integer", "string"]`. The clients pass them through: the
TypeScript client's `U64` (number, string or bigint, a bigint sent as a string; `u64()`
gives the exact bigint), Python's `int(x)`, Java's `JsonNode.asLong()`.

High availability (`docs/ha-internals.md`, "Network API on the nodes"): each node of an HA pair
listens; only the primary serves, the other answers 503 (retryable, naming the primary).
The clients take every node's URL (`OliviaDbClient(["https://a:8443", "https://b:8443"], ...)`,
`baseUrl: [..]`, `OliviaDbClient.builder(List.of(..))`) and follow the primary by themselves.

Errors: `application/problem+json` (RFC 9457) with `retryable`; 401 unauthenticated, 403
tool not granted or confirmation missing, 404 not found or not visible (the same), 409
version conflict, 412 not yet visible, 413 body over 1 MiB, 422 invalid, 429 over the
quota or the request rate (`rate-limited`: by default 1 000 requests a second from one
address and 500 of one caller, `http_limits` in `spec/server-limits.md` 8), 503 unavailable
(or `busy`: more requests in work than `http_limits.max_blocking`), 504 outcome unknown. Data responses carry `Cache-Control: private,
no-store`.

A problem names what `detail` says in words also as members of the document (RFC 9457,
section 3.2), so that a client need not parse the text: `index` and `existing` on a 409 from
a unique index (the index and the path of the node that has the key: `{"index":
"entry_by_ref", "existing": "Account/A-1/Entry/5"}`), `grant` and `limit` on the 403 of a
listing over its grant's limit (`{"grant": "range Account/{n}/Entry", "limit": 100}`),
`field` and `target` on the 422 of a reference to a node that does not exist (`{"field":
"customer", "target": "Customer/NOPE"}`), and `path`, `field`, `op` and `expected` on the 412
of a failed `check` (below). The standard members keep their meaning; a member a problem does
not have is absent. The same document is the body of the native protocol's ERROR and of a
tool call's error. Test: `open/crates/oliviadb-server/tests/native_problems.rs`.

`retryable: true` (with `Retry-After`) means sending the same request again, here after
`Retry-After` or to the node the answer names, cannot apply it twice: on 429 and 503 the
request was **not done**. Every other answer is not retryable, except the one below for
REMEMBER. In particular a write the
node has committed but could not confirm (its standby did not acknowledge it within
`t_sync`, the node lost the primary role before the standby did, or its own log sync
failed after the commit) is answered **504** with type `.../problems/outcome-unknown`,
`retryable: false` and `version`, the version the write is in on that node (a number, or a
decimal string above 2^53 - 1). Whether the write survives a failover is not known yet:
the client reads before it decides (the write is visible once the standby holds it; after
a failover it is there or not). Sending it again blindly can apply it twice: an insert
sent again conflicts (409), an increment would count twice. The clients (below) retry
only what is `retryable`, so they do not resend a 504 by themselves. The exception is
REMEMBER (`/v1/memory/remember`), idempotent per `step_id`: its 504 is `retryable: true`,
since the same step sent again replays the first call's result (once its writes are
confirmed) instead of writing the episode twice.

## Authentication

* OAuth 2.1 bearer JWTs: RS256, PS256, ES256, EdDSA against the issuer's JWKS; `iss`,
  `aud` (this server's resource indicator, RFC 8707), `exp`, `nbf` (60 s leeway); `alg:
  none` and critical headers refused. Token exchange (RFC 8693): `act.sub` is the agent
  (principal), `sub` the user; configured claims become user attributes for row
  predicates; scopes `oliviadb.read`, `oliviadb.memory`, `oliviadb.admin` become profiles; tenant from a
  configured claim.
* API keys (development, Mem0-style clients): `Authorization: Bearer <key>` or `Token
  <key>`, configured as SHA-256 digests (`oliviadb-server --hash-key`) with a fixed identity,
  compared in constant time.
* TLS 1.3 only (rustls); plain HTTP is refused unless the listener is on loopback.
* A credential that does not authenticate is answered (401) after a back-off per client
  address: 100 ms, doubling per further failure up to 5 s, forgotten after 10 minutes
  without one (shared with the native protocol's listener).
* Audit: one JSON line per request (identity, user, method, route, status,
  `traceparent`, which is echoed).

## Change stream (CDC)

`GET /v1/changes` streams the changes of operational data (layer 1) under one or more
paths (`path=` repeated; paths of the path language, as for watches), after `from`
(`start`, `now` (the default), or a record's `position`). Each record is one change the
source applied, as the caller sees it. **`limit`** is the size of one batch: 1 to 1000, default
100. A value outside that range, or not a number, is refused with 422 naming the maximum; a
batch is never silently cut below what was asked. A batch shorter than `limit` means the
stream is caught up; a full one means ask again from its `position`.

```json
{"key": "5da67ffa22c5b6d5771cbcc2b3bbca59", "position": "cdc_...", "collection": "CUSTDB",
 "path": "CUSTDB/CUST=C001", "type": "CUST", "op": "replace", "version": 4711,
 "source_time": 13, "before": {"CNO": "C001", "BAL": "12550"},
 "after": {"CNO": "C001", "BAL": "12345"}, "layout": "sha256:..."}
```

* **Decoded by the writer's layout.** `before` and `after` are the node's versions before
  and after the change, each decoded by the layout its writer recorded (or the default
  valid when it was written); `layout` is the registry id of the version shown last
  (`spec/schema.md` 4.3).
* **Masked per consumer.** The fields are rendered under the caller's agent policy (rows,
  masks, personal-data class) and, with access profiles, under its profile: every path
  needs a `watch` grant, and `except` takes fields out. A change the caller cannot see
  (another branch's record, only a masked or hidden field changed) is not reported.
  A twin without a unique key is reported at its listing path with
  `"occurrence_unknown": true` and no fields.
* **At least once, with an idempotency key.** `key` is the same for the same change on
  every copy of the source; a consumer stores `position` after it has processed a record
  and drops a record whose key it has seen. `position` is a source time and an ordinal
  among the changes of that source time, sealed with the installation's key: it means
  the same on the primary and on the standby (each applies the same IMS change stream),
  so a consumer resumes on the standby after a failover (SSE: reconnect with
  `Last-Event-ID`).
* **Delivery interval.** A change stream (SSE, and the native protocol's `/v1/changes`
  stream) looks for new changes every **250 ms** while it is open (one notifier per server,
  whatever the number of streams), so a change reaches an open stream between 0 and about
  250 ms after it commits (about 125 ms on average), plus the network; the first change of a
  stream that is idle takes the same. `"change_interval_ms"` in the configuration sets the
  interval: a whole number of milliseconds from **10** to **60000** (a value outside that, or
  not a whole number, stops the server at start); in the container image
  `OLIVIADB_CHANGE_INTERVAL_MS`. At 10 ms every open stream of native aggregates reads for its
  changes 100 times a second (for the agent memory's streams the server compares two
  counters first and wakes a stream only when one moved), which is why 10 ms is the bound; a
  plain `GET /v1/changes` batch is answered at once with what has committed. Test: `change_interval` in
  `open/crates/oliviadb-server/src/config.rs`, and the tests of `tests/http.rs` that run
  streams at 20 ms and 50 ms.
* **File sink.** `"cdc_sinks"` in the configuration (`{"tenant", "principal", "paths",
  "file", "from", "interval_ms"}`) appends records as JSON lines to `file` and keeps the
  position in `file.position`, written (synced, renamed) only after the lines are synced:
  after a crash the sink repeats at most the records it had not made durable, with the
  same keys.

* **Native aggregates.** Paths of `/v1/aggregates` (`*` for any key:
  `Customer/*/Account`) stream the changes of native aggregates (alone, not with layer-1
  paths): `{"key", "position", "collection", "path", "type", "node_key", "op", "version",
  "before", "after", "layout"}`, the fields typed as reads show them, each side decoded by
  its writer's layout, the change under the path and what is under it, under the
  caller's profile (a `watch` grant on every path; fields, rows and masks as for reads; a
  change only hidden fields made is not reported). Positions are
  `agg_<version>[_<ordinal>]` (after a whole commit, or after one of its records), the
  same on both copies of an HA pair (the journal record ships with the commit), and
  `key` is the same for the same change on both.
* **Agent memory.** `path=MEMORY` (alone) streams agent memory instead
  (`Memory::changes_as`): the claims and episodes each commit of the durable tree wrote,
  changed or deleted, as the caller's viewer and policy see them now: `{"key",
  "position", "kind": "claim"|"episode", "op": "insert"|"replace"|"delete", "id",
  "version", "attr", "text", "status", "valid_from", "valid_to"}`. A consumer keeps the
  latest record per `id`; a delete (an erasure: the subject's key is destroyed, nothing
  of the record can be shown) carries only the id. Positions are `mem_<version>`, the
  same on both HA copies (the journal record ships with the commit). Session and scratch
  records are not streamed; positions older than the kept history (`history_ms`,
  CONSOLIDATE) are refused. Memory is outside access profiles.

Tests: `open/crates/oliviadb-memory/tests/operational.rs` (`change_stream`), `open/crates/oliviadb-memory/tests/changes.rs`,
`open/crates/oliviadb-server/tests/native.rs` (`change_stream_decoded_by_layout_and_masked`),
`open/crates/oliviadb-server/tests/http.rs` (`memory_change_stream_over_http`),
`oliviadb-enterprise/crates/oliviadb-agent/tests/cdc.rs`, `oliviadb-enterprise/crates/oliviadb-agent-server/tests/cdc_http.rs`
(SSE and the file sink failing over to the standby).

## Native aggregates

With a schema (`"schema"` in the configuration), `oliviadb-server` and the nodes of a
high-availability pair (`oliviadb-ha-node --memory --serve`) serve the schema's aggregates
natively: the data lives in the server, written and read over this API, under the
callers' access profiles (`spec/schema.md` 6). Code: `open/crates/oliviadb-server/src/native.rs`.

* **Paths** alternate keys and types after the aggregate, as grants are written:
  `/v1/aggregates/Customer/C1/Account/A1`. A key of several parts is its parts separated by
  commas, each percent-encoded (`Txn/2026-01-02T03:04:05Z,1`); a path that ends with a key
  names one node, one that ends with the aggregate or a type lists nodes.
* **Twins.** A node type with duplicate keys or without a key (`ordered`) orders its
  twins by an ordinal (`spec/path-keys.md`): a path names a twin by `<key>~<ordinal in
  hexadecimal>` (its identity, as reads return it) or `<key>@<n>` (the n-th twin with that
  key now, from 0); an unkeyed type's level is `~<ordinal>` or `@<n>` alone. An insert of a
  path without `~` (or of a path ending with an unkeyed type) adds a twin: at the end
  (`"position": "last"`, the default), at the start (`"first"`), or `{"before": <level>}`
  / `{"after": <level>}` a named twin of the same key. A listing gives twins in key order,
  equal keys in ordinal order.
* **Reads.** `GET` a node: `{"path", "type", "key", "fields", "layout", "version"}`;
  `?tree=true` adds its subtree (`children` by type, each listing the profile must grant;
  at most 1000 nodes); `&each=N` (1 to 1000) keeps the first N children of every listing in
  the subtree, in key order (a customer with its accounts and each account's newest 100
  transactions is one request: `?tree=true&each=100`). A listing that `each` cut is not left
  to a guess: the node carries `"next": {"<listing path>": "<next>"}`, one member per cut
  listing (`"Customer/C9/Note": "~06"`), and no `next` member when nothing was cut. Each value
  is the `next` a plain listing of that type would give after the same last child: pass it as
  `after` to `GET <listing path>?limit=...` (and the tree's `version` as `as_of` where the
  profile allows it) to continue. It is the key's text as the listing prints it (twin types
  carry their position, `2~02`); pass it back unchanged (the form is the one `next` of a listing documents above). The
  native protocol's tree rows carry the same map in the last frame (`cuts`, `spec/native-protocol.md`
  section 6; `open/crates/oliviadb-server/tests/wire.rs`), and the typed clients of the
  other repositories expose it as the listing's page (`Page<Note>` with `next`, continued with
  `after` and the tree's version as `as_of`). A tree over 1000 nodes is still refused (422),
  not cut: read the growing child as a listing, or lower `each`. `GET` a listing: `{"nodes", "next", "version"}` in key order
  (descending key parts reversed), `limit` (1 to 1000, default 100, within the grant's
  limit), `after` (the `next` of the previous page, or the key of any node of the listing), `prefix` (the first key parts), `to`
  (through these first key parts: the listing ends before the first node whose first key
  parts sort after them in listing order, so `after` and `to` together read a key range, a
  week of transactions for instance). `?as_of=<version>` reads as of a version when the profile says `as_of allowed`.
  **`next` is the text of the last key shown**, in the form the path uses for that level
  (key parts separated by commas, percent-encoded; `~<ordinal>` for an ordered twin, such as
  `~04`; `<key>~<ordinal>` for a twin with a key), and `null` when the listing ended. It is a
  documented form, not an opaque cursor: `after` takes that text for **any** node of the
  listing, so a caller may build it from the key of a node it knows (`after=A-0041`) and
  continue from there. The text must name the level the listing is of: `after=06` on a type without a
  key is refused with 422 (`name a node by ~ordinal or @position`). Page with `after`
  and, to see one version of all pages, `as_of` the first page's `version`.
* **Values** are shown as `oliviadb_schema::codec` decodes them: strings without their padding,
  decimals as strings at their scale (`"100.50"`), dates `YYYY-MM-DD`, timestamps
  `YYYY-MM-DDTHH:MM:SS.ffffffZ`, bytes in hexadecimal, enum members by name, integers as
  numbers (beyond 2^53 - 1 as strings), versions likewise. Writes take the same forms
  (decimals also as JSON numbers, read without rounding; timestamps with an offset).
* **References.** A `ref` field holds its target's levels below where the reference
  starts (`ref Merchant`: the merchant's key; `ref ../Account`: the account's key under
  the same customer; levels separated by `/`, a twin by `~<ordinal>`), or `""` for none.
  A write checks that the target exists (422 otherwise) and stores the value in its
  canonical form. When a node goes (with its subtree), every node that refers to it is
  found through a reference index in the same transaction and its field's `on delete`
  rule applies: `restrict` (the default) refuses the delete (409, naming the referrer),
  `cascade` deletes the referrer with its subtree, `keep` leaves it (the reference then
  names nothing). A cascade into another aggregate record counts for the transaction
  scope (403 under `txn scope aggregate`, counted toward the bound under `txn scope cross`).
* **Indexes.** A declared `index` on a type of a native aggregate has an entry per node
  (its parts, typed and ordered as declared, a reference by its text). A synchronous one
  is written in the writing transaction, and a `unique` one refuses a second node with
  the same parts (409). An `async` one is written by the server's maintenance pass (every
  second) from the change journal. `GET /v1/lookup/<index>?key=<parts>` (a `lookup
  <index> -> <aggregate>` grant; `key` the first parts, separated by commas) gives the
  nodes, each with its record and the record's root as the caller's `get` grant shows it
  (records rows hide are left out); for an asynchronous index also `applied_through` (the
  version applied) and `pending` (newer changes not applied yet).
* **Listing indexes.** `listing index [include (fields)]` on a type (`spec/schema.md` 4.8)
  keeps an entry per node of the type, its key the node's path, in the children's key
  order, so a listing reads one range instead of seeking past each child's subtree. With
  `include` the entry holds the node's value with the other fields cleared. It is written in
  the node's transaction on insert and delete, and on update only when an included field
  changes. A listing of the type is answered from the index when every field the caller's
  profile shows of the type, and every field its `rows` rules test, is included; otherwise
  from the nodes. Both answers are the same (`open/crates/oliviadb-server/tests/listing_index.rs`:
  random histories, profiles with masks and row rules, the index built while writers write).
  A declaration added to a store with nodes is built by the maintenance pass from a snapshot
  and the change journal since it, and read only once marked complete. Cost: one more key
  per node of the type, with the included fields' bytes; updates of other fields write
  nothing more.
* **Search.** `POST /v1/search/<aggregate>` with `{"query", "budget", "limit"}` (a `search
  <aggregate>` grant, within its token budget) ranks, by BM25, the nodes the caller may
  `get`, each by the text its profile shows (masked values are searched masked, fields
  taken out are not searched), and returns the best within the budget (about four
  characters a token). It reads the tenant's nodes of the aggregate at each call (at most
  100 000; beyond that 501: a text index is not built yet).
* **Vector search.** `POST /v1/vector-search/<index>` takes either `query` (text) or
  `vector`, optional equality `filter`, `limit`, `min_version`, `wait_ms`, `budget` and
  `rerank`. It returns visible neighbors with cosine `distance` and an `applied_through`
  checkpoint. It does not change BM25 search. See [Aggregate vector search](vector-search.md).
* **Writes.** `POST` inserts the node the path names (`{"fields": {...}}`: every field of
  the type and of the variant case its discriminator selects; 409 when it exists, 404
  without its parent); `PATCH` changes the fields given (a new discriminator value drops
  the old case's fields and needs the new case's) and adds the numbers of `"add":
  {"balance": "-12.50"}` to the current values of integer, decimal and float64 fields in
  the same transaction (a relative update: no read and conditional write needed; integers
  and decimals exactly, a decimal with more fraction digits than the field's scale and a
  sum beyond its precision refused with 400); `DELETE` deletes the node and its
  subtree. `POST /v1/txn` with `{"ops": [{"op", "path", "fields"}...]}` runs several as one
  transaction, all or none. Besides `insert`, `update` and `delete` it takes `put` (an
  update when the node exists, an insert when not, each under its own grant), `delete`
  with `"if_exists": true` (a missing node deletes nothing) and `unchanged` with `"since":
  <version>` (a precondition needing `get`: 412 `precondition-failed` when the node's
  stored value differs from its value at that version, 410 when the version is older
  than the history kept). An `update` with `add` answers the new values of the fields it added to (`"values": {"next_seq": 7}`,
  the ones the caller's profile shows unmasked), and `"as"` names them for the operations after it in
  the same transaction: `{"op": "update", "path": "Account/A-1", "add": {"next_seq": 1}, "as": "s"}`
  (one added field; with several, `"as": {"s": "next_seq"}`) and then `{"op": "insert", "path":
  "Account/A-1/Entry/$s", ...}`: a path segment that is exactly `$s` is the bound value's text.
  A server-assigned sequence for child keys, with no read and no `unchanged` precondition: the
  transaction is retried by the server on a conflict, so postings to one hot account all
  commit and take distinct numbers (`open/crates/oliviadb-server/tests/native_txn.rs`: 8 threads
  of 10 postings, numbers 1 to 80, none refused). A name is letters, digits and `_`, bound once,
  and used only after the operation that binds it (422 otherwise, before anything is done); a
  bound value is a number, so it is a key part of an integer or decimal type, not a field value
  (use the `values` of the answer for that); a field the profile masks or does not show cannot
  be bound (403). The path of an operation with `$name` is checked against the profile again
  with the value in it.
  `check` is a precondition on field values: `{"op": "check", "path": "Account/A-1", "where":
  {"status": "open"}}` fails the transaction with 412 `precondition-failed` (members `path`,
  `field`, `op`, `expected`) only when a field differs, and so does not fail when another
  field of the node changed (`unchanged` fails on any change of the node; 8 threads posting
  to one account with `check` on its status are all accepted,
  `open/crates/oliviadb-server/tests/native_check.rs`). Each field of `where` is a value
  (equal) or one comparison, `{"balance": {"ge": "0.00"}}` with `eq`, `ne`, `gt`, `ge`, `lt`
  or `le`: numbers by value (a decimal at the field's scale at most), strings, dates and
  timestamps by their text in the form the node shows them, a boolean, an enum member,
  bytes and a reference only with `eq` and `ne` (422 otherwise). All fields of one `where`
  must hold. A check reads the node as the transaction sees it, after the operations before
  it, needs the `get` grant, refuses a field the profile masks or does not show (403: the
  answer would tell its value), and answers 404 for a node that is missing or that rows hide.
  It needs no `since` version, so no read before it. Writes of the same transaction after it
  are not applied when it fails.
  Every write is an optimistic transaction (`oliviadb_core::otx`):
  serializable, retried on a conflict, pessimistic after three; a lock not granted in 5 s
  is 503 (retryable). Under `txn scope aggregate` (the default) a transaction writes one
  aggregate record (the aggregate and its root key), otherwise 403; under `txn scope cross`
  any records the profile may write, at most `max N records` (or the server's default, 16)
  of the aggregates `on (...)` names, otherwise 413 `txn-too-large` or 403. Every transaction
  writes at most the server's `txn_limits.max_bytes` (4 MiB; 413); `"txn_limits": {"default_records", "max_records", "max_bytes"}` sets the bounds (16, 256, 4 MiB), and `"cross_txn": false` makes the server refuse to start with a profile that says `txn scope cross`. A committed transaction of
  several records has an audit entry (`spec/schema.md` 6.2, `spec/server-limits.md` 7).
* **Type codes and schema changes.** Every node type has a code, part of every stored key
  (`spec/schema.md` 3, `code`). The first write records the deployed schema with every
  type's code in the server's registry; a server started later with another version of the
  schema keeps the recorded codes of existing types, gives a new type a free code between its
  siblings', and refuses to start when the change is one the stored data cannot follow (the
  breaking changes of `oliviadb schema plan`, each named). So a type may be added anywhere,
  without `code` lines. Test: `tests/native.rs`
  (`a_type_added_between_others_keeps_the_codes_of_the_deployed_types`).
* **Layouts.** Each node type's layout (`spec/schema.md` 4.1, "Layouts of the schema
  language") is registered in the server's layout registry by the first write that uses it,
  in the same transaction; every version records its writer's layout number, and every
  read and change record decodes a version by it, so data written under an earlier schema
  version reads as it was written (`layout` names it). A read shows the fields the current
  layout adds with their defaults (empty string, zero, false, the first enum member,
  1970-01-01, an empty reference: `oliviadb_schema::codec::default_value`), and a change of
  such a node keeps them unless it gives them; the change stream shows each version as
  written.
* **Profiles.** A read needs `get` (a node, or `get .../**` for anything under one), `list`
  or `range` (a listing); a write `insert` (a grant ending with the type covers any key),
  `update` (its `fields(...)` bound the fields changed; `except` fields cannot be changed)
  or `delete`; `propose` grants are not writes (they are for [proposals](proposals.md):
  `POST /v1/proposals`, `GET /v1/proposals[/{id}]`, `POST /v1/proposals/{id}/approve|reject|withdraw`). `fields(...)` and `except` bound the fields
  shown; `rows <type> where <field> <op> <values>` hides nodes (and what is under them)
  whose field does not match, with `$user.<attribute>` from the caller's credentials (a
  write that would leave such a node is refused); `mask` and `pii masked` mask values as
  agent policies do. Consistency, as-of reads, quota and observe mode as for the other
  data calls.
* **Data subjects.** An aggregate with `subject <root key>` seals every node's data
  (XChaCha20-Poly1305, the node's key as associated data) under a key of its record's
  subject, held in the key store as agent memory's subject keys are (replicated with the
  key material on an HA pair). `POST /v1/admin/aggregates/erase` with `{"aggregate",
  "subject"}` (admin) answers 202 with `input_required` and a `request_state`; another
  principal with the admin profile confirms at `POST /v1/admin/confirmations/{nonce}` (as for
  `memory_erase_subject`), and the same request with `request_state` then deletes the record, its index and reference entries in one
  transaction (no reference stops an erasure; referrers keep a reference to nothing),
  then destroys the key: every copy of the record's data, in history, logs and backups,
  is unreadable from then on. Reads as of an earlier version find nothing; the change
  stream reports the record's nodes as deleted with `"erased": true` and no fields.
  Index entries hold their parts in clear: the erasure deletes them, their earlier
  versions go with the history window.
* **History.** Versions are kept for the longest `history` of the served aggregates, at
  least a day (change-stream consumers resume within it); the maintenance pass gives older
  ones up to garbage collection and trims the change journal. Reads as of an earlier
  version and change-stream positions before it answer 410.
* **Physical declarations.** `placement` and `partition` are accepted and, on one node (or
  an HA pair), a record's nodes are in key order; `residency` and `tier` are recorded in
  the schema and not acted on yet.
* **Storage and high availability.** A tenant's nodes are path keys (`spec/path-keys.md`,
  format 2, ordinals for twins) under `a <tenant> 0x00 <aggregate> 0x00` in the
  agent-state tree, index and reference entries under `x <tenant> 0x00`, so they are
  synced, replicated and admitted like agent state: on an HA pair writes go to the
  primary, the other node answers 503 (retryable, naming the primary), and a write is
  acknowledged once the standby holds it (semi-synchronous).
* **Not served natively** (501, the detail says why): types with format-1 keys (the DL/I
  format: imported databases, served by the DL/I layer), `ref` statements (relationships
  without a field), references into aggregates not served natively, a `subject` that is
  not the root's one-part unique key.

Tests: `open/crates/oliviadb-schema/tests/codec.rs` (bytes written out by hand),
`open/crates/oliviadb-server/tests/native.rs` (reads, writes, profiles, transactions, the
change stream, decoding by the writer's layout after a schema change),
`open/crates/oliviadb-server/tests/native_more.rs` (twins, references and their rules, history),
`open/crates/oliviadb-server/tests/bank.rs` (`spec/schema/examples/bank.olv` under its `teller`
and `kyc_agent` profiles: everything above at once),
`oliviadb-enterprise/crates/oliviadb-ha/tests/e2e_native.rs` (a pair: the standby refuses, failover,
the same change stream on the other node).

## DL/I databases

With a `dli` section in the configuration, `oliviadb-server` serves DL/I databases read only:
`GET /v1/dli/<path>` over HTTP and route `0x07 DLI` of the native protocol, answered as
`spec/native-protocol.md` 6.4 describes.

```json
"dli": {"store": "dli/system", "library": "dli/library", "runtime": "ascii-le",
        "databases": {"PARTDB": "dli/PARTDB"},
        "views": {"parts-agent": "dli/PARTVIEW.psb"}}
```

* `store`: the DL/I system's directory (the one `oliviadb_open` takes); `library`: the DBD and
  PSB sources (`*.dbd`, `*.psb`); `databases` (optional): databases kept in stores of their own,
  as `oliviadb_map_database` maps them; `runtime`: the data's representation, `ebcdic`
  (default), `ascii-be` or `ascii-le`, as the programs that wrote it scheduled their PSBs.
* `views`: for each principal, the file of its view PSB: PSBGEN source (PCB, SENSEG, SENFLD,
  PROCOPT G, O, P or K) with OliviaDB's ROWS and MASK statements
  ([agent data](agent-data.md), "Agent PSBs"). A principal without a view gets 403; a database
  no PCB names, a segment type no SENSEG names, and a segment outside the ROWS predicates are
  not found (404). Fields outside SENFLD are left out; MASK fields show their mask. PDATA is
  refused at start.
* `randomizers` (optional): the installation's randomizing modules for HDAM and PHDAM
  databases, `{"MODULE": "lib/libmodule.so"}` with the module name of the DBD's `RMNAME=` (or
  `*` for every module not named) and a shared library that exports `oliviadb_randomizer`, or
  `"OLVHASH1"` for OliviaDB's own order of roots. Without an entry for its module an HDAM or
  PHDAM database is refused, naming the module
  ([HDAM and PHDAM root order](integration.md#hdam-and-phdam-root-order-your-own-randomizing-routine)).

**The server holds these stores.** At start the server opens the DL/I system and every
store of the databases the views name, and holds each exclusively until it ends (the store
lock, `spec/storage-format.md`, "Store lock"). While it runs, DL/I programs in other
processes cannot open those stores: `oliviadb_open` returns no system, or the schedule of a
PSB that uses one returns no program, and `oliviadb_last_error()` says the store is in use
by the server's process id. Run the batch programs that write the databases, then start the
server on their stores; stop the server before the next batch run. A server does not start
on a store a program holds (it names the holder and exits). A path through the server for
programs that write while it serves is not built yet.

**Paths.** `PARTDB/PART/P00011` is the PART segment whose sequence field is `P00011`; with
`?tree=true` the answer has its children by type (`"children": {"STOCK": [...]}`) in
hierarchic sequence; `PARTDB/PART/P00011/STOCK` lists its STOCK segments (`limit`, at most
1000, default 100; `after` the `next` of the previous page). A segment type without a sequence
field, or with one that is not unique, gives its segments an ordinal: `NOTE/~01`, `NOTE/~02`
(also `NOTE/[2]` for the second). A sequence field whose bytes do not decode is written `x:`
and its hexadecimal.

**Answers** have the form of native aggregate answers (`path`, `type`, `key`, `fields`,
`layout`, `version`; listings `nodes`, `next`, `version`), so the clients read them as they
read aggregates. Fields are the segment's FIELD statements typed by TYPE=: `C` text without
trailing blanks, `P` a decimal string, `H` (2 bytes) and `F` (4 bytes) integers, `X` and every
other type lower-case hexadecimal. A field whose bytes are not a value of its type (a packed
field with a bad sign, an unprintable character) shows `x:` and its bytes. All of one
answer is read at one committed version. Examples: [HTTP API by example](http-examples.md),
"DL/I databases".

Tests: `oliviadb-server/tests/dli.rs` (a database written by a DL/I program, typed answers,
views with SENFLD, ROWS and MASK, rows equal to JSON under every view with small frames and an
evicting descriptor cap, never-leak over a randomized database, route 0x07 over a socket, the
store held by the server).

## DL/I programs

With `programs` in the `dli` section, DL/I programs run through the server: `liboliviadb_dli`
in client mode (`OLIVIADB_DLI_SERVER`, `spec/dli-programs.md` section 2) sends each call of a
GnuCOBOL, C, Java, Python or Rust program to the server, which runs it on its DL/I system with
the other programs scheduled there. The frames are the native protocol's `0x30` to `0x38`
(`spec/dli-programs.md` section 3), on the native listener (TLS) and on a Unix socket.

```json
"dli": {"store": "dli/system", "library": "dli/library",
        "programs": {"unix": "/run/oliviadb/dli.sock", "lock_timeout_s": null,
                     "grants": {"batch-cobol": ["PARTPSB", "PAYPSB"], "parts-api": ["PARTPSB"]}},
        "views": {"parts-agent": "dli/PARTVIEW.psb"}}
```

* `grants`: for each principal (an API key's or a token's), the PSBs it may schedule; a
  principal not named schedules none.
* `unix` (optional): a Unix socket where the native protocol is served without TLS, for programs
  on the server's host; its file permissions guard it (authentication still applies).
* `lock_timeout_s` (optional, off by default): a call that waited this long for a lock ends its
  program abnormally with U3310, backed out. Without it a call waits until the lock is granted
  or a deadlock is found.
* Programs are isolated as IMS's program isolation isolates them: a call that needs a database
  record another program changed waits until that program's commit point. A deadlock ends one
  program of the cycle with BC (after INIT STATUS GROUPB) or U0777; OliviaDB's choice of the
  program is that of the DL/I layer (the program prepared for BC; else the one whose request
  closed the cycle), not a compatibility promise. A program whose connection ends is backed out
  to its last commit point and its locks are released.
* The read-only view (`views`, above) is served beside the programs and reads committed data
  only: it sees a unit of work whole once it committed, and never waits for a program.
* `views` may be empty when the server runs programs only.

## Native protocol

With `"native_listen"` (default port 7655) or `"native_socket"` in the configuration,
`oliviadb-server` also speaks the native protocol (`spec/native-protocol.md`, version 1):
length-prefixed frames with a stream id, many requests in flight on one connection, TLS
from the first byte with the HTTP listener's certificate (ALPN `oliviadb/1`), plain text only
on loopback unless `native_plaintext_remote` (which logs a warning). HELLO, READY, AUTH with
the credentials the `Authorization` header takes, then REQUEST frames, each one of the HTTP routes
above (GET, LOOKUP, SEARCH, TXN, WRITE, DLI) answered through the same handler: the JSON text of
the HTTP answer, or its status and problem document. Limits (`native_limits`): frame size,
streams in flight, connections in all and from one address, handshake and idle timeouts
(`spec/server-limits.md` 8, which also gives the HTTP listener's `http_limits`); a failed authentication is
answered after a back-off per address (100 ms doubling up to 5 s; the connection closes at
the third), which the HTTP listener applies too.

Reads (GET, DLI) answer in row form: each node's stored key component and value bytes, described
by type descriptors that a connection receives once (DESCRIBE; at most `max_descriptors`,
least recently used ones evicted with UNDESCRIBE). A profile's hidden and masked fields are
zeroed in a copy of the value, and the masked text is sent beside it, so their stored bytes never
leave the server. Results larger than a frame span several. LOOKUP answers the records'
root nodes with the indexed node's path (or the two paths, when the profile does not show
the root), SEARCH the ranked nodes with their parent path and score, and CHANGES (CHANGE
frames until CANCEL) each change record in binary form with its before and after nodes:
there is no JSON on the native path but the answers to writes. Not yet: lz4
(`compression` is answered `none`). The reference decoder of the row form is
`oliviadb_server::native::rows::decode`. Its tests compare every read under three profiles
with the HTTP answer (GET, LOOKUP, SEARCH, the change stream) under four profiles and
check that nothing hidden leaks. Tests: `oliviadb-server/src/wire.rs` (each rule, and a mutated corpus of
frames run by the test suite; the cargo-fuzz target `native_frames` in `open/fuzz` runs the same entry point) and
`tests/wire.rs` (real sockets: answers byte for byte as over HTTP, thirty streams in flight,
errors and closing, the timeouts, the back-off, the connection limit).

## Redis-protocol facade

With `"resp_listen"` in the configuration, `oliviadb-server` also speaks the Redis protocol
(RESP2 and RESP3) over the native aggregates, on the same TLS certificate and credentials
(`AUTH` with an API key or token): a key is a node's path, a node a hash of its fields,
`MULTI`/`EXEC` one transaction, `WATCH` an `unchanged` precondition in it; every command
goes through the calls above under the caller's profile. Commands, the differences from
Redis and the tests: `docs/facades.md`.

## Generated clients

`oliviadb codegen FILE --lang rust|java|ts|python --out DIR [--profile NAME]` writes typed
models and queries on the client of each language (`oliviadb schema client` is the same for one
profile and requires `--profile`); [typed clients](typed-clients.md) shows them on the Get
started schema, the specification's `sdk-dsl.md` defines them. What they send is the requests of
this page: reads and listings of `/v1/aggregates`, `/v1/lookup`, `/v1/search`, writes and
`/v1/txn` (with `unchanged` preconditions for `update_checked`), `/v1/changes` for watches, over
HTTP or the native protocol. A node written with an older layout of its type is read by field
number, from the native protocol's type descriptor or from `GET /v1/layouts/{id}`
(`{"id", "node_type", "fields": [{"number", "name", "type"}]}`, the type as descriptors write
it; 404 for an id the registry does not hold).

The server enforces the profile whatever the client; the types only say what it will answer.
Code: `open/crates/oliviadb-schema/src/codegen/` (`dsl.rs` the model, `dsl_rust.rs`,
`dsl_java.rs`, `dsl_ts.rs`, `dsl_python.rs` the writers). Tests:
`open/crates/oliviadb-server/tests/codegen_{rust,java,ts,python}.rs` generate the bank example
whole and for its profiles, build it on the SDK checkouts (`OLIVIADB_RUST_SDK`,
`OLIVIADB_JAVA_SDK`, `OLIVIADB_JS_SDK`, `OLIVIADB_PY_SDK`, or the repositories under
`OLIVIADB_REPOS`; skipped without them, a failure under `OLIVIADB_REQUIRE_CLIENTS=1`) and run the
programs in `tests/dsl/` against a live server, including code of the next schema version on a
server restarted with it (`evolve.*`) and code of a conflicting version (`mismatch.*`); what a
profile does not grant must not compile (`bad_*`).

## Access profiles

With `"schema": "FILE"` in the configuration (a schema in the `.olv` language or its JSON
form, `spec/schema.md`), every operational-data call is checked against the access profile
declared for the caller's principal: an undeclared path is refused (403
`forbidden`, detail `refused by access profile: ...`), a read the node cannot give at the
profile's consistency answers 503 (retryable), a call over the profile's quota 429
(retryable). `"environment": "staging"` honours profiles in observe mode (the call goes
through, and a record with `"observe": true` goes to the audit log) and lets callers
without a profile through the same way; production (the default) refuses to start with an
observe-mode profile and gives callers without a profile no data. Memory calls are outside
profiles. Native aggregates are under the same profiles (above). Tests:
`open/crates/oliviadb-server/tests/profiles.rs`, `open/crates/oliviadb-server/tests/native.rs`.

## Tests

`oliviadb-server/tests/http.rs` over real sockets: refusals (no credentials, unknown key,
expired, wrong audience or issuer, no tenant, tampered, `alg: none`, read scope writing),
recall over HTTP equal to the tool called directly, packs and watches bound to their
principal, SSE events after a write, the erasure confirmation, TLS 1.3 and a refused TLS
1.2 client, plain HTTP refused off loopback. `oliviadb-agent-server/tests/layer1_http.rs`:
branch row predicates from the caller's credentials, masked values absent, hidden and
absent records both 404, search limited to the view, results equal to the agent view read
directly.

## Mem0-compatible API

On the same listener: the routes of Mem0's platform API that its clients call
(`POST /v3/memories/add/`, `/v3/memories/search/`, `/v3/memories/`, `GET|PUT|DELETE
/v1/memories/{id}/`, `/v1/memories/{id}/history/`, `DELETE /v1/memories/`, `/v1/ping/`,
`/v1/entities/`, `DELETE /v2/entities/{type}/{name}/`, `/v1/batch/`, `/v1/feedback/`,
`/v1/event/{id}/`), with Mem0's payloads and response shapes (docs.mem0.ai API reference;
requests as the `mem0ai` 2.2.1 client sends them), authenticated with OliviaDB API keys (`Token`)
or tokens. An application changes only `host=`. Memories, their history and events are
private agent-state documents of the caller (`oliviadb-server/src/mem0.rs`); the facade does
not read tenant-visible documents. The caller's state masks apply to all returned values,
including write replies and history. The `memory` mask covers history's `old_memory` and
`new_memory` and withholds the original `input`; the `run_id` mask also covers history's
`session_id`. Masking `created_at` also withholds the date parts derived from it. Filters and
scores use the masked view. Differences: Mem0's LLM extraction (`infer`) is not run,
each user or assistant message is one memory as written; search ranks by the server's
embedder (cosine, `threshold` applies); filters `AND`/`OR`/`NOT`, `in`, `gte`, `lte`, `gt`,
`lt`, `ne`, `contains`, `icontains`, `*` on entity ids, dates, categories and metadata, other
fields refused (400); exports, summaries, profiles, projects and webhooks answer 501.
A memory's history is the caller's own: an id the caller has no history of (never added, or
another principal's; the two are not told apart) is 404 `Memory not found`, as Get Memory
answers, and the history of a deleted memory stays, ending with its `DELETE` event.
Evidence: `adapters/mem0-compat` of the `oliviadb-python` repository runs Mem0's own client against OliviaDB (add, search with
filters and thresholds, pagination, get, update, history, delete, delete all, entities,
batch, feedback, expiry, the async client, a wrong key refused).

## Clients (repositories of their own, Apache-2.0)

| | package | runtime |
|---|---|---|
| Python | `oliviadb-python`: `oliviadb` (`from oliviadb import OliviaDbClient`) | 3.10+, standard library only |
| TypeScript | `oliviadb-js`: `oliviadb-client` (`@olivia-db/client`) | `fetch` (Node 18+, Deno, Bun, browsers, edge) |
| Java | `oliviadb-java`: `oliviadb-client` (`com.olivia-db:oliviadb-client`) | JDK 17+, `java.net.http`, Jackson |
| Rust | `oliviadb-rust`: crate `oliviadb` (also the runtime of generated Rust clients) | blocking, `ureq` with rustls, `serde_json` |

Each has the memory, state and watch routes as methods (the Rust client also the aggregate
routes; the others reach aggregates through their native-protocol client, [platforms](platforms.md)), problem documents as an exception type with
`retryable` (retried with `Retry-After`), and watch events as an iterator or callback.
Their tests are contract tests in their repositories: each repository's `check.sh` runs
them against a server built from this repository (or its Docker image); `COMPATIBILITY.md`
of `oliviadb-spec` lists which versions work together.

## Not built yet

JWKS fetched from the issuer's URL (today the keys come from the file `jwt.jwks_file`, read
again on use once a second has passed since the last read, so a rotation or a revocation takes
effect within about a second), MCP Streamable HTTP on the same listener, rate limits, mTLS
client identities, gRPC.
