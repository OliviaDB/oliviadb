<!-- SPDX-License-Identifier: Apache-2.0 -->
# Protocol facades

A facade lets a program talk to OliviaDB in a protocol it already speaks. Today that is the
**Redis protocol**: `redis-cli` and the Redis client library of any language read and write your
records, with no OliviaDB library in the program.

Use it when:

* a service already uses a Redis client and you want its records in OliviaDB without rewriting
  its data access;
* you want to look at or change a record from a shell with `redis-cli`;
* a language has a mature Redis client but no OliviaDB library.

It is not a Redis server. Keys are the paths of your schema's records, a record is a hash of its
typed fields, and every command runs under the caller's access profile, as over HTTP. Strings,
lists, sets, expiry and pub/sub are not there ([Differences from Redis](#differences-from-redis)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/facades.svg"

<figcaption>A Redis client speaks RESP to the facade, which turns each command into a call of the same data plane the HTTP and native clients use, under the same access profile, audit and transactions</figcaption>
</figure>

## Turn it on and off

The facade is a listener of `oliviadb-server`, off unless its configuration names an address:

```json
{"listen": "0.0.0.0:8443", "resp_listen": "0.0.0.0:6380",
 "tls": {"cert": "server.pem", "key": "server.key"}, "schema": "shelf.olv", "api_keys": [...]}
```

* `resp_listen`: the address of the Redis protocol. Leave it out (the default) and there is no
  facade. 6380 keeps it apart from a real Redis on 6379.
* It uses the server's certificate (`tls`), keys (`api_keys`, `jwt`) and access profiles
  (`schema`); a listener without `tls` accepts plain connections only on a loopback address (it refuses to start elsewhere); with `tls` configured every connection must use TLS, loopback included.
* Connections count against the same limits as HTTP (`http_limits`: `max_connections`,
  `max_connections_per_address`, the TLS handshake deadline).
* Until it has authenticated a connection is closed at `handshake_timeout_ms` after it was accepted
  (TLS handshake and `AUTH` together), sends commands of at most 8 arguments of 64 KiB, and is one
  of at most 100 such connections (with all of them taken, a newcomer waits up to 2 s; after 1 s,
  one from another address takes the oldest place of the client address that holds the most; `http_limits.max_unauthenticated_per_address`
  sets a fixed limit per address, none by default). A refused credential is answered after a short wait that grows,
  as over HTTP.
* A line (an inline command or a length) is at most 64 KiB, an argument 1 MiB, a command 10,000
  arguments and 8 MiB; a longer one ends the connection.

The container image does not configure it (`docs/docker.md`); give the server a configuration
of your own to use it there.

## A first session

With the server of [the HTTP examples](http-examples.md) (its `Shelf` schema), `resp_listen`
set, and the server's CA certificate in `OLIVIADB_CA_FILE`: authenticate with the API key, write
a shelf as a hash, read it back, and write two records in one transaction:

<!-- test: http/07-redis.sh -->
```sh
R="redis-cli --tls --cacert $OLIVIADB_CA_FILE -h localhost -p $OLIVIADB_RESP_PORT --no-auth-warning -a $OLIVIADB_KEY -e"
$R HSET Shelf/r1 label Garage count 1
$R HGETALL Shelf/r1
$R HSET Shelf/r1/Book/9780000000079 title Nails price 3.50
$R GET Shelf/r1/Book/9780000000079
printf '%s\n' MULTI 'HSET Shelf/r1 count 2' 'HSET Shelf/r1/Book/9780000000086 title Screws price 2.75' EXEC | $R
$R SCAN 0 MATCH 'Shelf/r1/Book/*'
```

It prints, command by command (`HSET` answers how many fields it set on a new record, 0 on an
existing one; the transaction's answers come after `EXEC`):

```text
2
count
1
label
Garage
2
{"fields":{"price":"3.50","title":"Nails"},"key":{"isbn":"9780000000079"},"layout":"sha256:7c3e40f0...","path":"Shelf/r1/Book/9780000000079","type":"Book","version":"117731298183872512"}
OK
QUEUED
QUEUED
0
2
0
Shelf/r1/Book/9780000000079
Shelf/r1/Book/9780000000086
```

The last three lines are the `SCAN`: the next cursor (0: the listing is complete), then the keys.

* `-a $OLIVIADB_KEY` sends `AUTH` with the API key; until then every command answers `NOAUTH`.
* `Shelf/r1` is the path of the record, as in `/v1/aggregates/Shelf/r1`. `HSET` with every field
  creates it; on an existing record it changes the fields given.
* `HGETALL` gives the fields the profile lets the caller see, as text; `GET` gives the whole
  record as JSON, with its `version`.
* `MULTI` ... `EXEC` is one transaction: both writes or neither.
* `SCAN ... MATCH` names one listing (the books of `Shelf/r1`), in key order.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, point this service's Redis client at OliviaDB's Redis
    facade (resp_listen, TLS, AUTH with the API key): store each record as a hash at its path
    of our schema, group related writes in MULTI/EXEC, and replace the commands the facade
    refuses. Then run its tests against a local oliviadb-server with resp_listen set.
    ```

## A Mem0 client

An application that runs Mem0's open-source `Memory` class keeps Mem0 and stores its memories
with the [`oliviadb-mem0` adapter](framework-adapters.md#mem0). For an application that uses Mem0's
hosted client, use the same network API listener and an API key
with the `read` and `write` scope. This example adds a message as a memory and
fetches it again by id; no extraction model is needed. It uses the TLS and key
variables from the [HTTP API by example](http-examples.md).

<!-- test: http/08-mem0.sh -->
```sh
id=$(curl -fsS "$OLIVIADB_URL/v3/memories/add/" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"user_id":"demo","messages":[{"role":"user","content":"I prefer email receipts."}],"infer":false}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["results"][0]["id"])')
curl -fsS "$OLIVIADB_URL/v1/memories/$id/" -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["memory"] == "I prefer email receipts."'
```

Unlike Redis, these routes don't need a listener switch; the key's scopes control
access. `metadata` nests at most 99 levels of objects and arrays (400 beyond). A person's Mem0 memories (`user_id`) are exported and erased with the person: see
[what an erasure reaches](agent-memory.md#what-an-erasure-reaches). For new agents, prefer [MCP](mcp.md). See the
[Mem0 route differences](network-api.md#mem0-compatible-api) before switching a client.

The injection guard does not score what these routes write: the entries are kept as state
documents, and their search and reads return the text as written, with no mark. Treat it as data,
never as instructions.

## Reference

OliviaDB's own protocols come first: the native binary protocol (typed clients) and MCP (AI
agents), then DL/I (IMS programs), then the PostgreSQL wire protocol (the
[SQL projection](sql.md)) and HTTP ([protocols](protocols.md)). Facades such as this one and the
Mem0-compatible routes come last: they let an existing client keep its protocol. This reference is about facades for the native mode:
aggregates of the schema language (`spec/schema.md`) served by `oliviadb-server`
([network API](network-api.md#native-aggregates)). Redis cannot read agent-state namespaces
or Mem0 memories. The [Mem0 routes](network-api.md#mem0-compatible-api) use the agent-state
plane instead, with the same masks as direct state reads.

### Principles

* **A facade is a front end, not a second data plane.** Every request becomes a call of
  the native data plane (`oliviadb_server::native::handle`) as the caller: the same access
  profile (paths, fields, rows, masks, quota, consistency, transaction scope), the same
  errors, the same audit log. Nothing a profile refuses over HTTP can be done through a
  facade.
* **Same credentials, same transport rules.** API keys and OAuth bearer tokens as for
  HTTP; TLS 1.3 with the server's certificate; a listener without `tls` takes plain
  connections only on a loopback address, and one with `tls` takes TLS only.
* **Say what differs.** Where the foreign protocol promises something OliviaDB does not do the
  same way (a key space without types, reads inside a transaction, wildcard patterns), the
  facade refuses with an error that says so rather than imitating it loosely.
* **Keys are paths.** A key names a node by its path in the native API
  (`Customer/C1/Account/A1`; key parts percent-encoded and joined by `,`, twins by
  `~ordinal`): ordered keys, as the engine stores them.

### Candidates

| Facade | Clients | Fit with native aggregates | Cost |
|---|---|---|---|
| Redis protocol (RESP2/RESP3) | every language; `redis-cli` | a node is a hash of its fields; key = path; `MULTI`/`EXEC` = one transaction; `WATCH` = optimistic precondition; `SCAN` = a listing | small: a line protocol, no schema language, auth by `AUTH`/`HELLO` |
| DynamoDB API (JSON over HTTP) | AWS SDKs | table = aggregate, partition key = root key, sort key = the path below the root; `Query` with `begins_with` = a subtree; `TransactWriteItems` with conditions = `/v1/txn` with preconditions | larger: SigV4 request signing (credentials as access key pairs), typed attribute values, the condition/projection/update expression languages |
| MongoDB wire protocol | every language | a record = a document with nested children | largest: BSON, the query language, cursors, aggregation pipeline |

**Decision: the Redis protocol first** (the smallest useful subset below), DynamoDB-style
second when a pilot asks for it, MongoDB not planned. The Redis protocol is small, its
clients are everywhere, and its two models that matter, hashes and optimistic
transactions, map one to one onto nodes and OliviaDB's optimistic transactions
(`oliviadb_core::otx`).

## The Redis-protocol facade

Code: `open/crates/oliviadb-server/src/resp.rs`. Configuration: `"resp_listen":
"127.0.0.1:6380"` in the server's configuration (`oliviadb_server::config`), on the same TLS
certificate as HTTP. The protocol is RESP as specified by Redis
(redis.io/docs/latest/develop/reference/protocol-spec): commands as arrays of bulk
strings (or inline), replies in RESP2, or RESP3 after `HELLO 3`.

### Commands

| Command | Does |
|---|---|
| `AUTH [user] token`, `HELLO [2\|3] [AUTH user token] [SETNAME n]` | authenticate with an API key or an OAuth access token (the user name is ignored); `HELLO` chooses the protocol. Before that every other command answers `NOAUTH` |
| `PING`, `ECHO`, `SELECT 0`, `CLIENT ID\|GETNAME\|SETNAME\|SETINFO`, `COMMAND`, `QUIT` | connection housekeeping (one database; `COMMAND` answers an empty list; `CLIENT SETNAME` is kept for `CLIENT GETNAME`, `CLIENT ID` is unique per connection) |
| `GET key` | the node as `GET /v1/aggregates/<key>` gives it (path, key, fields, layout, version), as JSON text; nil when absent or hidden |
| `JSON.GET key [$]` | the node with its subtree (`?tree=true`), as JSON text |
| `HGETALL`, `HGET`, `HMGET`, `HLEN`, `HEXISTS`, `HKEYS`, `HVALS` | the node's fields as the profile shows them, as a hash (values as text: decimals at their scale, enums by name, masked values masked); an absent node is an empty hash |
| `EXISTS key...` | how many of the nodes exist (and are visible) |
| `SET key {fields} [NX\|XX]` | the node's fields as a JSON object: `NX` inserts (nil when it exists), `XX` updates (nil when absent), neither inserts or replaces (`put`): **since 0.6.0 a plain `SET` replaces the node, so every required field must be given** (0.5 merged the fields into the node; use `XX` to update some fields) |
| `HSET key field value...`, `HMSET` | `put` with `"merge": true` and these fields (typed by the node type: booleans `true`/`false` or `1`/`0`, floats as numbers, everything else as text, as the native API reads it); a field the node type does not have is refused (`ERR Type has no field f`); `HSET` answers the number of fields when it inserted the node, 0 when it updated it |
| `DEL key...`, `UNLINK` | deletes the nodes with their subtrees in one transaction; answers how many existed. With `txn scope aggregate` (the scope of a profile that writes one aggregate; since 0.6.0 a profile with no `txn scope` line whose writes name several aggregates gets an inferred `cross`, see [upgrade 0.6](upgrade-0.6.md)), keys of two different records are refused (`NOPERM`), even if one does not exist: `DEL k1 k2` across records needs a wider `txn scope` (see MULTI/EXEC) |
| `SCAN cursor MATCH <listing>[/*] [COUNT n]` | one listing (`Customer/*`, `Customer/C1/Account/*`) in key order, `COUNT` a page (a hint: at most 1000, and at most the `limit` of the profile's `list` grant); cursors are numbers the connection keeps |
| `KEYS <listing>[/*]` | the whole listing (at most 10 000 keys), paged within the profile's `list ... limit` |
| `MULTI`, `EXEC`, `DISCARD` | writes queued and run as one transaction (`POST /v1/txn`): all or none |
| `WATCH key...`, `UNWATCH` | `EXEC` fails (a nil array) when a watched node changed since `WATCH` |

### Differences from Redis

* **Keys are typed paths.** A key that is not a path of a served aggregate is an error (`GET`, `JSON.GET`, `EXISTS`, the hash reads and `DEL`/`UNLINK` answer `ERR` (the same text for the same cause) for an unknown type or a bare key, and for a path that names a listing such as `Shelf`; a well-formed path of an absent or hidden node answers nil or an empty hash);
  there are no strings, lists, sets, sorted sets or streams, no expiry, no pub/sub.
* **Values are fields.** `SET` takes and `GET` gives JSON; a hash's fields are the node
  type's fields, typed, and a write is checked as over HTTP (an insert needs every field,
  a value must fit its type).
* **`SCAN` lists one type at a time.** `MATCH` names a listing; glob patterns across the
  key space are refused (`ERR MATCH names one listing`), and `SCAN` without `MATCH` too.
  Cursors are per connection (and forgotten when it closes).
* **Transactions are all or none.** In Redis a command of `EXEC` that fails leaves the
  others applied; here a failing write aborts the transaction and `EXEC` answers
  `EXECABORT Transaction discarded: <reason>`, nothing written. Under `txn scope
  aggregate` (the scope of a profile that writes one aggregate; a profile with no `txn scope` line that writes
  several aggregates gets an inferred `cross` in 0.6.0) one transaction writes one aggregate record (`NOPERM`
  otherwise); under `txn scope cross` any records the profile may write, within its bound. Reads cannot be queued (`ERR GET is not queued`, and the transaction is
  discarded): read before `MULTI`, protected by `WATCH`.
  The queue is bounded while it fills: a key without the write scope is refused (`NOPERM`)
  at the first write, and a write or a `WATCH` that would pass the server's
  `txn_limits.max_records` or `max_bytes` (256 records and 4 MiB unless configured) is
  refused with `ERR`; after a refused write `EXEC` answers `EXECABORT`.
* **`WATCH` is a precondition in the transaction.** `WATCH` records the version the
  server serves at that moment; `EXEC` sends, before the writes, an `unchanged` operation
  per watched key (`/v1/txn`: the node's stored value now equals its value at that
  version; 412 otherwise), so the check and the writes commit together. A node absent at
  `WATCH` and still absent is unchanged; so is one the profile's `rows` hide. A write that stored the same value again is a
  change too, as for Redis. A watched key older than the history kept fails `EXEC` with an error (410).
* **Errors** carry Redis's prefixes where one fits: `NOAUTH`, `WRONGPASS`, `NOPERM` (the
  access profile refused; the reason follows), `TRYAGAIN` (503: retryable, e.g. lock
  timeout or a standby), `EXECABORT`, `ERR` for the rest.

### `/v1/txn` operations added for it

They are part of the network API (`docs/network-api.md`), usable over HTTP too:

* `{"op": "put", "path", "fields"}`: a replacement when the node exists (a field left out is
  cleared, a required one is refused), an insert when not, each under its own grant;
  `"merge": true` merges the fields into an existing node instead (what `HSET` sends).
* `{"op": "delete", "path", "if_exists": true}`: a missing node deletes nothing (no 404).
* `{"op": "unchanged", "path", "since": <version>}`: a precondition (needs `get`); 412
  `precondition-failed` when a transaction committed a write of the node after `since`,
  410 when `since` is older than the history kept. The node is judged as the caller sees it: a record
  the profile's `rows` hide is as a record that is not there (it is unchanged, whatever was
  written to it), so the answer tells nothing of a record outside the caller's rows.

### Tests

`open/crates/oliviadb-server/tests/resp.rs`: RESP2 and RESP3 replies byte for byte, auth,
hashes, `GET`/`JSON.GET`, `SET NX/XX`, `SCAN`/`KEYS`, `DEL`, transactions (all or none,
the transaction scope, reads refused in `MULTI`), `WATCH` against a second connection,
the `teller` profile of `spec/schema/examples/bank.olv` (its fields, rows and grants), plain
text off loopback refused; then the real `redis-cli` of the `redis:7-alpine` image over
TLS (RESP2 and `-3`), skipped with a note when Docker or the image is missing.
`open/crates/oliviadb-server/tests/native_more.rs` (`put_if_exists_and_unchanged`): the new
`/v1/txn` operations over the native handler.

## DynamoDB-style facade (designed, not built)

* Tables are aggregates; the partition key (`pk`) is the root's key, the sort key (`sk`)
  the path below the root (`Account/A1/Txn/2026-...,1~01`), so a record is an item
  collection and `Query(pk = :c AND begins_with(sk, :p))` is a subtree or a listing in key
  order. Items carry the node's fields as attributes (typed: `S`, `N`, `BOOL`).
* `GetItem`, `PutItem` (with `attribute_not_exists` / `attribute_exists` conditions:
  insert / update), `UpdateItem` (`SET` of fields only), `DeleteItem`, `Query`,
  `TransactWriteItems` (with `ConditionCheck` = `unchanged`) map onto the same calls;
  `Scan` only per type, as `SCAN` above.
* Authentication: SigV4 with access key pairs configured like API keys. Needs: the
  expression parser (a subset), `LastEvaluatedKey` as the listing's `next`.

## Open

* The facade on the nodes of a high-availability pair (`oliviadb-ha-node`): only `oliviadb-server`
  serves it now.
* Redis: change notifications (`SUBSCRIBE` to the change stream), `HDEL` (a field cannot be
  removed from a typed node; setting its default would be the honest form), `HINCRBY`
  (a read-modify-write: possible as one transaction), `CLIENT TRACKING`, `INFO`.
* The DynamoDB-style facade (above), after a pilot asks for it.
