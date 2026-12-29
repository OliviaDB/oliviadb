<!-- SPDX-License-Identifier: Apache-2.0 -->
# Network API

The network API is OliviaDB's HTTPS interface: one address that takes everything an application
does with OliviaDB, as JSON. Your records (the aggregates of your schema), agent memory and agent
state, the change stream, read access to DL/I databases and the operator's reports are all
routes under `/v1/`. The [glossary](glossary.md) says which name means what (`version`, `since`,
`after`, `as_of` and the others).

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
* `POST` creates the record (201; 409 when it exists), `GET` reads it, `PATCH` changes fields, `PUT` writes the whole node: an insert when the node does not exist (201) and a **replacement** when it does (200). The body is the node's value, checked as on create: a required field it leaves out is refused (422), an optional field it leaves out is cleared, and the same body gives the same node whether or not one existed before. Each half is under its own grant, as `put` in `POST /v1/txn`; the `update` grant must cover every field the replacement changes or clears (a field sent with the value it already has is no change, unless the caller does not see it in clear, being masked or not in its `get` grant: sending such a field always counts as a change). `PATCH` is the merge: only the fields in the body change, and `null` clears an optional field. A mask is not a value: a caller shown a field only masked cannot send that mask back over another stored value, nor replace a node leaving out such a field that has a value (422, `reason: "masked-value"`); write the other fields with `PATCH`, and delete the masked one with `PATCH` and `null`. A field the type does not have, or a key field (a key is the path and no update changes it), is refused with 422 and `field`, as on create. `"merge": true` on a `put` operation gives the merge (an insert when the node is absent), as `HSET` of the [Redis facade](facades.md) does.
  `DELETE` removes it with everything below it.
* The answer names the record (`path`, `key`), its `fields`, the `layout` the fields were
  decoded with, and the `version` it was read at (a transaction time; pass it as `?as_of=` to
  read the record as it was then).
* `curl -f` turns an HTTP error into a non-zero exit code; leave it out to see the error's JSON.

Header conditions (`If-Match`, `If-None-Match`) are for node routes: `POST /v1/txn` answers 422 when it carries one (its guards are the `unchanged`, `check` and `if_version` operations), so a transaction is never applied under a condition it ignores.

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

Queries beyond a key (an index range, a filter over a page of a listing, a count) are
described on [Queries](queries.md); each of these runs against the book above:

<!-- test: http/00e-network-query.sh -->
```sh
H="Authorization: Token $OLIVIADB_KEY"
# A filter: the nodes of one page of the listing whose price is at least 8.00.
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/first/Book" -H "$H" \
  --data-urlencode 'where={"price":{"ge":"8.00"}}' --data-urlencode 'limit=50' \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); assert [n["path"] for n in r["nodes"]] == ["Shelf/first/Book/9780000000093"] and r["next"] is None'
# A count of the same page.
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/first/Book" -H "$H" \
  --data-urlencode 'where={"price":{"lt":"8.00"}}' --data-urlencode 'count=true' \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); assert r["count"] == 0 and r["next"] is None'
# A range of the ISBN index: every ISBN that starts with 97800000000.
curl -fsS -G "$OLIVIADB_URL/v1/lookup/book_by_isbn" -H "$H" --data-urlencode 'prefix=97800000000' \
  | python3 -c 'import json,sys; assert len(json.load(sys.stdin)["results"]) == 1'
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
| MCP tool groups | all memory, state and swarm tools are offered by `POST /mcp`; `"mcp_tools": ["memory-core", "state"]` offers only those groups ([MCP: tool groups](mcp.md#tool-groups)). The HTTP routes are not concerned |
| The data over MCP | on: `POST /mcp` offers the data tools (`aggregate_read`, `dli_read`, ...) under the same profiles; `"mcp_data": false` turns them off ([MCP server](mcp.md#data-of-the-server)) |
| Other front ends on the same server | `"native_listen"` (the native protocol), `"resp_listen"` (the [Redis facade](facades.md)); each is off unless configured |
| Off | not available: to keep clients away, do not publish the port (`docker run` without `-p 8443:8443`) or listen on `127.0.0.1` |

## Reference

The server is the binary `oliviadb-server --config FILE` (crate `open/crates/oliviadb-server`).
The enterprise binary `oliviadb-agent-server` adds the replica's databases as layer-1 data
under agent PSBs. Contract: [`spec/oliviadb-api.openapi.json`](spec/oliviadb-api.openapi.json)
(OpenAPI 3.1, Apache-2.0), generated from the MCP tool catalogue, so request bodies are exactly
the MCP tools' arguments and responses their structured results (a test fails when the file is
stale).

**One document per schema.** `/v1/openapi.json` is the same for every server, so a generated client sees
`fields` as a free-form object. `GET /v1/openapi/schema.json` (with your key) is that document plus, for each
node type your profile may `get`, the schemas `<Type>Fields` (the fields your profile shows, typed as the API
carries them: decimals, dates and bytes as strings, enum members by name, a 64-bit integer as a number or a
decimal string; an `optional` field may be `null`) and `<Type>Node`, and the operations of the type's path
(`GET`, and `POST` or `PATCH` when the profile grants insert or update) with them. A `.` stands for the `/`
of a type path in a name (`Shelf.BookFields`). A type, field or operation your profile does not grant is
not in it, so two profiles get two documents. A field the profile reads through a `mask` is in `<Type>Fields`
as a string (the mask changes the value, not the member). `PATCH` takes the fields the update grant names,
not every field of the type; an `optional` field is never `required` and accepts `null`, in both documents.

Without a running server, `oliviadb codegen FILE --lang openapi --profile NAME --out DIR` writes the typed part for
one profile of a schema file as `DIR/openapi.json`: the same `<Type>Fields` and `<Type>Node` schemas and the
`GET`, `POST` and `PATCH` operations of each type path, built by the same code, as a standalone document (the
generic operations of `/v1/openapi.json` are not in it). `--profile` is required.

<!-- test: http/00d-network-openapi-schema.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/openapi/schema.json" -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert "price" in d["components"]["schemas"]["Shelf.BookFields"]["properties"], d'
```

**Generated clients.** The document passes `openapi-generator validate` and generates clients
(Go, TypeScript, Python and Java were tried with openapi-generator 7) without errors. The `{path}`
of `/v1/aggregates/{path}` has slashes (`Customer/B0001/Account/1`). One leading slash is accepted
(`/Customer/B0001` is `Customer/B0001`). Any other empty segment (a trailing or doubled slash, as a
path built with an empty id has) is 422 on every aggregate route,
in `POST /v1/txn`, and for Redis keys and native-protocol paths; it is never trimmed. A generated client
percent-encodes the whole value (`Customer%2FB0001%2FAccount%2F1`), and the server accepts that,
as well as the plain form (a key part that has a slash of its own is encoded first, `a%2Fb`, and
then with the whole value, as `a%252Fb`). `POST /v1/txn` has typed operations (`TxnOp`, one schema
per `op`, discriminated by `op`) and results (`TxnResult`: `op`, `path`, `deleted`, `values` of an
`add`, `value` of a `read`). Versions are always decimal strings in answers, whatever their size (a check-only transaction answers `"0"`); a request may send one as a number or a string. The document is the same for every database: it carries no domain
types; a client that wants them is generated from the schema (`oliviadb codegen`, [typed
clients](typed-clients.md)).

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

**Writing needs the `write` scope.** Every write, of agent memory and of native aggregates
alike (`POST`, `PATCH`, `PUT`, `DELETE` of `/v1/aggregates/...`, `POST /v1/txn`, the same
operations over the native protocol), needs a key or token with the `write` scope
(profile `Memory`, scope `oliviadb.write`) *and* an access profile that grants the
operation: without the scope the answer is `403 forbidden: writes need the write scope
(oliviadb.write)` (the text goes on: give the API key the `write` scope, or the token the oliviadb.write scope), even for a service profile with `insert` grants. The name is historical; the scope
is not limited to agent memory. A key with only `read` reads.

| route | tool / meaning | profile (scope) |
|---|---|---|
| `POST /v1/memory/remember` | `memory_remember` (`Idempotency-Key` = step id when the body has none) | memory |
| `POST /v1/memory/recall` | `memory_recall` (`query`, `budget`, `thread`, `thread_only` (with `thread`: only that thread's episodes, else 422), `valid_at`, `known_at`, `min_ts`, `only_matches`, `min_score`) | read |
| `POST /v1/memory/expand` | `memory_expand` | read |
| `POST /v1/memory/feedback` | `memory_feedback` | memory |
| `POST /v1/memory/facts`, `/facts/retract`, `/attributes` | `memory_assert`, `memory_retract`, `memory_attribute` | memory |
| `POST /v1/memory/consolidate` | `memory_consolidate` | admin |
| `POST /v1/admin/subjects/export`, `/erase` | export; erase: 202 with the confirmation URL and `request_state`, repeated after approval (`purge`: the recall index's purge after it) | admin |
| `GET`, `POST /v1/admin/confirmations/{nonce}` | the confirmation URL of an erasure (`<public_url>/v1/admin/confirmations/<nonce>`, `public_url` in the configuration, default the listen address): GET shows the waiting request, POST confirms it; another principal than the one that asked (403 for that one), 404 when unknown, expired or used | admin |
| `POST /v1/admin/memory/aliases` | `memory_add_alias` (`entity`, `alias`): make a name another name of an entity (created when new); an alias that already names another entity is refused | admin |
| `POST /v1/admin/memory/index/purge` | `memory_index_purge`: flush and full compaction of the memory trees (spec `memory-index.md`, "Erasure") | admin |
| `POST /v1/state/put` (with `items`, up to 1,000 documents of one namespace in one transaction: all stored or none, an item without `key` appended under a fresh increasing key as `/append` does; answers `items`, one `{key, version}` per item in order; not with `key`, `value` or the other single-document arguments), `/update`, `/append`, `/delete`, `/get`, `/get_many`, `/list`, `/namespaces`, `/search` | [agent state](agent-memory.md#agent-state): namespaced JSON documents (`state_*` tools; `/get_many` takes `namespace` and 1 to 100 `keys` and answers `items`, one entry per key in the order asked, `null` where there is none, each read on its own and not as one snapshot; `/search` takes `lexical` (BM25 only, no embedder), `min_score` and `only_matches`, see [MCP](mcp.md#searching-agent-state)); a tenant-visible item is read under each caller's masks; only its creator deletes it, and only its creator changes it unless it is `"shared": true` and the change is conditional on its version (403 `forbidden` otherwise) | memory (writes) / read |
| `GET /v1/path?p=` | the path language (memory and layer 1, `?as_of=`, pages) | read |
| `GET /v1/data/catalog`, `POST /v1/data/recall` | layer-1 catalog and search. The catalog leaves out a `check` or `condition` that names a field the profile does not show, with `rules_omitted: true` on the type; the admin scope is given all. The native protocol has the same answer as the route `CATALOG` (capability `catalog.native`, from 0.7.1) | read |
| `POST /v1/watches`, `GET /v1/watches/{id}`, `GET /v1/watches/{id}/events` | watches; events as SSE (`id:` position, resume with `Last-Event-ID`) | memory / read |
| `GET /v1/changes?path=&from=&limit=` | the change stream (CDC) of layer 1, of native aggregates or of agent memory (`path=MEMORY`) under the paths: a JSON batch, or SSE with `Accept: text/event-stream` (`id:` position, resume with `Last-Event-ID`); see "Change stream"; a parameter other than these and `traceparent` (`shape`, `credit`, a misspelling) is 400 | read |
| `GET /v1/aggregates/<path>` | native aggregates (every route of the native aggregates, `/v1/dli`, `/v1/path`, `/v1/data/catalog`, `/v1/admin/stats`, `/v1/admin/check`, `/v1/admin/hot`, `/v1/admin/stats/types`, `POST /v1/admin/reload` and `POST /v1/watches` refuses an unknown query parameter the same way, writes take none, and so do the memory and state routes (`POST /v1/memory/recall?bogus=1`, `POST /v1/state/get?bogus=1`: 400); `traceparent` and `profile` are read everywhere they apply; `GET /healthz`, `GET /readyz` and `GET /metrics` ignore unknown query parameters for load balancers and scrapers; the Mem0-compatible routes follow their own API, and `/mcp` follows the MCP specification: members of a JSON-RPC message the server does not know and a query string are not read, while a body that is no JSON-RPC message is 400; a query parameter the route does not take, such as a misspelled `limt` or `offset`, is refused with 400 `invalid-request` naming it, member `parameter`): a node, a listing (`limit`, `after`, `prefix`), `?as_of=`, `?tree=true`; see "Native aggregates" | read |
| `POST`, `PUT`, `PATCH`, `DELETE /v1/aggregates/<path>`, `POST /v1/txn` | native aggregates: insert, update, delete, several writes as one transaction | memory |
| `POST /v1/aggregates:batchGet` (`:batch-get` is a deprecated alias) | native aggregates: up to 100 nodes in one snapshot, one item per path with its own status (`aggregate_batch_get`; native route `BATCH_GET`); see "Several nodes at once" below | read |
| `GET /v1/find/<type>` (native route `FIND`, MCP tool `aggregate_find`), `GET /v1/lookup/<index>`, `POST /v1/search/<aggregate>` | native aggregates: entry through a declared index; ranked text within a token budget | read |
| `POST /v1/text-search/<index>` | [native aggregates: ranked words through a declared text index](full-text-search.md) | read |
| `GET /v1/capabilities` | what this server supports: features and limits | read |
| `POST /v1/vector-search/<index>` | [native aggregates: nearest neighbors through a vector index](vector-search.md) | read |
| `GET /v1/layouts/<id>` | a layout of the registry by the id a node answer names: its numbered fields with their types (typed clients read older versions by it). Only the fields the profile shows are named, the others have their number and an empty name; a type the profile reads nowhere is 404 | read |
| `POST /v1/admin/aggregates/erase` (also `/v1/admin/aggregates:erase`; the memory erase is `/v1/admin/subjects/erase` or `:erase`) | native aggregates: erase a data subject (crypto-shredding); needs the confirmation of a second admin principal (202, then repeat with `request_state`) | admin |
| `GET /v1/dli/<path>` | DL/I databases, read only: a segment (`DBD/SEG/key/...`), `?tree=true`, a listing (`limit`, `after`); the current data only; see "DL/I databases" | read |
| `POST /mcp` | MCP over HTTP (Streamable HTTP, revision 2026-07-28; `docs/mcp.md`) | as the tool called |
| `POST /v1/admin/reload` | what `SIGHUP` does, without a restart: read the API keys, the TLS certificate and `sql.users` again and open the audit log again: `{"api_keys": N, "added": [ids], "removed": [ids], "reloaded": [parts]}`; 422 when a file does not load (all stay as they were), 409 when the server was not started from a file; one audit line, by key id ([operations](operations.md#rotate-keys-and-certificates)) | admin |
| `GET /v1/admin/stats`, `/v1/admin/check` | operator reports: the server's own storage (each tree of memory, agent state and native aggregates: counters, last version, write freeze; the storage check of `oliviadb check`, same JSON shape, code `storage`; `src/reports.rs`), or the provider's when it has them (`oliviadb-agent-server`: the replica's statistics and integrity check) | admin |
| `GET /console` | the read-only web console's page and script (no data; `docs/docker.md`) | unauthenticated |
| `GET /metrics` | request counters by route and status, requests in flight (Prometheus text format; unknown query parameters are ignored so scrapers work unchanged) | admin |
| `GET /healthz`, `/readyz`, `/v1/openapi.json` | unauthenticated | – |
| `GET /v1/openapi/schema.json` | the OpenAPI document of the deployed schema as your profile sees it (see "One document per schema") | read |

Integers above 2^53 - 1 in absolute value (transaction times such as `wts`, fact ids, cursors, and
numbers of either sign in a stored document) are sent as decimal strings in results: a client whose
numbers are doubles (JavaScript) would round them, and a rounded `min_ts` names another time. An
integer in a request must fit int64 or uint64 (-9223372036854775808 to 18446744073709551615): a
larger one is refused with 422 `invalid-request` naming the member, never stored as a float. A float64
round trips bit for bit, and a document you stored comes back as you wrote it (specification:
native protocol, section 4.13). Arguments that take such a value
(`min_ts`, `known_at`, `valid_at`, `fact_id`, `expected_version`) accept a number or the
string; the schema types them `["integer", "string"]`. A time argument also takes a date or a
date and time, and a value that is none of these is 422 ([times](agent-memory.md)). The clients pass them through: the
TypeScript client's `U64` (number, string or bigint, a bigint sent as a string; `u64()`
gives the exact bigint), Python's `int(x)`, Java's `JsonNode.asLong()`.

High availability (`docs/ha-internals.md`, "Network API on the nodes"): each node of an HA pair
listens; only the primary serves, the other answers 503 (retryable, naming the primary).
The clients take every node's URL (`OliviaDbClient(["https://a:8443", "https://b:8443"], ...)`,
`baseUrl: [..]`, `OliviaDbClient.builder(List.of(..))`) and follow the primary by themselves.

One rule for a request that is refused: **400** when it cannot be read (the body is not JSON or not
UTF-8, a query parameter the route does not take, a malformed header), **422** when it is read and
a value or a member is refused (out of range, wrong type, a member of the body the route does not
know: `unknown member \"postion\"`, with the problem member `member`). A body member that is not
listed for the operation is never ignored.

A team the caller is not in (`visibility` `team:<name>` on a memory write, the `team` of a task claim) is **403** `forbidden`, with the same answer whether or not anyone is in a
team of that name.

### Conventions

Decisions for the points of OliviaDB/oliviadb#259, kept for 0.6 clients (nothing was removed):

| Point | Rule | Why |
|---|---|---|
| Route styles | Nodes are resources (`/v1/aggregates/<path>`, `/v1/proposals/{id}/approve`); an operation on a set of resources is a custom method with a colon (`/v1/aggregates:batchGet`); erasure is `POST /v1/admin/aggregates/erase` and `POST /v1/admin/subjects/erase` (`:erase` aliases work too); the RPC `POST`s (`/v1/state/get`, `/v1/memory/facts/list`) are the memory and state tools under their own names, their bodies the tools' arguments | one body per tool for HTTP, MCP and the SDKs. The older spelling `:batch-get` works and is **deprecated**. Aggregate erasure and data-subject erasure are two operations, not one route twice |
| Collections | `?shape=v2` (or `Accept: application/vnd.oliviadb.v2+json`): `items` and `next` on every route; the default `v1` is the old member names (`nodes`, `results[].root`, `facts`) and answers `Deprecation: true` (RFC 9745 defines the value as a date, `@<unix seconds>`; `true` is the form 0.6 clients know, and it stays: a date form is open) | the old names stay for 0.6 clients |
| `text` in memory answers | Memory and state answers carry the MCP text form as `text` next to the structured members, because the routes are the tools' results; a client that reads the structured members ignores it | the same body for MCP and HTTP |
| Unknown members | A body member (or query parameter) the route does not take is refused by name, never ignored: 422 for a body member, 400 for a query parameter. A route takes the query parameters `/v1/openapi.json` lists for it, `traceparent` and `profile`. Exceptions: `/healthz`, `/readyz` and `/metrics` ignore the query (a load balancer or scraper sends the address as it is configured, and a probe must not start failing for what is written there); `/mcp` follows MCP; the Mem0-compatible routes also take `org_id` and `project_id`, which Mem0's clients send | a misspelt `position` must not append at the end |
| Status of a refused request | RFC 9110 15.5.1: **400** for syntax (malformed JSON `malformed-json`, a query parameter the route does not take); RFC 9110 15.5.21: **422** for semantics (a value out of range such as `limit=0`, an unknown body member, a field the type does not have). The problem `type` `invalid-request` is used for both (RFC 9457 3.1.1 asks the type to name the kind of problem, and the `status` member tells the class) | one rule on every route family; pinned by `tests/http_conventions_259.rs` |
| Conditional requests | `ETag` on a node read, `If-Match` and `If-None-Match: *` on writes (RFC 9110 13.1; below), `unchanged` and `check` in a transaction. A 412 from any of them carries `op_index`, `path` and the member of its kind (`since`, `field` and `expected`, `etag`) | optimistic concurrency without a second route |
| Keys in answers | A path in an answer is the canonical form (a timestamp key `2026-12-01T10:00:00Z` is `2026-12-01T10:00:00.000000Z`; an unkeyed node `~ordinal`); pass it back as it is | one spelling per node |
| OpenAPI | `info.version` is the version of the API document, `1` (OpenAPI 3.1.0, 4.8.2); the answers of a node read are the named components `NativeNode`, `NativeAncestors`, `NativeDescendants`, `NativePage` and `NativeCount`; the operator and protocol routes (`/v1/admin/stats`, `/v1/admin/check`, `/metrics`, `/mcp`) are in the document | generated clients get types, not `any` |

Errors: `application/problem+json` (RFC 9457) with `retryable`; 401 unauthenticated, 403
tool not granted or confirmation missing, 404 not found or not visible (the same), 409
version conflict, 412 not yet visible, 413 body over 1 MiB, 422 invalid, 429 over the
quota or the request rate (`rate-limited`: by default 20 000 requests a second from one
address and 10 000 of one caller, `retry-after-ms` gives the exact wait, `http_limits` in `spec/server-limits.md` 8), 503 unavailable
(or `busy`: more requests in work than `http_limits.max_blocking`), 504 outcome unknown. Data responses carry `Cache-Control: private,
no-store`.

A problem names what `detail` says in words also as members of the document (RFC 9457,
section 3.2), so that a client need not parse the text: `index` and `existing` on a 409 from
a unique index (the index and the path of the node that has the key: `{"index":
"entry_by_ref", "existing": "Account/A-1/Entry/5"}`; `conflicts` lists every such conflict of a transaction;
`existing`, `target` and `cycle` are there only when the caller [may be told the node](#what-a-refusal-does-not-name)), `grant` and `limit` on the 403 of a
listing over its grant's limit (`{"grant": "range Account/{n}/Entry", "limit": 100}`),
`field` and `target` on the 422 of a reference to a node that does not exist (`{"field":
"customer", "target": "Customer/NOPE"}`), and `path`, `field`, `op` and `expected` on the 412
of a failed `check` (below). Every 422 about one field carries `field` (and `limit` when the
field overflows its width: `{"field": "name", "limit": 80}`); every refusal over a size carries
`limit`: the change stream's page, a tree over 1000 nodes, an ordinal over 1024 bytes. A
transaction that crosses the profile's `txn scope` is a 403 with `scope` (`aggregate`, `cross` or
`agent`) and, where it names them, `records` (`["Account/A-1", "Account/A-2"]`: what crossed it);
over a `max N records` bound it is a 413 `txn-too-large` with `scope` `cross`, `grant` `txn scope
cross` and `limit` N, and over the server's own limits (`txn_limits.max_records`, `max_bytes`) a 413
with `scope` `server` and the `limit`. The standard members keep their meaning; a member a problem does
not have is absent. The same document is the body of the native protocol's ERROR and of a
tool call's error. Test: `open/crates/oliviadb-server/tests/native_problems.rs`.

A delete or a key change that is refused because a dependent node is hidden from the profile's
`rows` rules is a 403 with `reason` `dependents-hidden`; it names nothing of that node.

#### What a refusal does not name

A refusal of a write (403, 409, 422) names a node only when the request named it or the caller may
read it (a `get` grant and the `rows` rules of the profile). Otherwise the status and `reason` are
the same, `detail` says `a node you may not read` in place of the path, and the member that held it
(`existing`, `target`, `cycle`) is left out. A node the request named stays: a delete of
`Customer/C1` that is refused because a node you may not read refers to it still answers `target`
`Customer/C1`. So do not build a retry on `existing` for a caller that
cannot read the node. A node that is named because a field links it to the request (the holder of
a unique value, a referring record, a step of a cycle) is named only when the caller also sees that
field in clear, or wrote it in this request: with the field masked, its name would tell the value.
Either send the write with an
[idempotency key](schema-language.md#idempotency-keys), and the repeat answers `"replayed": true`,
or insert at a key that only this write uses: 409 `exists` for the path you sent then means that
your first attempt stored it. From MCP (`aggregate_txn`) and the Redis facade, which take no
idempotency key, use the second way.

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

### The shape of a collection

Listings, `batchGet`, `lookup`, `find` and the memory `facts/list` name their collection `nodes`,
`results` and `facts`. `?shape=v2` (or `Accept: application/vnd.oliviadb.v2+json`) answers the same
data under one member, `items`, with `next` where the route pages; a lookup's `root` is `node`. The
default is the old shape, with a `Deprecation: true` header. `shape` is accepted on those routes only (the `GET /v1/aggregates/{path}` route is one of them whatever
the path ends with: on a node read, a tree or a count, which have no collection to name, it is read and
changes nothing, as `Accept` does; `GET /v1/changes` refuses it as any other parameter);
any value but `v1` and `v2` is 422. Over the native protocol the request parameter `shape` does the
same for FIND, BATCH_GET and the facts request (an answer sent as JSON). A GET listing or a LOOKUP that
gives `shape` is answered as JSON in the shape asked for, not in row form, as one that gives `count` is. See [moving to 0.6](migration-0.6.md).

### What a key reads and writes

`GET /v1/data/catalog` (read scope) says, for the key's profile, what it can do with each node
type under `aggregates[].types[]`. A client reads it once, before its first call: a field the
profile does not show is then an error at start, not a value that looks absent later. Capability
`catalog.fields`.

| member of a type | holds |
|---|---|
| `fields` | the fields a read shows; no `fields` member: the profile only writes the type |
| `masked` | those shown as a mask |
| `partial` | those that some reading grant leaves out, for example shown by `get` and not by `list` |
| `writable` | the fields it may write: all where it may insert, else those an `update` grant names |
| `rows` | `true`: `rows` rules hide some nodes, so "not found" may mean "not shown" |

A type that no grant of the profile covers is not listed, and a field the profile neither reads
nor writes is nowhere in the answer. The catalog also has `idempotency_keep`, the time the
server keeps the result of an idempotency key, when the profile declares `idempotency keep`;
without it a key is refused with 422 `reason` `idempotency-not-kept`.

In the answer to a read, a field the profile does not show has no member in `fields`; a field
that is absent from the node has the member with `null`.

A server before 0.7.1 has none of this: check `GET /v1/capabilities` for `catalog.fields`.

## Authentication

An `admin` key works for the whole server, whatever its tenant: never give one to a tenant or an agent
([what it sees and does](identity-access.md#admin-keys)).

* OAuth 2.1 bearer JWTs: RS256, PS256, ES256, EdDSA against the issuer's JWKS (a file, or its
  URL fetched in the background with refresh by cache lifetime, a fetch on an unknown `kid`,
  the last good set for a bounded time and then refusal: [operations](operations.md#rotate-keys-and-certificates)); `iss`,
  `aud` (this server's resource indicator, RFC 8707), `exp`, `nbf` (60 s leeway); `alg:
  none` and critical headers refused. Token exchange (RFC 8693): `act.sub` is the agent
  (principal), `sub` the user; configured claims become user attributes for row
  predicates; scopes `oliviadb.read`, `oliviadb.write`, `oliviadb.admin` become profiles; tenant from a
  configured claim.
* API keys (development, Mem0-style clients): `Authorization: Bearer <key>` or `Token
  <key>`, configured as SHA-256 digests (`oliviadb-server --hash-key`) with a fixed identity,
  compared in constant time.
* A service acts for its end users on one connection: [on behalf of](#on-behalf-of-an-end-user).
* TLS 1.3 only (rustls); plain HTTP is refused unless the listener is on loopback.
* A credential that does not authenticate is answered (401) after a back-off per client
  address: 100 ms, doubling per further failure up to 5 s, forgotten after 10 minutes
  without one (shared with the native protocol's listener). A successful authentication does not
  reset the count, and clients behind one address (a NAT, a reverse proxy, Docker Desktop's port
  publishing) share it, so a test suite that tries wrong keys can wait up to 5 s per 401 for 10
  minutes. A request with a correct key is not delayed.
* Audit: one JSON line per request (identity, user, method, route, status,
  `traceparent`, which is echoed).

### On behalf of an end user

A service with many end users (a teller front end, an API gateway) does not need one client and
one connection per user. It authenticates once with its own API key and sends the end user's
token with each request in the header `OliviaDB-On-Behalf-Of` (the native protocol: the request
parameter `on-behalf-of`). The request is then the user's: the profile named by the user's
principal, the user's attributes (`rows Customer where branch = $user.branch`) and tenant apply,
not the service's.

The service key must allow it, with `act_for`, the principals it may act for (the `for service`
names of the profiles). A key that lists any has an `id`:

```json
"api_keys": [{"id": "teller-gateway", "sha256": "...", "tenant": "acme", "principal": "gateway",
              "scopes": ["read", "write"], "act_for": ["teller"]}]
```

```text
GET /v1/aggregates/Customer/C1
Authorization: Token <service key>
OliviaDB-On-Behalf-Of: Bearer <end user's JWT>
```

* The token is verified as an `Authorization` token is (signature, `iss`, `aud`, `exp`). A token
  that does not validate is a 401. A key without `act_for`, a user whose principal is not in the
  list, or a user of another tenant than the key is a 403. Only an API key can act for others.
* The rate limit is the service's (one quota for all the users it acts for). The audit line has
  the user's `principal` and `user` (the token's `sub`) and the service's `key` id, `auth` is
  `on-behalf-of`; the `txn` audit entry has the key too.
* A change stream or watch opened on behalf of a user keeps that identity; the service key and the
  user's token are checked again as the stream goes on, so a revoked key or an expired token ends it
  with a 401. On the native protocol a stream keeps the identity it opened with and the token is
  verified when its request starts.
* Without the header the request is the service's own, under the service's profile.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, let my gateway key act for the teller profile: add act_for to
    its API key, and send each teller's token in OliviaDB-On-Behalf-Of, so that the
    `rows ... where branch = $user.branch` rule of the teller profile applies per request.
    ```

The behaviour is tested by `open/crates/oliviadb-server/tests/on_behalf_of.rs` (a service key,
two tellers of different branches, the refusals and the audit line).

**Try it.** One gateway key acts for two tellers of different branches. The examples run in CI, in
order, as the group `guide-actfor`; the signing key stands in for your identity provider's, and the
server listens on plain HTTP on a local port, for a trial only.

<!-- test: guide-actfor/bank.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  branch: string(4)
  name: string(40)
}

profile loader for service "loader" {
  insert Customer
  get Customer/{id}
}

profile teller for service "teller" {
  rows Customer where branch = $user.branch
  get Customer/{id}
}
```

<!-- test: guide-actfor/00-server.sh -->
```sh
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out idp.key 2>/dev/null
openssl pkey -in idp.key -pubout -outform DER -out idp.pub.der 2>/dev/null
python3 - <<'PY'
import base64, json

def tlv(buf, pos):
    pos += 1
    n = buf[pos]; pos += 1
    if n & 0x80:
        k = n & 0x7f
        n = int.from_bytes(buf[pos:pos + k], "big"); pos += k
    return buf[pos:pos + n], pos + n

spki, _ = tlv(open("idp.pub.der", "rb").read(), 0)
_, pos = tlv(spki, 0)
bits, _ = tlv(spki, pos)
rsa, _ = tlv(bits[1:], 0)
n, pos = tlv(rsa, 0)
e, _ = tlv(rsa, pos)
b64u = lambda b: base64.urlsafe_b64encode(b.lstrip(b"\x00")).rstrip(b"=").decode()
json.dump({"keys": [{"kty": "RSA", "kid": "k1", "alg": "RS256", "n": b64u(n), "e": b64u(e)}]}, open("jwks.json", "w"))
PY
h() { printf '%s' "$1" | oliviadb-server --hash-key -; }
cat > config.json <<EOF2
{"listen": "127.0.0.1:8080", "dir": "data", "schema": "bank.olv", "audit_log": "audit.jsonl",
 "jwt": {"issuer": "https://idp.example", "audience": "http://127.0.0.1:8080", "jwks_file": "jwks.json",
         "attr_claims": {"branch": "branch"}},
 "api_keys": [
  {"sha256": "$(h loader-key)", "tenant": "acme", "principal": "loader", "scopes": ["read", "write"]},
  {"id": "teller-gateway", "sha256": "$(h gateway-key)", "tenant": "acme", "principal": "gateway",
   "scopes": ["read", "write"], "act_for": ["teller"]},
  {"id": "plain", "sha256": "$(h plain-key)", "tenant": "acme", "principal": "plain",
   "scopes": ["read", "write"]}]}
EOF2
cat > bank.env <<'EOF2'
OLIVIADB_URL=http://127.0.0.1:8080
# token BRANCH: a signed token of a teller of that branch, as your identity provider issues it.
token() {
  python3 - "$1" <<'PY'
import base64, json, subprocess, sys, time
b64u = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
claims = {"iss": "https://idp.example", "aud": "http://127.0.0.1:8080", "sub": "user-" + sys.argv[1],
          "azp": "teller", "branch": sys.argv[1], "oliviadb_tenant": "acme", "scope": "oliviadb.read",
          "exp": int(time.time()) + 600}
head = b64u(json.dumps({"alg": "RS256", "typ": "JWT", "kid": "k1"}).encode())
body = head + "." + b64u(json.dumps(claims).encode())
sig = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", "idp.key", "-binary"], input=body.encode())
print(body + "." + b64u(sig))
PY
}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS http://127.0.0.1:8080/readyz >/dev/null
LOADER_KEY=loader-key
for c in "C1 NRTH Ada" "C2 STH Bo"; do
  set -- $c
  curl -fsS -X POST "http://127.0.0.1:8080/v1/aggregates/Customer/$1" -H "Authorization: Token $LOADER_KEY" \
    -H 'content-type: application/json' -d "{\"fields\": {\"branch\": \"$2\", \"name\": \"$3\"}}" >/dev/null
done
```

<!-- test: guide-actfor/10-on-behalf-of.sh -->
```sh
. ./bank.env
north=$(token NRTH); south=$(token STH)
get() { c=$1 k=$2; shift 2; curl -sS -o /dev/null -w '%{http_code}' "$OLIVIADB_URL/v1/aggregates/Customer/$c" -H "Authorization: Token $k" "$@"; }
# The gateway acts for each teller: the teller's branch decides what the request sees.
test "$(get C1 gateway-key -H "OliviaDB-On-Behalf-Of: Bearer $north")" = 200
test "$(get C2 gateway-key -H "OliviaDB-On-Behalf-Of: Bearer $north")" = 404
test "$(get C2 gateway-key -H "OliviaDB-On-Behalf-Of: Bearer $south")" = 200
# Without the header the request is the gateway's own, under its own principal: no profile for it.
test "$(get C1 gateway-key)" != 200
# A key without act_for may not act for anyone: 403.
test "$(get C1 plain-key -H "OliviaDB-On-Behalf-Of: Bearer $north")" = 403
# A token that does not validate: 401.
test "$(get C1 gateway-key -H "OliviaDB-On-Behalf-Of: Bearer ${north}x")" = 401
# The audit line has the user and the service's key id; `auth` is on-behalf-of.
grep -q '"auth":"on-behalf-of"' audit.jsonl
grep -q '"key":"teller-gateway"' audit.jsonl
grep -q '"user":"user-NRTH"' audit.jsonl
```

Stop the server with `kill $(cat oliviadb.pid)`.


## Change stream (CDC)

`GET /v1/changes` streams the changes of operational data (layer 1) under one or more
paths (`path=` repeated; paths of the path language, as for watches), after `from`
(`start`, `now` (the default), or a record's `position`). Each record is one change the
source applied, as the caller sees it. **`limit`** is the size of one batch: 1 to 1000, default
100. A value outside that range, or not a number, is refused with 422 naming the maximum; a
batch is never silently cut below what was asked. A batch shorter than `limit` means the
stream is caught up; a full one means ask again from its `position`.

**A position that expired.** When a change after `from` is older than the changes the server
keeps (the `history` setting), the answer is 410 `gone` with `reason` `position-expired`,
`position` (the one refused) and `oldest_position` (the oldest one accepted): read the data again
and follow from `now`. This holds for aggregate (`agg_`) and memory (`mem_`) positions alike: a
stream never skips a change without saying so. A position with nothing released after it does not
expire by age, so a new or quiet stream can be resumed at any time. `start` is the oldest change
kept. The client libraries raise the refusal by name; their stream is described in
[typed clients](typed-clients.md#change-streams).

**Start acknowledgement.** An SSE stream opens with `event: started` and `data: {"position": ...}`
(no `id:`): the position the stream starts after, with `now` resolved to the newest change. A write
sent after `started` is on the stream; one committed before it is not (from `now`). On the native
protocol the same is the STARTED frame, sent when HELLO offered `change_started=1` and READY repeated it.
On the native protocol `limit` is the size of one read of the log, as here, and does not end or bound the stream: it goes on until the client cancels (`credit` bounds the frames sent, CAUGHT_UP marks the end of the backlog; spec `native-protocol.md` 3).

**Reading the backlog and stopping.** On the native protocol, HELLO with `change_caught_up=1` (the server
lists `watch.caught-up` in `GET /v1/capabilities`) makes a CHANGES stream send one CAUGHT_UP frame, with the
position to resume from, once it has delivered every change up to the newest change at the time the stream
opened. A client that wants a bounded read of the backlog closes the stream at CAUGHT_UP; changes made after
the stream opened do not postpone it, and a stream that the client cancelled, or whose credit ran out first, has none (spec
`native-protocol.md` 4, "A bounded read of the backlog"). Over HTTP a batch shorter than `limit` is the same signal.

**Refused, not empty.** A path that nothing on this server streams is 422 naming it, with the
aggregates the caller may watch (and `MEMORY`). A database of the `dli` section has no change stream
in this server (the Enterprise replica of layer 1 streams it), and the refusal says so to a caller
whose view reaches it. An `agg_` or `mem_` position newer than the newest committed version is 400
with `reason: "position-ahead"`, `position` and `newest_position`. A consumer gets this after the
server was restored from an older backup: it then starts again from a position of this server. A
restored server that has since written past the old position cannot tell it apart and does not
refuse it, so after a restore reset the consumers' positions.

For a native aggregate, pass a path prefix or use `*` in a key position, for example
`Customer/*` or `Customer/*/Account`. The recursive grant pattern `Customer/**` is not a
request selector; passing it gives 422.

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
* **Catching up.** An SSE stream that starts behind sends batch after batch as fast as the
  client reads; the wait below begins when it has caught up.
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
  change only hidden fields made is not reported). A path that matches no `watch` grant, or
  names no node (a key `*` written as a literal, `%2A`, matches nothing a wildcard would), is
  accepted as it stands and answers no change: the server does not refuse it or say so, so the clients check the part
  they can: the Java, Python, TypeScript and Rust clients refuse a literal `%2A` level
  (with generated code of `oliviadb codegen` 0.5.4 or later, `Customer.any().accounts().any()`
  names the wildcard). Positions are
  `agg_<version>[_<ordinal>]` (after a whole commit, or after one of its records), the
  same on both copies of an HA pair (the journal record ships with the commit), and
  `key` is the same for the same change on both.
* **Agent memory.** `path=MEMORY` (alone) streams agent memory instead
  (`Memory::changes_as`): the claims and episodes each commit of the durable tree wrote,
  changed or deleted, as the caller's viewer and policy see them now: `{"key",
  "position", "kind": "claim"|"episode", "op": "insert"|"replace"|"delete", "id",
  "version", "attr", "text", "status", "valid_from", "valid_to"}`. A consumer keeps the
  latest record per `id`; a delete (an erasure: the subject's key is destroyed, nothing
  of the record can be shown) carries only the id, and goes to the callers that could read the
  record: the visibility and author of the erased version, the attributes and row predicates of
  the caller's policy, and the teams the caller has when it reads the stream. The changes of a
  retracted claim or episode, also the one that wrote it, carry no `text` except for its author
  and for a caller with the `admin` scope; `id` and `status` `retracted` stay, so that a
  consumer drops its copy. A batch ends at
  `limit` records, also inside a commit: positions are `mem_<version>` (after a whole commit)
  or `mem_<version>_<ordinal>` (after one record of a commit that has more), and both are
  accepted as `from`. A position is a server-wide order that moves with every write on the
  server. A position never passes a commit the standby does not hold yet; positions are the
  same on both HA copies (the journal record ships with the commit). Session and scratch
  records are not streamed; positions older than the kept history (`history_ms`,
  CONSOLIDATE) are refused. Memory is outside access profiles.

Tests: `open/crates/oliviadb-memory/tests/operational.rs` (`change_stream`), `open/crates/oliviadb-memory/tests/changes.rs`,
`open/crates/oliviadb-server/tests/native.rs` (`change_stream_decoded_by_layout_and_masked`),
`open/crates/oliviadb-server/tests/http.rs` (`memory_change_stream_over_http`),
and Enterprise tests (SSE and the file sink failing over to the standby).

## Native aggregates

With a schema (`"schema"` in the configuration), `oliviadb-server` and the nodes of a
high-availability pair (`oliviadb-ha-node --memory --serve`) serve the schema's aggregates
natively: the data lives in the server, written and read over this API, under the
callers' access profiles (`spec/schema.md` 6). Code: `open/crates/oliviadb-server/src/native.rs`.

* **Paths** alternate keys and types after the aggregate, as grants are written:
  `/v1/aggregates/Customer/C1/Account/A1`. A key of several parts is its parts separated by
  commas, each percent-encoded (`Txn/2026-01-02T03:04:05Z,1`); a path that ends with a key
  names one node, one that ends with the aggregate or a type lists nodes.
* **A node by its type** ([why](schema-language.md#naming-a-node-by-its-type)). `**` before a type
  name leaves out the levels between: `/v1/aggregates/Customer/C1/**/Account/A1` names the account
  whatever stands between it and the customer. `GET`, `PATCH`, `DELETE`, the operations of a
  transaction (except `insert`) and the native protocol's GET take it; the server finds the node and
  runs the same request on its full path, which the answer names. No match is 404; several are 409
  `reason: "ambiguous-path"` with `candidates`; only nodes the caller may act on are considered. An
  insert and a listing are not this form (422), and more than 1000 nodes of the levels between is
  422 (name the levels). `spec/schema.md` 4.18.
* **Twins.** A node type with duplicate keys or without a key (`ordered`) orders its
  twins by an ordinal (`spec/path-keys.md`): a path names a twin by `<key>~<ordinal in
  hexadecimal>` (its identity, as reads return it) or `<key>@<n>` (the n-th twin with that
  key now, from 0); an unkeyed type's level is `~<ordinal>` or `@<n>` alone. `@<n>` is
  resolved when the request runs and is not a stable reference: twins move when others are
  inserted or deleted. A proposal therefore stores the ordinal of the twin it named at
  submission (the path in its answer shows `~<ordinal>`), and `unchanged` and `check` of
  a transaction, and `position`, refuse `@<n>` (422: name the twin by its ordinal). An insert of a
  path without `~` (or of a path ending with an unkeyed type) adds a twin: at the end
  (`"position": "last"`, the default), at the start (`"first"`), or `{"before": <level>}`
  / `{"after": <level>}` a named twin of the same key. A listing gives twins in key order,
  equal keys in ordinal order. Ordinals are fractional keys and grow where inserts crowd one
  place: appending, prepending and inserting each new twin right after the one just inserted
  add one byte per about 250 inserts; inserting again and again at one fixed place (always after
  the same twin) adds one byte per about 8. Every key of the twin's subtree, every `next`
  cursor and every URL carries the ordinal, a path key beyond 8,192 bytes is refused, and so is an
  insert whose ordinal would pass 1,024 bytes (422 with `limit` 1024, naming the type; about 8,000
  inserts at one fixed place, `docs/limits.md`); a list that is rebuilt at one fixed place is better written in the order
  it is read.
* **Reads.** `GET` a node: `{"path", "type", "key", "fields", "layout", "version"}`;
  `?tree=true` adds its subtree, all of it at the one `version` the answer names (`children` by type, each listing the profile must grant;
  1000 nodes below the requested node (the node itself is not counted), a tree over that is cut and its cut listings named in `next`); `&each=N` (1 to 1000) keeps the first N children of every listing in
  the subtree, in key order (a customer with its accounts and each account's newest 100
  transactions is one request: `?tree=true&each=100`); `&depth=N` (0 to 1000) stops N levels below the node (a node at
  the limit shows no `children`); `?ancestors=true` on a node answers `{"ancestors": [...], "path", "version"}`, the path from the
  root to its parent, root first; `?descendants=true` answers `{"count", "by_type", "complete", "path", "version"}`, the nodes below it that the profile may see
  (`docs/http-examples.md`). A listing that `each` cut is not left
  to a guess: the node carries `"next": {"<listing path>": "<next>"}`, one member per cut
  listing (`"Customer/C9/Note": "~06"`), and no `next` member when nothing was cut. Each value
  is the `next` a plain listing of that type would give after the same last child: pass it as
  `after` to `GET <listing path>?limit=...` (and the tree's `version` as `as_of` where the
  profile allows it) to continue. It is the key's text as the listing prints it: the key
  parts of a keyed type, and for a twin type the ordinal with a `~` in front of it, the key
  parts first when the twin has a key (`~03` for an `ordered` child, `5~03` for a `duplicate`
  child of key 5; not `2~03`); pass it back unchanged (the form is the one `next` of a listing documents
  above). A request and its answer, with a customer who has three notes:

  ```text
  GET /v1/aggregates/Customer/K1?tree=true&each=2
  {"path": "Customer/K1", "type": "Customer", ..., "version": "117765146455638016",
   "children": {"Note": [{"path": "Customer/K1/Note/~02", ...}, {"path": "Customer/K1/Note/~03", ...}]},
   "next": {"Customer/K1/Note": "~03"}}

  GET /v1/aggregates/Customer/K1/Note?limit=2&after=~03
  {"nodes": [{"path": "Customer/K1/Note/~04", ...}], "next": null, "version": "117765146455638016"}
  ```
   The
  native protocol's tree rows carry the same map in the last frame (`cuts`, `spec/native-protocol.md`
  section 6; `open/crates/oliviadb-server/tests/wire.rs`), and the typed clients of the
  other repositories expose it as the listing's page (`Page<Note>` with `next`, continued with
  `after` and the tree's version as `as_of`). A tree over 1000 nodes is cut, not refused: the answer holds
  1000 nodes below the requested node, and `next` names every listing the limit stopped, with the position to continue from
  (an empty text for a listing it stopped before its first child: list it with no `after`; an empty
  `after` is no `after`). A DL/I tree read (`GET /v1/dli/...?tree=true`) is still refused (422) above 1000 segments. **Fetch plan:** `?fetch=Account.Posting(desc,limit=20),Card` on a node reads the node and only the
  children named, at one version (`Type[key]` selects one child): a named type is in `children` even when empty, a
  type not named is absent; `next` names the listings that go on, `selected` those that hold only selected
  children. Each listing is your plain read of it (grants, limits, masks), and only `as_of` goes with it
  (`spec/native-protocol.md` 4.14). `GET` a listing: `{"nodes", "next", "version"}` in key order
  (descending key parts reversed), `limit` (1 to 1000, default 100, within the grant's
  limit), `after` (the `next` of the previous page, or the key of any node of the listing), `prefix` (the first key parts), `to`
  (through these first key parts: the listing ends before the first node whose first key
  parts sort after them in listing order, so `after` and `to` together read a key range, a
  week of transactions for instance). `?as_of=<version>` reads as of a version when the profile says `as_of allowed`. A version is the commit time in milliseconds since 1970 shifted left by 16 bits, with a counter in the low bits (`(ms << 16) | 0xFFFF` is the newest version at or before the millisecond `ms`): a version whose time has passed with no commit since is answered with the newest state (the state at that time), and only a version of a time still to come is 412 `not-yet-visible`; a version older than the history kept is 410, with `oldest_version` and `oldest_time`. LOOKUP and FIND take `as_of` too (not through an `async` index: 422); text and vector search read the newest state only. How long versions are kept is the schema's [`history`](schema-language.md#how-long-history-is-kept). **`as_of` also takes an RFC 3339 time** (`as_of=2026-11-30T23:59:59Z`, with an offset or `Z`; the same in `batchGet`'s `as_of`, in a listing and in SQL `AS OF TIMESTAMP`, which also takes a parameter `$1`): the server converts it to the newest version of its millisecond, so "as of 23:59:59" is what a reader saw then, and a time that has passed with no commit since is the newest state. A time still to come is 412 `not-yet-visible` with `retryable: true`, a problem type of its own (not `precondition-failed`): ask again once it has passed. The server first waits for the moment to arrive on its own clock, at most one second, so a client's "now" a few milliseconds ahead of the server's clock gets the newest state on the native protocol as well as over HTTP. Text that is neither digits nor a time is 400. The `version` of a `batchGet` answer is a string, as in every other answer.
  **`next` is the text of the last key shown**, in the form the path uses for that level
  (key parts separated by commas, percent-encoded; `~<ordinal>` for an ordered twin, such as
  `~04`; `<key>~<ordinal>` for a twin with a key), and `null` when the listing ended. It is a
  documented form, not an opaque cursor: `after` takes that text for **any** node of the
  listing, so a caller may build it from the key of a node it knows (`after=A-0041`) and
  continue from there. The text must name the level the listing is of: `after=06` on a type without a
  key is refused with 422 (`name a node by ~ordinal or @position`). Page with `after`
  and, to see one version of all pages, `as_of` the first page's `version`.
* **Several nodes at once.** A page of records that each name another record (a `ref` field)
  costs one request per target if each is read alone: 101 round trips for a page of 100
  accounts and their customers. `POST /v1/aggregates:batchGet` reads up to 100 nodes (10 with
  `tree`) in one snapshot: `{"paths": ["Customer/C1", "Customer/C2"]}` answers
  `{"version": ..., "results": [{"path": "Customer/C1", "status": 200, "node": {...}},
  {"path": "Customer/C2", "status": 404, "error": {...}}]}`, one item per path in the order
  asked. Each item is what the single read would answer: the profile's grants, row rules and
  masks apply per path, and a path that is refused or missing fails alone, with its own
  status and problem document. Native route `BATCH_GET`, MCP tool `aggregate_batch_get`;
  `spec/native-protocol.md` 4.4. Test: `open/crates/oliviadb-server/tests/mcp_data.rs`,
  `wire.rs`. A page's targets: list, collect the distinct `ref` values (a ref holds the target's
  key below where the reference starts, so build the target's path from it), read them in one
  batch (the listing's `version` as `as_of` where the profile allows it). See [Designing aggregates: pitfalls](design-pitfalls.md#n1-across-aggregates).
* **Values** are shown as `oliviadb_schema::codec` decodes them: strings without their padding,
  decimals as strings at their scale (`"100.50"`), dates `YYYY-MM-DD`, timestamps
  `YYYY-MM-DDTHH:MM:SS.ffffffZ`, bytes in hexadecimal, enum members by name, integers as
  numbers (beyond 2^53 - 1 as strings), versions likewise. Writes take the same forms
  (decimals also as JSON numbers, read without rounding; timestamps with an offset). A `float64`
  holds a finite number: JSON has no NaN or infinity, and a write that names one (a string such as
  `"NaN"` or `"Infinity"`) is refused with 422 ("a number expected").
* **References.** A `ref` field holds its target's levels below where the reference
  starts (`ref Merchant`: the merchant's key; `ref ../Account`: the account's key under
  the same customer; levels separated by `/`, a twin by `~<ordinal>`), or `""` for none.
  A write checks that the target exists (422 otherwise) and stores the value in its
  canonical form. When a node goes (with its subtree), every node that refers to it is
  found through a reference index in the same transaction and its field's `on delete`
  rule applies: `restrict` (the default) refuses the delete (409, naming the referrer; members `target` (the node kept), `existing` (the referrer) and `field`, without those the caller [may not be told](#what-a-refusal-does-not-name)),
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
  (records rows hide are left out); a page is 100 hits by default (`limit`, 1 to 1000), and a page that does not end the index has a `next` to send back as `after`: a client that wants every hit follows it until there is none (the typed clients' `lookup` of an index that is not unique does, the Rust one since 0.5.4); for an asynchronous index also `applied_through` (the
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
  characters a token). It reads the tenant's nodes of the aggregate at each call: at most
  100 000 nodes and 64 MiB of keys and values. The read stops at the first limit it passes
  (one entry beyond it), so memory and bytes read stay bounded however large the aggregate is,
  and the answer is 501. This route ranks by reading and does not use an index. A large
  aggregate does not belong in the payment path of a search: declare a
  [text index](full-text-search.md) and search it with `POST /v1/text-search/<index>`, or use
  `find`, `lookup` or a vector index.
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
  sum beyond its precision refused with 422); `DELETE` deletes the node and its
  subtree. `POST /v1/txn` with `{"ops": [{"op", "path", "fields"}...]}` runs several as one
  transaction, all or none. Besides `insert`, `update` and `delete` it takes `put` (a
  replacement when the node exists, an insert when not, each under its own grant), `delete`
  with `"if_exists": true` (a missing node deletes nothing) and `unchanged` with `"since":
  <version>` (a precondition needing `get`: 412 `precondition-failed` when the node's
  stored value differs from its value at that version, 410 when the version is older
  than the history kept; a transaction that names a version older than the history kept is
  declared 410 in the OpenAPI document). A member a write body does not take (`postion`, `feilds`) is
  refused by name with 422 and writes nothing, on `POST/PUT/PATCH /v1/aggregates/...`, in the
  operations of `POST /v1/txn` and on every state and memory route (`unknown argument ...`),
  never ignored.

  **Conditional writes** (RFC 9110 8.8.3 and 13.1). A read of one node, with no query
  parameters, carries an `ETag`: a validator of the node as that caller reads it (its
  fields, masked as the profile says), not of the read `version`, which moves with every
  commit anywhere. A write to a node takes `If-Match` with that tag (strong tags only) or `*`,
  and `If-None-Match: *`. `If-Match` holds only while the node exists and is still that
  representation, `If-None-Match: *` only while it does not exist; otherwise the answer is 412
  `precondition-failed` and nothing is written. The check runs inside the write's
  transaction, so a concurrent change cannot slip between check and write; `If-None-Match:
  *` on `POST` is an idempotent create. A caller that conditions a write on a node needs the
  node's `get` grant (403 without it). `If-Match: 1`, a weak tag, or both headers together
  are 422. The conditions apply to the node routes, not to the operations of `POST /v1/txn`
  (use `unchanged` and `check` there).
  `add` is refused (403) on a field the caller does not see in clear (masked, or not in its `get`
  grant), since the check of the sum's range would tell its value.
  An `update` with `add` answers the new values of the fields it added to (`"values": {"next_seq": 7}`,
  the ones the caller's profile shows unmasked), and `"as"` names them for the operations after it in
  the same transaction: `{"op": "update", "path": "Account/A-1", "add": {"next_seq": 1}, "as": "s"}`
  (one added field; with several, `"as": {"s": "next_seq"}`) and then `{"op": "insert", "path":
  "Account/A-1/Entry/$s", ...}`: a path segment that is exactly `$s` is the bound value's text, and so
  is one key part of a segment of several, after a comma (`Account/A-1/Txn/2026-01-02T03:04:05Z,$s`
  for a child `Txn [posted: timestamp desc, seq: int64]`; a literal key part that starts with `$`
  is written `%24`). A sum that does not fit the field's type (a decimal over its precision, an
  integer over its width) is a 422, not a 400, and nothing is
  written. `as` reads the value it binds (the next path holds it): a key without the read scope is
  refused with 403, before anything is written; use a key with `read`, or give the new node an id
  of your own (a UUIDv7) instead of a counter.
  The last key part of a type declared `auto per_parent` is assigned by the server when the path
  of an `insert` ends with `+` (`Account/A-1/Posting/+`, `Entry/A-1,+`; schema-language.md,
  "Keys and times the server assigns"): the answer's `path` has the value; a refused transaction
  takes none, and a field declared `auto commit_time` is written with the server's time, one value
  for the whole transaction (422 when the request gives it). `"returning": true` (or field names) on that insert
  answers `values` with what the node was written with, the time included, so no second read is needed.
  `"idempotency_key"` in the body of `POST /v1/txn` (1 to 255 characters, counted as characters, not bytes of UTF-8; the profile must say
  `idempotency keep <duration>`, else 422) makes a repeat of the request within that time answer the
  stored `results` with `"replayed": true` and write nothing; the first answer has `"replayed": false`;
  the same key with another request is 409 `idempotency-conflict` (schema-language.md, "Idempotency
  keys"). The key may also be the header `Idempotency-Key` (native protocol: the request parameter
  `idempotency-key`); a replay's `version` is the one the request committed at. `POST`, `PUT`,
  `PATCH` and `DELETE` of one node take the header the same way (sharing the same storage,
  answers, `values` when `returning` is set, and 409 conflict checks as `POST /v1/txn`), and their
  answer has `replayed`. Sending `Idempotency-Key` (or the native `idempotency-key` parameter) to a
  route that does not support idempotency keys is refused with 400 naming the header, never
  silently ignored.
  `{"idempotency_key": "...", "lookup": true}` (no `ops`) asks for a key's stored result without
  writing: the replay, 409 `in-progress` (retryable) while a request with the key runs, or 404
  `not-found` (capability `txn.idempotency-lookup`; schema-language.md, "Idempotency keys").
  The stored results
  of a transaction that touched a data subject are sealed under that subject's key: after the
  subject is erased a repeat still answers 200 with `"replayed": true`: the request was committed
  and is not run again. It then has `"erased": true`, `"results_omitted": true` and results without
  `value` and `values`; the request can only be compared by its operations and paths (`"request_compared":
  false`; another path is still 409). Answers stored by 0.6.8 and before lose their values, the same way,
  at the first erasure, and are then compared by the number of operations only (copies in the log and backups made then stay as they
  were; expire them on your retention schedule). Expired results are deleted by maintenance.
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
  or `le`: numbers by value (a decimal at the field's scale at most), strings by their text, dates
  as days (`YYYY-MM-DD`) and timestamps as instants (RFC 3339 date-time: any fraction of up to
  nine digits, `Z` or an offset, so `2026-12-15T16:03:06+01:00` is `15:03:06Z`; a bound
  `...05Z` is before a stored `...05.311754Z`), and a value that is not a date or a timestamp
  is 422 (also in the `where` of a listing), a boolean, an enum member,
  bytes and a reference only with `eq` and `ne` (422 otherwise). All members of one `where`
  must hold; several comparisons of one field (`{"amount": {"ge": "1.00", "lt": "5.00"}}`),
  `and`, `or` (arrays of condition objects) and `not` work as in the `where` of a listing
  ([queries](queries.md)); a failed `or` or `not` is 412 with the member `where`, the whole condition. A transaction of `check` operations alone writes nothing: it answers `"version": 0`. A check reads the node as the transaction sees it, after the operations before
  it, needs the `get` grant, refuses a field the profile masks or does not show (403: the
  answer would tell its value), and answers 404 for a node that is missing or that rows hide.
  It needs no `since` version, so no read before it. Writes of the same transaction after it
  are not applied when it fails.
  `update`, `put` and `delete` also take `where`, `after`, `if_version` with `scope` and (update, put)
  `returning`: conditions and a version guard stated in the operation itself, refused as 412
  `condition-failed` with the operation and the condition named (`op_index`, `condition`); see
  [Conditions on a write](write-conditions.md). `GET /v1/capabilities` lists what the server supports.
  `returning` writes each value as a read of the node does, not as the request gave it: an integer
  above 2^53 - 1 is a decimal string, a `decimal(10, 2)` given as `"1.5"` is `"1.50"`.
  `returning` reads: a key without the read scope is answered only the values its `fields` gave, a
  named field beyond them is 403, and the answer holds no result of `add`. `as` and a condition on a
  stored value (`where`, `after`, `require`, `check`) need the read scope too (403).
  Every write is an optimistic transaction (`oliviadb_core::otx`):
  serializable, retried on a conflict, pessimistic after three; a lock not granted in 5 s
  is 503 (retryable). Under `txn scope aggregate` (the default) a transaction writes one
  aggregate record (the aggregate and its root key), otherwise 403; under `txn scope cross`
  any records the profile may write, at most `max N records` (or the server's default, 100)
  of the aggregates `on (...)` names, otherwise 413 `txn-too-large` or 403. Every transaction
  writes at most the server's `txn_limits.max_bytes` (4 MiB; 413); `"txn_limits": {"default_records", "max_records", "max_bytes"}` sets the bounds (100, 256, 4 MiB; a `default_records` not written is at most `max_records`), and `"cross_txn": false` makes the server refuse to start with a profile that says `txn scope cross`. A committed transaction of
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
  principal with the `admin` scope confirms at `POST /v1/admin/confirmations/{nonce}` (as for
  `memory_erase_subject`), and the same request with `request_state` then deletes the record, its index and reference entries in one
  transaction (no reference stops an erasure; referrers keep a reference to nothing),
  then destroys the key: every copy of the record's data, in history and logs and in backups made after
  the erasure, is unreadable from then on (a backup of the keys taken earlier still holds the key:
  expire such backups on your retention schedule). The same transaction records the erasure
  as under way (the tenant, the aggregate and the subject's key, until the key is destroyed
  and the proposals are scrubbed): a server that starts with one recorded completes it before
  it serves, also after a restore, and logs a line when it takes it up and when it ends; an
  answer that completed an earlier erasure has `"finished_interrupted": true`. Reads as of an earlier version find nothing; the change
  stream reports the record's nodes as deleted with `"erased": true` and no fields, with the node's `path`, `type` and `node_key` (over the native protocol too: the frame has no node to carry them, so they follow `parent`, spec `native-protocol.md` 6.2): a consumer that resumes from a position before the erasure reads this record, takes the position and goes on.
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
  A repeat with `confirm` other than `true`, or with `inputResponses`, is 422 and erases nothing.

Tests: `open/crates/oliviadb-schema/tests/codec.rs` (bytes written out by hand),
`open/crates/oliviadb-server/tests/native.rs` (reads, writes, profiles, transactions, the
change stream, decoding by the writer's layout after a schema change),
`open/crates/oliviadb-server/tests/native_more.rs` (twins, references and their rules, history),
`open/crates/oliviadb-server/tests/bank.rs` (`spec/schema/examples/bank.olv` under its `teller`
and `kyc_agent` profiles: everything above at once),
and an Enterprise test (a pair: the standby refuses, failover,
the same change stream on the other node).

## Try the write and read features of 0.6

A server and a small ledger to run the requests of this page that the first example does not
reach: keys and times the server assigns, an idempotency key, a read as of an instant, the start
of a change stream, and the `v2` shape of a collection. The examples run in CI, in order, as the
group `guide-ledger`; they use plain HTTP on a local port, for a trial only.

<!-- test: guide-ledger/ledger.olv -->
```text
schema ledger version 1

aggregate Account {
  key number: string(20)
  owner: string(40)
  balance: decimal(18,2)

  child Posting [seq: int64 auto per_parent] unique {
    posted: timestamp auto commit_time
    amount: decimal(18,2)
  }
}

profile app for service "app" {
  consistency strong, as_of allowed
  get    Account/{number}/**
  list   Account limit 100
  list   Account/{number}/Posting
  insert Account
  insert Account/{number}/Posting
  update Account/{number} fields(balance)
  idempotency keep 7d
  watch  Account/**
}
```

<!-- test: guide-ledger/00-server.sh -->
```sh
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data", "schema": "ledger.olv",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)",
               "tenant": "demo", "principal": "app", "scopes": ["read", "write"]}]}
EOF
cat > ledger.env <<'EOF'
OLIVIADB_URL=http://127.0.0.1:8080
KEY="Authorization: Token $(cat api-key)"
JSON='content-type: application/json'
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server.log" >&2; exit 1
```

**Server-assigned keys and times.** `+` as the last key part of an `insert` takes the next
number of that parent; `posted` is written by the server, one value for the transaction.

<!-- test: guide-ledger/10-auto.sh -->
```sh
. ./ledger.env
curl -fsS "$OLIVIADB_URL/v1/txn" -H "$KEY" -H "$JSON" \
  -d '{"ops": [{"op": "insert", "path": "Account/A-1", "fields": {"owner": "Ann", "balance": "0.00"}},
               {"op": "insert", "path": "Account/A-1/Posting/+", "fields": {"amount": "5.00"}},
               {"op": "insert", "path": "Account/A-1/Posting/+", "fields": {"amount": "7.00"}}]}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert [r["path"] for r in d["results"]] == ["Account/A-1", "Account/A-1/Posting/1", "Account/A-1/Posting/2"], d'
curl -fsS "$OLIVIADB_URL/v1/aggregates/Account/A-1/Posting" -H "$KEY" \
  | python3 -c 'import json,sys; n=json.load(sys.stdin)["nodes"]; assert [x["key"]["seq"] for x in n] == [1, 2] and n[0]["fields"]["posted"] == n[1]["fields"]["posted"], n'
# Giving the server's own time is refused: 422.
test "$(curl -sS -o /dev/null -w '%{http_code}' "$OLIVIADB_URL/v1/txn" -H "$KEY" -H "$JSON" \
  -d '{"ops": [{"op": "insert", "path": "Account/A-1/Posting/+", "fields": {"amount": "1.00", "posted": "2020-01-01T00:00:00Z"}}]}')" = 422
```

**Idempotency key.** The same request with the same key writes nothing the second time and
answers the stored results; another request under the key is 409.

<!-- test: guide-ledger/20-idempotency.sh -->
```sh
. ./ledger.env
post() {
  curl -sS -w '\n%{http_code}\n' "$OLIVIADB_URL/v1/txn" -H "$KEY" -H "$JSON" -H 'Idempotency-Key: post-1' \
    -d "{\"ops\": [{\"op\": \"insert\", \"path\": \"Account/A-1/Posting/+\", \"fields\": {\"amount\": \"$1\"}}]}"
}
post 1.00 | python3 -c 'import json,sys; b,c=sys.stdin.read().rsplit("\n",2)[:2]; d=json.loads(b); assert c == "200" and d["replayed"] is False and d["results"][0]["path"].endswith("/Posting/3"), (b, c)'
post 1.00 | python3 -c 'import json,sys; b,c=sys.stdin.read().rsplit("\n",2)[:2]; d=json.loads(b); assert c == "200" and d["replayed"] is True and d["results"][0]["path"].endswith("/Posting/3"), (b, c)'
post 2.00 | python3 -c 'import json,sys; b,c=sys.stdin.read().rsplit("\n",2)[:2]; d=json.loads(b); assert c == "409" and d["type"].endswith("/idempotency-conflict"), (b, c)'
curl -fsS "$OLIVIADB_URL/v1/aggregates/Account/A-1/Posting?count=true" -H "$KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["count"] == 3'
```

**Read as of an instant.** `as_of` takes a version, or an RFC 3339 time: the state at that time.

<!-- test: guide-ledger/30-as-of.sh -->
```sh
. ./ledger.env
sleep 1
then=$(date -u +%Y-%m-%dT%H:%M:%SZ)
sleep 2
curl -fsS "$OLIVIADB_URL/v1/txn" -H "$KEY" -H "$JSON" \
  -d '{"ops": [{"op": "update", "path": "Account/A-1", "fields": {"balance": "12.00"}}]}' >/dev/null
curl -fsS "$OLIVIADB_URL/v1/aggregates/Account/A-1?as_of=$then" -H "$KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["balance"] == "0.00"'
curl -fsS "$OLIVIADB_URL/v1/aggregates/Account/A-1" -H "$KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["balance"] == "12.00"'
```

**Start of a change stream.** The stream opens with `event: started`; a change committed after
it is on the stream, one before it (`from=now`) is not.

<!-- test: guide-ledger/40-started.sh -->
```sh
. ./ledger.env
curl -sS -N -m 4 "$OLIVIADB_URL/v1/changes?path=Account&from=now" -H "$KEY" -H 'Accept: text/event-stream' > sse.txt || true &
sleep 1.5
curl -fsS "$OLIVIADB_URL/v1/txn" -H "$KEY" -H "$JSON" \
  -d '{"ops": [{"op": "update", "path": "Account/A-1", "fields": {"balance": "13.00"}}]}' >/dev/null
wait
test "$(head -1 sse.txt)" = "event: started"
grep -q '^data: {"position":' sse.txt
grep -q '"balance":"13.00"' sse.txt
test "$(grep -c '^event: change' sse.txt)" = 1
```

**The `v2` shape.** The same listing under `items`, with `next`; the default shape carries
`Deprecation: true`.

<!-- test: guide-ledger/50-shape.sh -->
```sh
. ./ledger.env
curl -fsS "$OLIVIADB_URL/v1/aggregates/Account/A-1/Posting?shape=v2&limit=1" -H "$KEY" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert len(d["items"]) == 1 and d["next"] == "1" and "nodes" not in d, d'
curl -fsS -D - -o /dev/null "$OLIVIADB_URL/v1/aggregates/Account/A-1/Posting" -H "$KEY" | grep -qi '^deprecation: true'
```

**A conditional write.** A read of one node carries an `ETag`; a write that sends it back in `If-Match`
holds only while the node is as it was read, and `If-None-Match: *` creates a node only while it is absent
(412 `precondition-failed` otherwise, nothing written).

<!-- test: guide-ledger/55-etag.sh -->
```sh
. ./ledger.env
code() { curl -sS -o /dev/null -w '%{http_code}' "$@"; }
tag=$(curl -fsS -D - -o /dev/null "$OLIVIADB_URL/v1/aggregates/Account/A-1" -H "$KEY" | tr -d '\r' | sed -n 's/^[Ee][Tt]ag: //p')
test -n "$tag"
# The tag still holds: the write goes through, and the node has another tag after it.
test "$(code -X PATCH "$OLIVIADB_URL/v1/aggregates/Account/A-1" -H "$KEY" -H "$JSON" -H "If-Match: $tag" \
  -d '{"fields": {"balance": "14.00"}}')" = 200
# The same tag again is stale: 412, and the balance stays.
test "$(code -X PATCH "$OLIVIADB_URL/v1/aggregates/Account/A-1" -H "$KEY" -H "$JSON" -H "If-Match: $tag" \
  -d '{"fields": {"balance": "15.00"}}')" = 412
curl -fsS "$OLIVIADB_URL/v1/aggregates/Account/A-1" -H "$KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["fields"]["balance"] == "14.00"'
# If-None-Match: * on a create: a repeat is refused (412), the node is as the first call made it.
create() {
  code -X POST "$OLIVIADB_URL/v1/aggregates/Account/A-2" -H "$KEY" -H "$JSON" -H 'If-None-Match: *' \
    -d '{"fields": {"owner": "Bo", "balance": "0.00"}}'
}
test "$(create)" = 201
test "$(create)" = 412
```

## DL/I databases

With a `dli` section in the configuration, `oliviadb-server` serves DL/I databases read only:
`GET /v1/dli/<path>` over HTTP and route `0x07 DLI` of the native protocol, answered as
`spec/native-protocol.md` 6.4 describes.

A read answers the current data. It refuses, with 422, `as_of` (a database is read as of a version
only by `GET /v1/bulk/export`, which needs the admin scope), `limit` and `after` on a single
segment, and `tree=true` on a listing.

```json
"dli": {"store": "dli/system", "library": "dli/library", "runtime": "ascii-le",
        "databases": {"PARTDB": "dli/PARTDB"},
        "views": {"acme": {"parts-agent": "dli/PARTVIEW.psb"}}}
```

* `store`: the DL/I system's directory (the one `oliviadb_open` takes); `library`: the DBD and
  PSB sources (`*.dbd`, `*.psb`); `databases` (optional): databases kept in stores of their own,
  as `oliviadb_map_database` maps them; `runtime`: the data's representation, `ebcdic`
  (default), `ascii-be` or `ascii-le`, as the programs that wrote it scheduled their PSBs.
* `views`: for each principal, the file of its view PSB: PSBGEN source (PCB, SENSEG, SENFLD,
  PROCOPT G, O, P or K) with OliviaDB's ROWS and MASK statements
  ([agent data](agent-data.md), "Agent PSBs"). A principal without a view gets 403; a database
  no PCB names, a segment type no SENSEG names, and a segment outside the ROWS predicates are
  not found (404). Fields outside SENFLD are left out; MASK fields show their mask. A segment
  whose key is under MASK is named by a sealed name. A key left out of `SENFLD` still stands in the node's path, as DL/I returns it in the key feedback area; to withhold it, `MASK` it
  ([IMS 15.3 Application Programming](https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Application_Programming.pdf), "Key Feedback Area"; [Database Administration](https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Database_Administration.pdf), "Retrieving segments using field-level sensitivity"). PDATA is
  refused at start. With `mapping`, SENFLD and MASK name fields of the copybook (a card number
  masked to its last four digits for an agent, `MASK ... FIELD=PA-CARD-NUM,HOW=(PARTIAL,4)`) on
  HTTP, MCP (`dli_read`), the native protocol and SQL alike; DL/I programs keep the bytes their
  own PSB grants ([agent data](agent-data.md), "Agent PSBs").
* `randomizers` (optional): the installation's randomizing modules for HDAM and PHDAM
  databases, `{"MODULE": "lib/libmodule.so"}` with the module name of the DBD's `RMNAME=` (or
  `*` for every module not named) and a shared library that exports `oliviadb_randomizer`, or
  `"OLVHASH1"` for OliviaDB's own order of roots. Without an entry for its module an HDAM or
  PHDAM database is refused, naming the module
  ([HDAM and PHDAM root order](integration.md#hdam-and-phdam-root-order-your-own-randomizing-routine)).
  So is a database another module wrote
  ([what to do](operations.md#a-module-that-did-not-write-the-database)).

**The server holds these stores.** At start the server opens the DL/I system and every
store of the databases the views name, and holds each exclusively until it ends (the store
lock, `spec/storage-format.md`, "Store lock"). While it runs, DL/I programs in other
processes cannot open those stores: `oliviadb_open` returns no system, or the schedule of a
PSB that uses one returns no program, and `oliviadb_last_error()` says the store is in use
by the server's process id. Run the batch programs that write the databases, then start the
server on their stores; stop the server before the next batch run. A server does not start
on a store a program holds (it names the holder and exits). A path through the server for
programs that write while it serves is not built yet.

**Damaged data is refused.** A read that meets a stored entry whose path key does not parse by the
DBD (`bad-path-key`, what a path insert of 0.6.10 or earlier could leave) answers no data: HTTP, the
native protocol and MCP answer 500 `data-damaged`, SQL the SQLSTATE `XX001`, as a DL/I call answers
`AO`. The message names the database and the [runbook](runbooks/incidents.md). Records the read does
not meet answer as before. The server does not read every segment at its start; when the last
`oliviadb check` of the store found such damage it left the file `DAMAGED-PATH-KEYS` in the store's
directory, and the server warns of it at its start. A clean check removes the file.

**Paths.** `PARTDB/PART/P00011` is the PART segment whose sequence field is `P00011`; with
`?tree=true` the answer has its children by type (`"children": {"STOCK": [...]}`) in
hierarchic sequence; `PARTDB/PART/P00011/STOCK` lists its STOCK segments (`limit`, at most
1000, default 100; `after` the `next` of the previous page, or the text of a segment to start
after). A listing goes on from where that segment was: one deleted since the page was read is
passed over. A segment type without a sequence
field, or with one that is not unique, gives its segments an ordinal: `NOTE/~01`, `NOTE/~02`
(also `NOTE/[2]` for the second). The ordinal is the twin's position, which a delete before it
moves, so the `next` of such a listing is not a segment text: pass it back unchanged; it serves
the caller and listing it was given to. An ordinal given by hand that names no segment is
refused (422), as is an `after` the sequence field cannot hold. A sequence field whose bytes do not decode is written `x:`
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
                     "grants": {"acme": {"batch-cobol": ["PARTPSB", "PAYPSB"], "parts-api": ["PARTPSB"]}}},
        "views": {"acme": {"parts-agent": "dli/PARTVIEW.psb"}}}
```

* `grants`, `views`: by tenant, then principal ([who an entry is for](dli-quickstart.md#who-an-entry-is-for)).
* `grants`: for each principal (an API key's or a token's), the PSBs it may schedule; a
  principal not named schedules none. A PSB that can change data also needs the `write` scope,
  one that only reads needs `read` ([grants and scopes](dli-quickstart.md#grants-and-scopes)).
* `unix` (optional): a Unix socket where the native protocol is served without TLS, for programs
  on the server's host; its file permissions guard it (authentication still applies).
* `lock_timeout_s` (optional, off by default): a call that waited this long for a lock ends its
  program abnormally with U3310, backed out. Without it a call waits until the lock is granted
  or a deadlock is found.
* A program that has a database record (a GHU and the calls under it) keeps it until it commits, or,
  if it has changed nothing in it, until it moves to another record: another program's get hold of that record waits, so what the first
  one reads is one state of the record.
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

`oliviadb codegen FILE --lang rust|java|ts|python --out DIR [--profile NAME] [--api 2]` writes typed
models and queries on the client of each language (`oliviadb schema client` is the same for one
profile and requires `--profile`); [typed clients](typed-clients.md) shows them on the Get
started schema, the specification's [`sdk-dsl.md`](spec/sdk-dsl.md) defines them. What they send is the requests of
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
1.2 client, plain HTTP refused off loopback. An Enterprise test checks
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
not read tenant-visible documents. In Mem0 `user_id` is the person the memories are about: an
administrator's [subject export and erasure](agent-memory.md#what-an-erasure-reaches) find the
memories of that `user_id` of every principal, with their history and events (an `agent_id` or
`run_id` alone is not a person and is not matched). The caller's state masks apply to all returned values,
including write replies and history. The `memory` mask covers history's `old_memory` and
`new_memory` and withholds the original `input`; the `run_id` mask also covers history's
`session_id`. Masking `created_at` also withholds the date parts derived from it. Filters and
scores use the masked view. Differences: Mem0's LLM extraction (`infer`) is not run,
each user or assistant message is one memory as written; search ranks by the server's
embedder (cosine, `threshold` applies); filters `AND`/`OR`/`NOT`, `in`, `gte`, `lte`, `gt`,
`lt`, `ne`, `contains`, `icontains`, `*` on entity ids, dates, categories and metadata, other
fields refused (400). A value compared with `created_at` or `updated_at` is a time and is compared
as one: `YYYY-MM-DD` (00:00 UTC) or an RFC 3339 date-time (no offset is UTC); anything else,
a number too, is 400 naming the filter (`contains` and `icontains` match the text). Exports, summaries, profiles, projects and webhooks answer 501.
A memory's history is the caller's own: an id the caller has no history of (never added, or
another principal's; the two are not told apart) is 404 `Memory not found`, as Get Memory
answers, and the history of a deleted memory stays, ending with its `DELETE` event.
Evidence: `adapters/mem0-compat` of the `oliviadb-python` repository runs Mem0's own client against OliviaDB (add, search with
filters and thresholds, pagination, get, update, history, delete, delete all, entities,
batch, feedback, expiry, the async client, a wrong key refused).
`DELETE /v1/memories/` takes `user_id`, `agent_id`, `app_id` and `run_id` (`*` for any value, as
Mem0 documents it), and `org_id` and `project_id`, which have no effect. Any other filter,
`metadata` included, is 400 and nothing is deleted.
They are listed in `/v1/openapi.json` (operations `mem0_*`), with open request and answer schemas.

One add takes at most 1,000 messages. It is not one transaction: an add that ends part way (the
answer is an error, or the server stopped) leaves the memories made before, each with its text and
history; a server stopped between the two writes of one memory leaves that one without history.

One add takes at most 1,000 messages. It is not one transaction: an add that ends part way (the
answer is an error, or the server stopped) leaves the memories made before, each with its text and
history; a server stopped between the two writes of one memory leaves that one without history.

## Clients (repositories of their own, Apache-2.0)

| | package | runtime |
|---|---|---|
| Python | `oliviadb-python`: `oliviadb` (`from oliviadb import OliviaDbClient`) | 3.10+, standard library only |
| TypeScript | `oliviadb-js`: `oliviadb-client` (`@olivia-db/client`) | `fetch` (Node.js 22.18+, Deno, Bun, browsers, edge) |
| Java | `oliviadb-java`: `oliviadb-client` (`com.olivia-db:oliviadb-client`) | JDK 17+, `java.net.http`, Jackson |
| Rust | `oliviadb-rust`: crate `oliviadb` (also the runtime of generated Rust clients) | blocking, `ureq` with rustls, `serde_json` |

Each has the memory, state and watch routes as methods (the Rust client also the aggregate
routes; the others reach aggregates through their native-protocol client, [platforms](platforms.md)), problem documents as an exception type with
`retryable` (retried with `Retry-After`), and watch events as an iterator or callback.
Their tests are contract tests in their repositories: each repository's `check.sh` runs
them against a server built from this repository (or its Docker image); `COMPATIBILITY.md`
of `oliviadb-spec` lists which versions work together.

## Not built yet

mTLS client identities, gRPC.
