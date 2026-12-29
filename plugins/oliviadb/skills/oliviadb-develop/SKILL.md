---
name: oliviadb-develop
description: Build applications on OliviaDB, the hierarchical database. Use when running an OliviaDB server (Docker, binaries or oliviadb dev), connecting to it, creating a database or tenant, writing or changing a .olv schema (aggregates, indexes, access profiles), writing application code in Rust, Java, TypeScript/JavaScript or Python against it (reads of whole trees, writes, transactions, lookups), Spring Boot 3.5 or 4 applications (the starter, DL/I records and repositories), generating typed clients or Java records from DBDs and copybooks, giving AI agents memory (remember, recall, corrections, as-of recall, erasure, MCP, swarm claims, framework adapters, external embedding models), reading data with SQL (psql, JDBC, BI tools), using the Redis or Mem0-compatible interfaces, handling limits (429, 503, 413, cursors) and the security defaults, editor support for .olv files, or testing such code against a live server.
---

# Developing with OliviaDB

OliviaDB stores data as **aggregates**: a root record (a customer) with child records (accounts)
and their children (entries), kept as one ordered key range, so a whole aggregate is read in one
call. Every client works under an **access profile** declared in the schema; the server enforces
it. Docs pages are written as `slug/` and live at `https://docs.olivia-db.com/latest/<slug>/`.

Protocols, in this order (`protocols/`): (1) the **native protocol** through the typed client
(services) and **MCP** (AI agents); (2) **DL/I** (programs written for IMS); (3) **SQL**
(PostgreSQL protocol) and the **HTTP API** (scripts, curl); (4) the Redis facade and Mem0-compatible
routes. New service code uses the native client; HTTP where no client exists and for an HA pair (HTTP only: give the client both nodes' URLs).

Verify each step by running it. Never invent API names: if something is not here, read the docs
page named or the client's source. Query plans: `explain=plan|stats`.

## 1. Run a server

Fastest, for your own machine: `oliviadb dev [SCHEMA.olv] [--dir DIR] [--port N]` (no TLS, one key,
every grant; `first-write/`). Container (ports 8443 HTTPS, 7655 native):

```sh
docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
  -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$PWD/bank.olv:/etc/oliviadb/bank.olv:ro" -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
until [ "$(docker inspect -f '{{.State.Health.Status}}' oliviadb)" = healthy ]; do sleep 1; done
docker exec oliviadb cat /data/api-key > api-key && docker cp oliviadb:/data/tls/server.pem server.pem
```

The image's key is one identity (read, memory); `OLIVIADB_ADMIN_KEY=1` adds an operator key in
`/data/admin-key`; several keys need a configuration (oliviadb-operate). Binary (release archive):

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 -subj /CN=localhost \
  -addext subjectAltName=DNS:localhost,IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE \
  -addext extendedKeyUsage=serverAuth -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"}, "schema": "bank.olv",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)",
               "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

* Scopes: `read`, `write` (every write), `admin`. A `CA:TRUE` certificate is refused. Redirect stdout
  and stderr (a parent waiting on pipes hangs); wait for `/readyz`, never a sleep. Restart to apply
  configuration or schema changes. No schema: aggregate calls answer 404.

## 2. Connect

```sh
export OLIVIADB_URL=https://localhost:8443 OLIVIADB_KEY=$(cat api-key)
export OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT=7655 OLIVIADB_CA_FILE=$PWD/server.pem
export CURL_CA_BUNDLE=$OLIVIADB_CA_FILE SSL_CERT_FILE=$OLIVIADB_CA_FILE NODE_EXTRA_CA_CERTS=$OLIVIADB_CA_FILE
```

Java over HTTP needs a trust store (`keytool -importcert -noprompt -alias oliviadb -file server.pem
-keystore oliviadb.jks`, `-Djavax.net.ssl.trustStore=...`); native connections take the CA file. Header
`Authorization: Token <key>`; a wrong key is 401. TLS 1.3 only (.NET on macOS: `connect/`).

## 3. Databases and tenants

A **database** is one server's `dir` (`/data/state` in the image), one schema each; separate Without a server: the embedded database, temporary or on disk (`open_at` / `openAt`; `embedded-database/`).
applications are separate servers. A **tenant** is a namespace named by an API key (`"tenant"`) or
JWT claim; tenants never see each other's data; nothing to create.

## 4. The schema (`.olv`)

```text
schema bank version 1
aggregate Customer {
  key id: string(12)
  name:   string(80)   pii(name)        // name: type
  branch: string(4)
  kind:   enum { retail = "R", corporate = "C" }
  variant on kind {                        // fields that exist per discriminator value
    retail    { birth_date: date }
    corporate { reg_no: string(20) }
  }
  child Account [number: string(20)] unique {
    currency: string(3)
    balance:  decimal(18,2)
    child Entry [posted: timestamp desc, seq: int32] unique {   // two-part key, newest first
      amount: decimal(18,2)
      ref:    string(32)
      memo:   string(80) optional
    }
  }
  child Card [pan: string(19)] unique { account: ref ../Account }   // ref: checked on write
}
index account_by_number on Customer/Account(number) unique
index entry_by_ref      on Customer/Account/Entry(ref) unique      // `async`: index after commit

profile app for service "app" {             // for service|agent|program "<principal>"
  consistency strong                        // or: follower max_lag 1s; add `, as_of allowed`
  get    Customer/{id}/**
  list   Customer limit 100
  range  Customer/{id}/Account/{n}/Entry by posted limit 100
  update Customer/{id}/Account/{n}  fields(balance)
  lookup account_by_number -> Customer
  search Customer by text budget 2000 tokens
}
profile support for agent "support" {
  rows Customer where branch = $user.branch   // attribute from the key's "attrs" or the JWT
  mask Customer.name partial(4, fixed)         // redact | token | partial(n) | partial(n, fixed)
  get  Customer/{id}/**  except Customer/Account/Entry.memo
}
```

Types: `string(n)`, `text`, `bytes(n)`, `int8..int64`, `uint8..uint64`, `decimal(p,s)`, `date`,
`timestamp`, `bool`, `float64`, `enum {...}`, `ref Target` (`on delete restrict|cascade|keep`), `optional`
after a field. Aggregate options: `subject <root key>` (erasable personal data), `history 7y`,
`placement hash(id) buckets N`, `partition by range(id)`. Full language: `schema-language/`.

* **A transaction is all or none over any records the profile may write.** `txn scope aggregate`
  (default) is one record; `txn scope cross [max N records] [on (A, B)]` several (100 without `max`).
  Agents get `cross` only for `propose` writes. A saga only for work that leaves the database.
* Keep balances and counters as fields changed with `add` in the transaction of the entry. Every
  granted path should be a key range or an index.
* Commands: `oliviadb schema check FILE`, `oliviadb profile check FILE`, `oliviadb schema fmt FILE
  --write` (refused for a file with `//` comments), `oliviadb schema plan NEW --against OLD` (exit 0 accepted, 3 refused).

**Field numbers** are not written: `schema lock FILE` keeps them in `<schema>.lock`; commit it.
**Changing a schema**: edit a copy; add fields; rename with `new: T renamed from old`; never
change keys or a type or remove a granted field (refused). Plan,
then restart with the new file; data changes in the same step: `oliviadb migrate --dir DIR` / `oliviadb schema apply` (`migrations/`). **Code-first** (`code-first/`): Java
annotations (Maven goal `oliviadb:schema`), Rust `#[derive(oliviadb::Node)]`, TypeScript
`@olivia-db/client/schema`, Python `oliviadb.schema` emit the `.olv`; check, plan, deploy the
reviewed file. Never set `OLIVIADB_DEV_AUTO_DEPLOY=1` for the user or near real data. Editors:
`oliviadb-lsp` (language id `olv`, `editors/`).

## 5. Application code

**An application that owns its data: its classes are the model** (0.7.1, per language `sdk2/python/start/`, `sdk2/typescript/start/`, `sdk2/java/start/`, `sdk2/rust/start/`): mark the classes, open `EntityDb`, `repository(T).get/find/find_by/list`, `db.insert/save`, `run_txn` (reads first, then writes; `AlreadyCommitted` is success), declared conditions for rules. No generated code. A variant's cases are subclasses or an enum (Python `olv.case`, TS `variant`, Java `@Case`, Rust `#[derive(oliviadb::Variant)]`). All names: `sdk2/python/reference/`, `sdk2/typescript/reference/`, docs.rs, javadoc.io.
**Generated typed code** (`typed-clients/`): give `--api 2`, and generate again after every schema
change. API 1 (no `--api`, `Db` of the runtimes) is deprecated, kept working through 0.7.

```sh
oliviadb codegen bank.olv --lang rust|java|ts|python --api 2 --profile app --out DIR
```

(`oliviadb schema client` is the same and requires `--profile`; `--validation`, `--spring`, `--admin`.)
Per node type: a read, a draft, a patch and a key; a handle `Db` (Java `V2Db`, TS `Db2`) over the HTTP
or native client, with `insert_many`, `count`, `run_txn` and an async form. A write compiles only for
what the profile grants. There is no typed untyped read: use the client's `request` (Java, Python, TS).
Errors: Rust `Error::Api` (`e.status()`), Java `OliviaDbException`, TS/Python `OliviaDbError`.
A listing's page cursor belongs to that listing: another listing or a changed text is refused.

**Clients are shared, never pooled.** ONE client per process and server, closed at shutdown, used by A token function gives the service's own token, never the current user's: it is kept and shared by all requests.
every thread (TS: one `NativeClient` per worker thread). Not shared: the transaction object, change
streams, DL/I programs (one thread each; the `System` is shared). An ended native connection is not
reconnected (use Java's `NativePool` or `ReconnectingNative*`): else check `is_closed()` (Python/TS: `closed`), connect again, resend reads, read before resending a write. Async code uses the async native clients (`AsyncNative`,
`AsyncNativeClient`, `sendAsync()`). Details: `sdks/`, "Concurrency and lifecycle".

**Spring Boot 4 and 3.5** (`spring/`): `com.olivia-db:oliviadb-spring-boot-starter` (Boot 4) or
`oliviadb-spring-boot3-starter` (+ `-starter-test`, `spring-data-oliviadb-boot3`): same sources and
packages. Typed client: `oliviadb.client.native-address`, `.url`, `.api-key`, `.ca-file`, `.db-class`;
beans `AggregateTemplate`, `AggregateRepository`, `aggregateTransactionManager` (`@Transactional` =
one transaction under the profile's `txn scope`), `@AsOf long v` (needs `as_of allowed`). DL/I in
process: `oliviadb.data-dir`, DBDs under `oliviadb.library`, `@Segment` records, `spring-data-oliviadb`
repositories; read `@Child` lists inside the transaction that read the parent. With both, an
unqualified `@Transactional` is `aggregateTransactionManager`; name the DL/I `transactionManager`.
Records and repositories from an existing DBD/PSB: `oliviadb codegen java` (oliviadb-migrate skill).

Untyped access, for tools: paths alternate types and keys, key parts joined by `,`, percent-encoded
except letters, digits and `-._:` (`Customer/C1/Account/A1/Entry/2026-12-01T10:00:00Z,1`). HTTP: `GET /v1/aggregates/<path>` (`?tree=true&each=N&as_of=`),
listing `GET .../<Type>?limit=&after=&prefix=&to=` (`{nodes, next, version}`), `POST
/v1/aggregates/<path>` insert (201; 409; 404 no parent), `PATCH` `{"fields", "add"}`, `DELETE`, `POST
/v1/aggregates:batchGet`, `POST /v1/txn` `{"ops": [{"op": "insert|update|put|delete|unchanged|check",
"path", "fields", "add", "as", "since", "if_exists", "where"}]}` all or none, `GET
/v1/lookup/<index>?key=`, `POST /v1/search/<agg>`, `GET /v1/changes?path=&from=start|now|<position>`.
Decimals, dates, timestamps are JSON strings; integers beyond 2^53-1 too. Native clients (reads come
as rows, writes return status and JSON) have the same calls in every language: Rust `Native::connect_tls(
"localhost:7655", &TlsOptions { ca_file: Some(ca.into()), server_name: None }, "token", &key)?`, Java
`NativeClient.connectTls(host, 7655, tls, "token", key)`, TS `await NativeClient.connectTls(host, 7655,
"token", key, {caFile})` (`@olivia-db/client/native`), Python `NativeClient.connect_tls(host, 7655,
"token", key, ca_file=ca)`; then `write("POST", path, body)`, `txn({"ops": [...]})`, `get(path, {"tree":
"true"})` (`.to_json(False)` gives the HTTP answer), `lookup(index, {"key": "A1"})`, `close()`.

Idiomatic patterns:

* Read-check-write: txn with `{"op": "unchanged", "path": p, "since": version}` plus the writes; on
  412 read again and retry (bounded). Relative updates: `"add": {"balance": "-12.50"}`.
* A condition on a value: `{"op": "check", "path": ..., "where": {"status": "open"}}` (or
  `{"balance": {"ge": "0.00"}}`) first in the txn; 412 only when it differs; not on a masked field.
* A per-record sequence: `{"op": "update", "path": "Account/A1", "add": {"next_seq": 1}, "as": "s"}`,
  then insert at `.../Entry/$s` in the same txn; no 412 under contention.
* Idempotency: a unique index on an operation id; on 409 the problem's `existing` names the node.
* Errors are problem documents (`status`, `retryable`): retry only `retryable: true`; read `index`,
  `existing`, `grant`, `limit`, `field`, `target` rather than `detail`. 403: the profile does not
  grant the call (or `txn scope` was crossed); 404 also for nodes a `rows` rule hides.

## 6. Tests

* Test against a real server (temporary `dir`, random key) or the container, with the ready-made
  harness: Java `OliviaDbContainer` (`com.olivia-db:oliviadb-testcontainers`), Python
  `oliviadb.testing.OliviaDbContainer`, JavaScript `@olivia-db/client/testing` (`testing/`).
* Derive expected values by hand, not from what the server printed. Cover the happy path, a retry
  (no double effect), a refused operation (nothing written), no grant (403), row rules (404). CI:
  `oliviadb schema check`, `oliviadb profile check`, `oliviadb schema plan` on every change.

## 7. Agent memory and state (AI agents)

Every server has agent memory (`agent-memory/`). Keys: `read` recalls, `write` writes, `admin`
exports and erases. All routes are POST with JSON except `GET /v1/path?p=ENTITY=...`.

* Remember: `{"step_id", "thread", "text", "entities", "facts": [{"entity", "attr", "value",
  "valid_from"?}]}`. `step_id` is required (a retry is harmless; per principal, name steps by task
  `task-42-step-3`); a fact's entity and value must appear in `text`. A new value for an entity
  and attribute supersedes the old (kept); the episode text is kept verbatim.
* Recall: `{"query", "budget"}` (tokens, at least 16) gives `text` (lines to put in the prompt),
  `pack` (for `feedback`, `expand`), `items`. `valid_at` (ms): what held then; `known_at` (a `wts`):
  what memory knew then. Ids and times are 64-bit: strings in JavaScript.
* Wrong fact: retract (`fact_id`, `reason`). Erasure: 202 with a confirm URL and `request_state`;
  another `admin` principal POSTs the URL; the requester repeats with `request_state`.
* Every client has `remember`, `recall`, `expand`, `feedback`, `assert_fact`, `retract`,
  `export_subject`, `erase_subject` (TS/Java camelCase; Rust structs in `oliviadb::memory`); MCP
  tools (`memory_*`) take the same members.
* Closed loop for agents: consult `memory_recall` (digest) and `memory_search` (verbatim
  hits: `query`, `thread`, `since`/`until`, `entity`, `kind`), read around a hit with `memory_read`
  (`thread`, `around`), count and group with `memory_query` (`memory.episodes`, `memory.facts`;
  SELECT only; add `thread = '...'` to stay cheap). Tell the agent in its prompt: call them when an
  earlier decision could change the answer (at every task, if the application needs that).
* Swarm (several agents, one memory): one API key per agent (`api_keys[].teams`, JWT `groups`, or
  `oliviadb-mcp --teams`). `visibility`: `private` (default), `team:<name>`, `tenant`; anything else,
  is 422; a team the writer is not in is 403. One `thread` per task. Two agents writing one fact into one
  scope overwrite: send `expected_version`, on 409 read and decide. Claim work with `swarm_claim`
  (lease), `swarm_heartbeat`, `swarm_release` (`agent-memory/`). Test with three keys.
* Own memory: `memory_list_facts`, `memory_list_episodes`, `memory_export`, `memory_attribute`
  (`cardinality: many`, admin), `memory_retract`, `memory_episode_retract`, `memory_watch` (+ `_list`,
  `_delete`), `memory_add_alias`, `memory_remove_alias` (admin).
* **Agent state** (`/v1/state/*`, MCP `state_get`, `state_get_many`, `state_put`, `state_update`,
  `state_append`, `state_list`, `state_search`, `state_delete`, `state_namespaces`): a `namespace`
  is a **list of strings** (`["tenant-a","carts"]`); a bare string, or a non-string element, is 422.
  Visibility `private` or `tenant` only; a document nests at most 100 levels (422).
* **Proposals** (`proposals/`): a profile with `propose update|insert|delete PATH` cannot write; it
  submits `POST /v1/proposals` `{"reason", "ops", "expires_in"?}` (MCP `proposal_submit`); a service
  profile with `approve proposals of AGENT_PROFILE` applies it as one transaction (409
  `proposal-stale` if a record changed; reject needs a `reason`); approval is never an agent tool.
* Framework adapters (when the app uses the framework; table in `agent-memory/`): PyPI
  `oliviadb-langgraph`, `-llamaindex`, `-crewai`, `-agent-framework`, `-google-adk`,
  `-openai-agents`; npm `@olivia-db/ai-sdk`, `@olivia-db/mastra`; Maven `com.olivia-db:oliviadb-spring-ai`,
  `oliviadb-langchain4j`.
* Search by meaning needs the built-in models or an external embedder (`models` block: `embedder`
  `{"provider", "url", "model", "dims", "api_key_env"}`, `reranker`, `send_masked`; image
  `OLIVIADB_MODELS_BLOCK`; `models/`). After changing embedder, `dims`, `send_masked` or masker, run
  `oliviadb-server memory-index reindex --config FILE` (stopped) or the server will not start.
* Test: remember, recall, correct (new value), recall with `known_at` = the first `wts` (old value),
  and that a requester cannot confirm its own erasure.

## 8. Rules your code meets

* Agent memory is **private by default**: only the writing principal reads it; `team:<name>` and
  `tenant` widen it. A fact is retracted by its author or an `admin` that can see it. Agent state
  with `"visibility": "tenant"` is changed only by its creator unless created `"shared": true` and
  changed with `expected_revision`.
* The application's key has `read` and `write`, never `admin`. Operator calls (`/v1/admin/...`,
  `/metrics`, export, erase) need a separate `admin` key. Keys have an `id` and an `expires`; an
  expired key is 401. A service acts for an end user over plain HTTP with `act_for` on its key and the header `OliviaDB-On-Behalf-Of` (`network-api/`); the clients do not send it.

| Answer | Meaning | What the code does |
|---|---|---|
| 429 `rate-limited`, `retry-after-ms` | over the per-address or per-caller rate (`limits/`) | wait `retry-after-ms`, send the same request |
| 503 `busy` (retryable) / `unavailable` (HA standby, names the primary) | over 256 requests in work / standby | back off and retry; to the named primary |
| 504 `outcome-unknown` | committed on the primary, not confirmed | read before writing again |
| 413 | body over 1 MiB, or `txn-too-large` (profile `max N records`; 256 records / 4 MiB) | split it |
| 422 | `limit` outside 1-1,000, `offset` over 10,000, bad cursor, bad namespace | fix the request |

Listings return `next`: pass it back as `after`, the rest unchanged, until `next` is `null`.

## 9. Other ways in

* **SQL projection** (`sql/`): the PostgreSQL protocol for psql, JDBC, ODBC, BI tools. Data
  described by an OliviaDB schema: `"sql": {"listen": "127.0.0.1:5433", "users": [{"name",
  "password", "tenant", "principal", "attrs"}]}` in the server config (off without it); node types
  are tables, each user reads as its principal under the profile (`get` only: key lookups, a scan
  is 42501); `AS OF VERSION n` / `TIMESTAMP '...'` with `as_of allowed`. Data described by a
  DBD/PSB: users with a `psb`; with the server's `dli.mapping` one typed column per copybook field
  (`numeric(p,s)` from the PICTURE). Connect `psql "host=localhost user=oliviadb dbname=oliviadb
  sslmode=require"`. Writes and DDL are 25006; on DBD/PSB data `"writes": true` turns INSERT, UPDATE,
  DELETE into DL/I calls (`sql/#writes-as-dli-calls`; oliviadb-migrate and oliviadb-operate).
* **Redis facade** (`facades/`, `"resp_listen"`): a key is a record's path, a record a hash; `AUTH
  <api key>`; no lists, expiry or pub/sub. **Mem0 API** (`network-api/`): Mem0's platform routes on
  the same listener (change `host=`); no LLM extraction.
* **MCP** (`mcp/`): `POST /mcp` or the `oliviadb-mcp` binary. The tool table of `mcp/` is the
  list of tool names; refusals are tool errors carrying the problem document. On `oliviadb-server`
  an agent also gets the data under its profile: `aggregate_read`, `aggregate_batch_get`,
  `aggregate_find`, `aggregate_lookup`, `aggregate_search`, `aggregate_vector_search`,
  `aggregate_txn`, `dli_read` (DBD/PSB data under the view PSB; masks and copybook field names
  apply); `"mcp_data": false` turns them off. Ids above 2^53 are strings; an attribute has one
  canonical name. `admin_*` tools need the `admin` scope (oliviadb-operate).
