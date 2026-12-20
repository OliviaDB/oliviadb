---
name: oliviadb-develop
description: Build applications on OliviaDB, the hierarchical database. Use when running an OliviaDB server (Docker or binaries), connecting to it, creating a database or tenant, writing or changing a .olv schema (aggregates, indexes, access profiles), writing application code in Rust, Java, TypeScript/JavaScript or Python against it (reads of whole trees, writes, transactions, lookups), Spring Boot applications (the starter: @Transactional, @AsOf, repositories, DL/I in process, health and metrics), generating typed clients, giving AI agents memory (remember, recall, corrections, as-of recall, erasure, MCP, framework adapters, external embedding models), reading data with SQL (psql, JDBC, BI tools), using the Redis or Mem0-compatible interfaces, handling limits (429, 503, 413, cursors) and the security defaults, editor support for .olv files, or testing such code against a live server.
---

# Developing with OliviaDB

OliviaDB stores data as **aggregates**: a root record (a customer) with child records
(accounts) and their children (entries), kept on disk as one ordered key range, so a whole
aggregate is read in one call. Every client works under an **access profile** declared in
the schema; the server enforces it. Docs: https://docs.olivia-db.com (pages named below).

Protocols, in this order (docs page "Protocols"): (1) the **native protocol** through the
client and its typed code, the default for services, and **MCP** for AI agents (agent memory and
state through it); (2) **DL/I** for programs written for IMS; (3) **SQL** (PostgreSQL protocol)
and the **HTTP API** (scripts, other languages, checks with curl); (4) the Redis facade and the
Mem0-compatible routes. Write new service code on the native client; reach for HTTP where no
client exists, and for a service that runs on a high-availability pair (its nodes serve HTTP only:
give the client both nodes' HTTP URLs).

Work in this order, and verify each step by running it. Never invent API names: the calls
below are the ones the clients have. If something is not here, read the docs page named, or
the client's source, before writing code.

For query debugging, see "Observability and profiling". The native query map and the
MCP `aggregate_read` and `dli_read` tools accept `explain=plan` (plan without data)
or `explain=stats` (result and stats) for an admin caller who has the ordinary data
rights. The native diagnostic reply is JSON, not ROWS. SQL `EXPLAIN ANALYZE SELECT`
executes the read and reports actual output rows only; the user needs the operator's
`"profile": true` grant. Do not copy real data or credentials into telemetry or examples.

## 1. Run a server

Container (Linux amd64/arm64; ports 8443 HTTPS, 7655 native protocol):

```sh
docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
  -e OLIVIADB_SCHEMA=/etc/oliviadb/bank.olv -v "$PWD/bank.olv:/etc/oliviadb/bank.olv:ro" \
  -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.6
docker exec oliviadb cat /data/api-key > api-key
docker cp oliviadb:/data/tls/server.pem server.pem
```

The image's key is one identity (`OLIVIADB_PRINCIPAL`, `OLIVIADB_TENANT`, key scopes read and
memory; images up to 0.1.3 added admin). `OLIVIADB_ADMIN_KEY=1` adds an operator key in
`/data/admin-key` (read, admin). For several keys, run the binary with your own configuration.

Binary (`oliviadb-server`, `oliviadb` from a release archive
`oliviadb-v<version>-<target>.tar.gz`, or `cargo build --release -p oliviadb-server -p
oliviadb-ops` in the repository):

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"}, "schema": "bank.olv",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key "$(cat api-key)")",
               "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

* Key scopes: `read` (reads), `write` (every write, aggregates included), `admin`.
* The rustls-based server refuses a certificate with `CA:TRUE` as its own: keep `CA:FALSE`.
* Start the server with stdout and stderr redirected, or a parent that waits on its pipes
  hangs. Wait for `/readyz`, never a fixed sleep.
* Restart to apply configuration or schema changes: `kill "$(cat oliviadb.pid)"`, wait until
  `kill -0` fails, start again, wait for `/readyz`.
* No schema configured: aggregate calls answer 404 "this server serves no native aggregates".

## 2. Connect

Settings every program reads:

```sh
export OLIVIADB_URL=https://localhost:8443 OLIVIADB_KEY=$(cat api-key)
export OLIVIADB_NATIVE_HOST=localhost OLIVIADB_NATIVE_PORT=7655 OLIVIADB_CA_FILE=$PWD/server.pem
export CURL_CA_BUNDLE=$PWD/server.pem SSL_CERT_FILE=$PWD/server.pem NODE_EXTRA_CA_CERTS=$PWD/server.pem
```

Java over HTTP trusts through a trust store (`keytool -importcert -noprompt -alias oliviadb
-file server.pem -keystore oliviadb.jks -storepass changeit`, then
`-Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit`); the
native connections take the CA file directly.

Checks: `curl -fsS $OLIVIADB_URL/healthz`, `/readyz`; header `Authorization: Token <key>`;
a wrong key gives 401. Console: `https://localhost:8443/console` (read only).

## 3. Databases and tenants

* A **database** is one server's `dir` (`/data/state` in the image). Create one by starting a
  server on an empty directory. One schema per database.
* A **tenant** is a namespace inside it, named by each API key (`"tenant"`) or JWT claim.
  Tenants never see each other's data; there is nothing to create besides the key.
* Separate applications with separate schemas: separate servers (dirs, ports).

## 4. The schema (`.olv`)

```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  1 name:   string(80)   pii(name)        // field number: identity across versions
  2 branch: string(4)
  3 kind:   enum { retail = "R", corporate = "C" }
  variant on kind {                        // fields that exist per discriminator value
    retail    { 4 birth_date: date }
    corporate { 5 reg_no: string(20) }
  }

  child Account [number: string(20)] unique {
    1 currency: string(3)
    2 balance:  decimal(18,2)
    3 status:   enum { open = "O", closed = "C" }

    child Entry [posted: timestamp desc, seq: int32] unique {   // two-part key, newest first
      1 amount: decimal(18,2)
      2 ref:    string(32)
      3 memo:   text
    }
  }
  child Card [pan: string(19)] unique { 1 account: ref ../Account }   // ref: checked on write
  child Note ordered { 1 text: text }      // no key: twins in insertion order
}

aggregate Merchant { key id: string(15)  1 name: string(60) }

index account_by_number on Customer/Account(number) unique
index entry_by_ref      on Customer/Account/Entry(ref) unique      // add `async` to index after commit

profile app for service "app" {             // for service|agent|program "<principal>"
  consistency strong                        // or: follower max_lag 1s; add `, as_of allowed`
  get    Customer/{id}/**                   // a customer and everything under it
  list   Customer limit 100
  list   Customer/{id}/Account
  range  Customer/{id}/Account/{n}/Entry by posted limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Entry
  update Customer/{id}/Account/{n}  fields(balance, status)
  delete Customer/{id}/Note/{n}
  lookup account_by_number -> Customer
  search Customer by text budget 2000 tokens
  watch  Customer/*/Account
}

profile support for agent "support" {
  rows Customer where branch = $user.branch   // attribute from the key's "attrs" or the JWT
  mask Customer.name partial(4, fixed)         // redact | token | partial(n) | partial(n, fixed)
  get  Customer/{id}/**  except Customer/Account/Entry.memo
}
```

Types: `string(n)`, `text`, `bytes(n)`, `int8..int64`, `uint8..uint64`, `decimal(p,s)`,
`date`, `timestamp`, `bool`, `float64`, `enum {...}`, `ref Target` / `ref ../Type` (`on delete
restrict|cascade|keep`). Aggregate options: `subject <root key>` (personal data sealed per
subject, erasable), `history 7y`, `placement hash(id) buckets N`, `partition by range(id)`.

Rules that matter when modelling:

* **A transaction is all or none over any records the profile may write.** `txn scope
  aggregate` (the default) keeps it to one aggregate record; `txn scope cross [max N
  records] [on (A, B)]` lets a service write several (a transfer between two customers is
  one transaction). Agents get `cross` only for `propose` writes (see Proposals, section 7). Use a saga (a record of the
  operation with a state, idempotent steps keyed by the operation id) only for work that
  leaves the database, such as a transfer to another bank. `txn scope cross` for services is
  newer than release 0.1.3: the 0.1.x binaries and the `:0.1` image refuse it in `oliviadb
  schema check`; it needs a server built from the main branch.
* Keep balances and counters as fields changed with `add` in the same transaction as the
  entry that moves them.
* Every path a profile grants should be a key range or an index: `oliviadb profile check`.
* The principal of an API key selects the profile whose `for ... "<principal>"` matches.

Commands: `oliviadb schema check FILE`, `oliviadb profile check FILE`, `oliviadb schema fmt
FILE --write`, `oliviadb schema plan NEW --against OLD` (exit 0 accepted, 2 refused).

**Changing a deployed schema**: keep the deployed file; edit a copy; add fields with new
numbers (old data reads with defaults: "", 0, false, the first enum member); never change
keys, reuse a field number with another type, or remove a granted field (the plan refuses).
A new child type may go anywhere: the server keeps the codes the existing types' keys were
written with and gives the new one a free code; a server started with a breaking change
refuses to start and names it. Plan, then restart the server with the new file.

### Code-first (the schema from classes)

When the application already has its record classes, describe them with the client's code-first
marks and emit the `.olv` instead of writing it by hand (docs page "Code-first schemas"): Java
annotations (`@Aggregate`, `@Child`, `@Key`, `@Field`, `@Index`, `@Profile`; Maven goal
`oliviadb:schema`), Rust `#[derive(oliviadb::Node)]` with `#[olv(...)]`, TypeScript the builder of
`@olivia-db/client/schema` (`oliviadb-schema` command), Python `oliviadb.schema` dataclasses
(`oliviadb-schema` entry point). Every field number and size is written out, never guessed. The
emitted `.olv` is the source of truth: run `oliviadb schema check`, then `oliviadb schema plan NEW
--against DEPLOYED` (each emit command has `--plan`), and deploy the reviewed file. The
development-only auto-deploy (`OLIVIADB_DEV_AUTO_DEPLOY=1`) is off by default: never set it for
the user, never in an environment with real data.

## 5. Application code

**Prefer generated typed code for application code** (docs page "Typed clients"):

```sh
oliviadb codegen bank.olv --lang rust|java|ts|python --profile app --out DIR   # one profile's code
oliviadb codegen bank.olv --lang L --out DIR                                   # the whole schema
```

`oliviadb schema client FILE ... --profile NAME` is the same command (it requires `--profile`).

Generate from the schema the server serves, again after every schema change. Per node type a
model (`Customer`, `Account`), a new-node type (Rust `NewCustomer`, Java/Python
`Customer.New`, TS `NewCustomer`), typed paths (`Customer.key("C1").account("A1")`,
`.accounts()`, `Customer.any()` for watches), patches (Rust `AccountPatch::new().add_balance(d)`,
Java `a -> a.addBalance(d)`, TS `{ add: { balance } }`, Python `Account.Patch(add_balance=d)`),
`Index.account_by_number(..)` (Java/TS `accountByNumber`). A `Db` wraps the HTTP client or the
native connection: `get(path)` (`tree`, `as_of`), `list(coll)` (`after` = page's `next`,
`limit`), `lookup`, `insert`, `update`, `txn(...)` with `update_checked` (Python `run_txn` to
retry on 412; `with db.txn()` runs once), `watch(path)` (HTTP batch; native: `stream()` /
`watchStream` / `watch_stream`), `get_untyped(Path.root("Customer").key("C1"))`. Decimals are
exact (`Decimal`, `BigDecimal`, `decimal.Decimal`). Ungranted operations do not compile
(Python: run mypy --strict). Nodes stored under an older schema version are read by field
number (new fields at their defaults); `SchemaMismatch` means a field's type conflicts. Errors:
Rust `Error::Api` (`e.status()`), Java `OliviaDbException`, TS/Python `OliviaDbError`
(`status`). Rust: `Db::new(Native::connect_tls(..)?)`; Java `new BankDb(nativeClient)`;
TS `new Db(await NativeClient.connectTls(..))`; Python `Db(NativeClient.connect_tls(..))`.

**Clients are shared, never pooled (rule).** Create ONE client per process (per server) at
start-up and close it at shutdown; every thread or request handler uses it. Rust `Client`,
`Native`, `Db` are `Send + Sync` (share `Arc<Db>`); Java `OliviaDbClient`, `NativeClient`, `Db`
are thread-safe (singleton beans); TS clients serve any number of requests in flight (one
`NativeClient` per worker thread); Python clients and `Db` are thread-safe. Never open a client
per request, never put clients in a connection or object pool: one native connection carries many
requests at once, each on its own stream (open a few only when many threads issue small reads in
a tight loop). Not shared: the transaction object (use it only inside the `txn` function/block),
change streams (one reader), DL/I programs (`Program`, `DliProgram`: one thread each; the
`System` / `OliviaDbSystem` is shared). A native connection that ended (restart, failover) is not
reconnected: on a connection error check `is_closed()` / `isClosed()` / `closed`, connect again,
resend reads, and read before resending a write. Close the native client at shutdown (Node.js
keeps running while it is open). Async code: use the async native clients (Rust `AsyncNative` /
`AsyncDb::native` with `send_async()`, Python `AsyncNativeClient` / `AsyncDb.native`, Java
`sendAsync()`, TS promises): one connection, no thread per call, so no `spawn_blocking`,
`asyncio.to_thread` or `boundedElastic` wrapper; those are for HTTP clients and DL/I only. Spring: a transaction belongs to the thread that began it. TLS clients of other languages: the server speaks TLS 1.3 only; .NET on macOS needs .NET 10 with `System.Net.Security.UseNetworkFramework=true` and `X509Certificate2.CreateFromPem(File.ReadAllText(ca))` for a CA-only PEM (docs page "Connect"). Details: docs
page "Client libraries", "Concurrency and lifecycle".

**Spring Boot** (`com.olivia-db:oliviadb-spring-boot-starter`; docs page "Spring Boot"). Typed
client: generate the Java classes, set `oliviadb.client.native-address` (data) and/or
`oliviadb.client.url` (HTTPS; health), `oliviadb.client.api-key` (or `token`), `ca-file`,
`db-class` = the generated `<package>.<Schema>Db`. Beans: `AggregateTemplate` (get, tree, list,
insert, update with the generated patch, delete, `unchangedSince`), base class
`AggregateRepository<M, M.New, K, MPath, MColl>` (the profile must grant `get X/{id}/**`),
`aggregateTransactionManager`: `@Transactional` makes the template's writes one transaction (the
profile's `txn scope`; several records need `txn scope cross`); a write in another manager's or a
read-only transaction is refused. `@AsOf long v` (`com.oliviadb.spring.client.AsOf`) on a bean
method's parameter reads at that version; the profile needs `as_of allowed`. DL/I in process:
`oliviadb.data-dir` + DBDs under `oliviadb.library` (default `classpath:dli/`), `@Segment`
records with `spring-data-oliviadb` repositories (`@EnableOliviaDbRepositories`); read `@Child`
lists inside the transaction that read the parent. With both sides the DL/I `transactionManager`
is the default and the typed client's is named: `@Transactional("aggregateTransactionManager")`.
Mapped classes register their layouts on first write (off: `oliviadb.data.record-layouts=false`).
Actuator: health `oliviaDbClient`, `oliviaDb` (off: `management.health.oliviadb-client.enabled`,
`management.health.oliviadb.enabled`), timers `oliviadb.client.requests`, `oliviadb.dli.calls`
(off: `management.metrics.enable.oliviadb.client`, `...oliviadb.dli`).

Untyped access, for tools and dynamic schemas:

Paths alternate types and keys: `Customer/C1/Account/A1/Entry/2026-12-01T10:00:00Z,1` (key
parts joined by `,`; percent-encode every byte except letters, digits and `-._:`; a twin of an
ordered type: `Note/~<ordinal hex>` as reads return it, insert at `Customer/C1/Note`).

HTTP routes (any language): `GET /v1/aggregates/<path>` (`?tree=true`, `&each=N`, `as_of`);
listing `GET .../<Type>?limit=&after=&prefix=&to=` -> `{nodes, next, version}`;
`POST /v1/aggregates/<path>` `{"fields": {...}}` insert (201; 409 exists; 404 no parent);
`PATCH` `{"fields": {...}, "add": {"balance": "-12.50"}}`; `DELETE`; `POST /v1/txn`
`{"ops": [{"op": "insert|update|put|delete|unchanged|check", "path", "fields", "add", "as", "since",
"if_exists", "where"}]}` all or none; `GET /v1/lookup/<index>?key=<parts>`; `POST /v1/search/<agg>`
`{"query", "budget"}`; `GET /v1/changes?path=&from=start|now|<position>`. Decimals,
dates, timestamps are strings in JSON; integers beyond 2^53-1 strings.

Native protocol clients (reads in rows; writes return status and JSON):

Rust (`cargo add oliviadb serde_json`):

```rust
use oliviadb::native::{Native, TlsOptions};
let tls = TlsOptions { ca_file: Some(ca.into()), server_name: None };
let db = Native::connect_tls("localhost:7655", &tls, "token", &key)?;
let (status, body) = db.write("POST", "Customer/C1", &json!({"fields": {"name": "Ada", "branch": "B1"}}))?;
let (status, body) = db.txn(&json!({"ops": [ ... ]}))?;
for n in db.get("Customer/C1", &[("tree", "true")])?.nodes() {
    let n = n?; let d = n.desc();
    // d.type_name(), n.json(&d.field("balance").unwrap()) -> Option<serde_json::Value>, n.segment()?
}
let json = db.get("Customer/C1", &[])?.to_json(false)?;     // the HTTP answer's JSON
let hits = db.lookup("account_by_number", &[("key", "A1")])?; // hits.nodes(), n.hit
```

HTTP in Rust: `oliviadb::Client::builder([url]).api_key(&key).ca_file(ca)?.build()?`, then
`agg_get`, `agg_tree`, `agg_list`, `agg_insert`, `agg_update`, `agg_delete`, `txn`, `lookup`,
`search` with `oliviadb::AggPath::new("Customer").key(["C1"]).child("Account")`.

Java 17+ (`com.olivia-db:oliviadb-client`):

```java
var tls = new NativeClient.TlsOptions().caFile(Path.of(ca));
try (NativeClient db = NativeClient.connectTls("localhost", 7655, tls, "token", key)) {
    NativeClient.Ack ack = db.write("POST", "Customer/C1", json.readTree("{\"fields\": {...}}")); // ack.status, ack.body
    NativeClient.Ack t = db.txn(json.readTree("{\"ops\": [...]}"));
    for (NativeClient.Node n : db.get("Customer/C1", Map.of("tree", "true")).nodes()) {
        n.desc().typeName(); n.json(n.desc().field("balance")); n.decimal(f); n.str(f); n.segment();
    }
    db.lookup("account_by_number", Map.of("key", "A1"));
}
```

TypeScript/JavaScript, Node.js 18+ (`@olivia-db/client`):

```js
import { NativeClient } from "@olivia-db/client/native";
const db = await NativeClient.connectTls("localhost", 7655, "token", key, { caFile: ca });
const [status, body] = await db.write("POST", "Customer/C1", { fields: { name: "Ada", branch: "B1" } });
const [tst, tbody] = await db.txn({ ops: [ /* ... */ ] });
for (const n of (await db.get("Customer/C1", { tree: "true" })).nodes()) {
  n.desc.typeName; n.json(n.desc.field("balance")); n.segment();
}
db.close();
```

Python 3.10+ (`pip install oliviadb`); errors raise `oliviadb.OliviaDbError` (`.status`,
`.problem`, `.retryable`):

```python
from oliviadb import OliviaDbError
from oliviadb.native import NativeClient
with NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=ca) as db:
    status, body = db.write("POST", "Customer/C1", {"fields": {"name": "Ada", "branch": "B1"}})
    db.txn({"ops": [...]})
    node = db.get("Customer/C1", {"tree": "true"}).to_json(False)   # dict as the HTTP answer
    for n in db.get("Customer/C1", {"tree": "true"}).nodes():
        n.desc.type_name, n.json(n.desc.field("balance")), n.segment()
    hits = db.lookup("account_by_number", {"key": "A1"}).nodes()    # hits[0].hit: the indexed path
```

Idiomatic patterns:

* Read-check-write: read the node (its `version`), then a txn with `{"op": "unchanged",
  "path": p, "since": version}` plus the writes; on 412 read again and retry (bounded).
* Relative updates: `"add": {"balance": "-12.50"}` instead of read-modify-write.
* A condition on a value (an account must be open to post): `{"op": "check", "path":
  "Account/A1", "where": {"status": "open"}}` (or `{"balance": {"ge": "0.00"}}`) first in the
  txn. 412 only when the value differs; unlike `unchanged` it does not fail because another
  field changed. Not on a masked field (403).
* A per-record sequence for child keys: `{"op": "update", "path": "Account/A1", "add":
  {"next_seq": 1}, "as": "s"}` then `{"op": "insert", "path": "Account/A1/Entry/$s", ...}` in
  the same txn. No read, no `unchanged`, no 412 under contention; the answer's `values` has the
  number.
* Idempotency: a unique index on an operation id; on 409, look the id up to know it was done.
* Errors: problem documents with `status` and `retryable`. Retry only `retryable: true`
  (429, 503). A 504 `outcome-unknown` means the write may have happened: read, then decide.
  Read what went wrong from the document's members, not from `detail`: `index` and
  `existing` (409 on a unique index: the idempotency path knows the node that did it),
  `grant` and `limit` (403 over a grant's per-call limit), `field` and `target` (422 on a
  reference to a missing node).
* 403: the profile does not grant the call (or `txn scope aggregate`, or `on (...)` of `txn scope cross`, was crossed); 413 `txn-too-large`: over the profile's `max N records` or the server's limits; 404 also
  for nodes a `rows` rule hides.

Read-check-write with typed code is `update_checked` (or `t.get` + `t.unchanged_since` in a
transaction function that `run_txn` / `txn` repeats on 412).

## 6. Tests

* Test against a real server: start `oliviadb-server` (binary, `dir` in a temporary
  directory, a random key) in the test's setup, wait for `/readyz`, stop it after; or the
  container. Use one tenant per test run, or distinct keys, to keep runs apart. Do not write
  the harness by hand: Java `OliviaDbContainer` (`com.olivia-db:oliviadb-testcontainers`, a
  Testcontainers module), Python `oliviadb.testing.OliviaDbContainer`, JavaScript
  `@olivia-db/client/testing` start the container with the schema and keys, give clients that
  trust its certificate, restart it with another schema on the same data and run `oliviadb`
  in it (docs/testing.md).
* Derive expected values by hand from the operations (balances, counts), not from what the
  server printed.
* Cover: the happy path, the retry of the same operation (no double effect), a refused
  operation leaves nothing written, a principal without a grant gets 403, row rules hide (404).
* Check the schema in CI: `oliviadb schema check`, `oliviadb profile check`, and
  `oliviadb schema plan new.olv --against deployed.olv` on every schema change.

## 7. Agent memory (AI agents)

Every server has agent memory; no setting switches it on. Page: Agent memory.

* Keys: `read` recalls (`/v1/memory/recall`, `/expand`, `GET /v1/path?p=ENTITY=...`),
  `write` writes (`/remember`, `/facts`, `/facts/retract`, `/feedback`), `admin` exports and
  erases (`/v1/admin/subjects/export`, `/erase`). All routes are POST with JSON, except path.
* Remember: `{"step_id", "thread", "text", "entities": [...], "facts": [{"entity", "attr",
  "value", "valid_from"?}]}`. `step_id` is required and makes a retry harmless; a fact's value
  and entity must appear in `text` or the fact is rejected. A new value for the same
  entity and attribute supersedes the old one (kept). Some attributes are folded:
  city/home/residence/lives_in -> `location`, company/workplace/works_at -> `employer`.
  The answer's `wts` is the write's transaction time.
* Recall: `{"query", "budget"}` (tokens, at least 16) -> `text` (lines `[mNNN] ...` to put in
  the prompt), `pack` (handle for `feedback` and `expand`), `items`. `valid_at` (ms since
  1970): what held then. `known_at` (a `wts`): what memory knew then. `min_ts` (a `wts`):
  include that write. Ids and times are 64-bit: keep them as strings in JavaScript.
* Wrong fact (not a change in the world): retract with `fact_id` and `reason`.
* Erasure: first call answers 202 with `input_required.confirm.params.url` and
  `request_state`; another principal with `admin` in the same tenant POSTs the URL; the
  requester repeats the call with `request_state`. Pass `"purge": true` on the first call to
  compact deleted index entries out of the live files.
* Clients (every one also has `expand`, `feedback`, assert-fact, `retract`, export and
  erase-subject):
  * Python: `db.remember(thread=, text=, step_id=, entities=, facts=)`,
    `db.recall(query, budget=, known_at=, valid_at=)`, `db.assert_fact(...)`,
    `db.retract(fact_id, reason)`, `db.erase_subject(entity, request_state=None)`.
  * TypeScript: `db.remember({thread, text, step_id, entities, facts})`,
    `db.recall({query, budget, known_at})`, `db.assertFact({...})`,
    `db.retract(fact_id, reason)`, `db.eraseSubject(entity, request_state)`.
  * Java (`OliviaDbClient`): `remember(thread, text, stepId, entities, List<Fact> facts)`,
    `recall(query, budget)` or `recall(Map.of("query", q, "budget", 200, "known_at", wts))`,
    `assertFact(entity, attr, value, evidence, expectedVersion)`, `retract(factId, reason)`,
    `exportSubject(entity)`, `eraseSubject(entity, requestState)`.
  * Rust (`oliviadb::Client`, structs in `oliviadb::memory`): `client.remember(&Remember {
    thread, text, step_id, entities, facts, ..Default::default() })`, `client.recall(&Recall {
    query, budget: Some(200), known_at: Some(wts), ..Default::default() })`,
    `assert_fact(entity, attr, value, evidence, expected_version)`, `retract(fact_id, reason)`,
    `export_subject(entity)`, `erase_subject(entity, request_state)`. MCP: the same members as
  tool arguments (`memory_remember`, `memory_recall`, ...) at `POST /mcp` or `oliviadb-mcp`.
* Retrieval for agents (closed loop): an agent that uses memory starts a task with
  `memory_recall` (digest within a budget) and `memory_search` (verbatim hits: query, optional
  `thread`, `since`/`until`, `entity`, `kind`; ids, thread, time, snippet), reads the
  conversation around a hit with `memory_read` (`thread`, `around` an episode id with `before`
  and `after`, or `since`/`until`; `cursor` for the next page; `budget` in tokens), and uses
  `memory_query` for counts, groupings and orderings (`memory.episodes`, `memory.facts`;
  SELECT only; give a `thread = '...'` condition to read one thread cheaply). HTTP:
  `POST /v1/memory/search`, `/read`, `/query`. All three are in the `read` profile and see only
  the caller's own records, those of its teams and those shared with tenant visibility. `memory_remember` always
  keeps the episode text verbatim, whatever happens to its facts (a rejected fact appears as
  `Rejected` in `decisions`); consolidation never removes or replaces the log. Tell the agent in
  its system prompt: before planning, call `memory_recall` and `memory_search`.
* Swarm memory (several agents sharing one memory): give every agent its own API key
  (`api_keys[].teams`, a JWT's `groups` claim, or `oliviadb-mcp --teams`); never share one key
  between agents. Visibility of a write (`memory_remember`, `memory_assert`, HTTP
  `/v1/memory/remember` and `/v1/memory/facts`): `private` (default), `team:<name>` (the author
  and the principals whose key lists that team) or `tenant`. Any other value, and a team the
  writer is not in, is refused with 422, never written as private. Pattern: one `thread` per task;
  task state as private episodes; a reusable lesson, when the task ends, as an episode with its
  fact and `team:<name>`; notices for everyone as `tenant`. Two agents writing one fact into the same
  scope (one timeline per visibility scope, entity and attribute) overwrite each other:
  send `expected_version` (the length of the scope's history, `?history=true`), on 409 read again
  and decide. A private value does not supersede the team's or the tenant's: readers get the most
  specific visible value, `alternatives` the others. `step_id` is per principal: two agents may use the
  same name and each writes its own episode; name steps by task (`task-42-step-3`). Agent state
  is `private` or `tenant` only. Page: Agent memory, "Swarm memory". Test it with three keys
  (two in one team, one outside): record each visibility, assert who finds what through recall
  and search, assert the 409.
* Your own memory: `memory_list_facts` / `memory_list_episodes` (paged, filtered, own records
  only) and `memory_export` (JSON lines) show everything the principal wrote;
  an attribute with several values (tags, languages) is declared once with `memory_attribute`
  (`cardinality: many`, tenant-wide, permanent, needs the admin profile; reading is open): assert adds a value, `memory_retract` removes one,
  recall shows the set; `memory_retract` and `memory_episode_retract` mark a fact or an episode wrong (kept for audit,
  never recalled; episodes cannot be edited or deleted); `memory_remember` refuses a reused
  `step_id` with another body; the attribute `version` (writes, recall facts, `memory_browse`) is
  `memory_assert`'s `expected_version`; `memory_recall` takes `only_matches` and `min_score`;
  `memory_watch` (`expires_ms`), `memory_watch_list` and `memory_watch_delete` manage watches
  (old names `oliviadb_path`, `watch_create` are deprecated aliases for one release).
* Framework adapters: use one when the application already uses that framework (table on the
  Agent memory page). How to install each (0.6.1):
  * PyPI: `pip install oliviadb-langgraph`, `oliviadb-llamaindex`, `oliviadb-crewai`,
    `oliviadb-agent-framework`, `oliviadb-google-adk`, `oliviadb-openai-agents`.
  * npm: `npm install @olivia-db/ai-sdk`, `@olivia-db/mastra`.
  * Maven Central: `com.olivia-db:oliviadb-spring-ai`, `com.olivia-db:oliviadb-langchain4j`.
* Search by meaning needs the built-in models (`models` block, page Built-in models); after
  changing the embedder or masker, stop the server and run
  `oliviadb-server memory-index reindex --config FILE`.
* Test memory code against a real server: remember, recall (assert the fact line), correct
  (assert `Supersede` and the new value), recall with `known_at` = the first `wts` (assert the
  old value), and for erasure that the requester cannot confirm its own request.

### Proposals: an agent proposes, a person applies

An agent profile with `propose update|insert|delete PATH` grants cannot write; it submits a
change set that a service profile with `approve proposals of AGENT_PROFILE` decides
(docs/proposals.md). Submit: `POST /v1/proposals` `{"reason", "ops": [{"op", "path",
"fields"}], "expires_in"?}` (MCP `proposal_submit`; clients `proposal_submit`, Java
`proposalSubmit`). The agent's `txn scope cross [max N records] [on (...)]` bounds a
multi-record proposal. Approve: `POST /v1/proposals/{id}/approve` applies all of it as one
transaction against the versions the proposal read; a record that changed since is 409
`proposal-stale` and nothing is written (propose again from the new state). Reject needs a
`reason`. The approver's inspection (`GET /v1/proposals/{id}`) shows the difference under the
approver's own masks. Approval is never an agent tool. Test: submit, inspect, approve, check
the data; submit, change the record, approve and expect 409; reject without a reason and
expect 422. `"proposals": false` switches it off.

## 8. Rules your code meets

**Security defaults** (an agent's code must expect them):

* Agent memory is **private by default**: episodes and facts are read only by the principal
  that wrote them. Write with `"visibility": "team:<name>"` to let the principals whose key lists
  that team read them (and the author), or `"visibility": "tenant"` for every principal of the
  tenant. A fact is retracted by its author, or by a principal with the `admin` profile that can
  see it; anyone else gets the answer a missing fact gets.
* Agent state items (`/v1/state/put`) with `"visibility": "tenant"` are read by the whole
  tenant but changed and deleted only by the principal that created them; created with
  `"shared": true`, any principal changes them by passing `expected_version` (403 `forbidden`
  otherwise).
* The application's key has `read` and `write`, never `admin`. Operator calls
  (`/v1/admin/...`, `/metrics`, export, erase) need a separate key with `admin` (in the image
  `OLIVIADB_ADMIN_KEY=1` writes it to `/data/admin-key`). Give keys an `id` (the audit log
  names it) and an `expires` (RFC 3339); an expired key gets 401 `API key <id> expired`.

**Limits and the answers to handle** (docs page "Limits"):

| Answer | Meaning | What the code does |
|---|---|---|
| 429 `rate-limited`, `Retry-After`, `retry-after-ms` | over 20,000 requests/s from one address (bursts of 40,000) or 10,000/s of one caller (bursts of 20,000); `http_limits` (0: no limit, for a benchmark or an internal service); logged at start | wait `retry-after-ms` (the exact wait; `Retry-After` is whole seconds, at least 1), send the same request again |
| 503 `busy` (`retryable: true`) | more than 256 requests in work; or 503 `unavailable` on an HA standby (names the primary) | back off and retry; to the named primary for `unavailable` |
| 504 `outcome-unknown` | committed on the primary, not confirmed in time | read before writing again (REMEMBER is idempotent per `step_id`) |
| 413 | body over 1 MiB, or `txn-too-large` (over the profile's `max N records`, or 256 records / 4 MiB per transaction: `txn_limits`) | split the request or the transaction |
| 422 | `limit` outside 1-1,000 or `offset` over 10,000 on agent state, a bad cursor (a listing of aggregates answers a `limit` outside 1-1,000 with 400) | page with cursors |

**Paging with cursors.** Lists of agent state (`/v1/state/list`, `/namespaces`, `/search`) and
aggregate listings return `next`; pass it back as `after` with the rest of the request
unchanged until `next` is `null`. `offset` stops at 10,000; a state cursor works only for the
caller and the request that got it (422 `invalid cursor` otherwise).

## 9. Other ways in

* **SQL projection** (docs page "SQL projection"): SQL over the PostgreSQL protocol (read-only;
  writes as DL/I calls on data described by a DBD/PSB when the server's `sql` section says
  `"writes": true`) for psql, JDBC, ODBC and BI tools, for reports. One projection serves the store's data
  whichever way it is described: node types are tables, fields columns, parents' keys foreign
  keys. **Data described by an OliviaDB schema (your aggregates)**: add `"sql": {"listen":
  "127.0.0.1:5433", "users": [{"name", "password", "tenant", "principal", "attrs"}]}` to the
  server's configuration (off without it); a schema per aggregate, a table per node type, typed
  columns (`decimal` numeric, `timestamp` timestamptz, `date`, `int*`, `float64` double
  precision), each user reading as its principal under the schema's profile (grants, `fields`,
  `except`, `rows`, `mask`, `pii masked`; `get` only: key lookups only, a scan is 42501);
  `AS OF VERSION n` / `AS OF TIMESTAMP '...'` when the profile has `as_of allowed`. **Data
  described by a DBD/PSB**: server `oliviadb-sql-server --config sql.json` (`listen`, `replica`,
  `library`, `users` with `name`, `psb` (an agent PSB: SENSEG, SENFLD, ROWS, MASK), `password`
  as a SCRAM-SHA-256 verifier from `printf '%s\n' "$PW" | oliviadb-sql-server --scram`), or
  the image's port 5432 (user `OLIVIADB_SQL_USER`, default `oliviadb`; password in
  `/data/sql-password`; off with `OLIVIADB_SQL=0`). Connect: `psql "host=localhost
  user=oliviadb dbname=oliviadb sslmode=require"`. Writes and DDL: SQLSTATE 25006 (on data
  described by a DBD/PSB, `"writes": true` turns INSERT/UPDATE/DELETE into DL/I calls: docs page
  "SQL projection", "Writes as DL/I calls"; oliviadb-migrate and oliviadb-operate skills). Per user:
  `scan_rows` (100,000 rows without a key: 54000), `timeout_ms` (30 s: 57014); 100 sessions
  (53300). On an HA pair it runs on the standby (the primary answers 57P03).
* **Redis facade** (docs page "Protocol facades"): `"resp_listen": "0.0.0.0:6380"` in the
  server's configuration (off when absent; not set by the image). For services that already
  use a Redis client: a key is a record's path (`Customer/C1`), a record a hash of its fields
  (`HSET`, `HGETALL`, `GET` as JSON, `DEL`, `SCAN 0 MATCH Customer/C1/Account/*`,
  `MULTI`/`EXEC` one transaction, `WATCH` a precondition). `AUTH <api key>` first; TLS with the
  server's certificate (`redis-cli --tls --cacert server.pem -p 6380 -a "$KEY"`). No strings,
  lists, sets, expiry or pub/sub; the caller's profile applies.
* **Mem0-compatible API** (docs page "Network API", heading "Mem0-compatible API"): Mem0's platform
  routes (`/v3/memories/add/`, `/v3/memories/search/`, `/v1/memories/{id}/`, ...) on the same
  listener, for applications written against the `mem0ai` client: change only `host=` and use
  an OliviaDB key. No LLM extraction (`infer`): each message is one memory.
* **MCP**: `POST /mcp` (Streamable HTTP) or the `oliviadb-mcp` binary, for agents (docs page
  "MCP server"). Revision 2026-07-28 is stateless (`MCP-Protocol-Version`, `Mcp-Method`, `_meta` version);
  hosts of 2025-06-18 and 2025-11-25 connect too: `initialize`, then the header only, no session id
  (heading "Clients of earlier revisions"). On `oliviadb-server` an agent also gets the server's data under its access
  profile: `aggregate_read` (`path`, `as_of`, `limit`, `after`, `tree`, ...), `aggregate_lookup`
  (`index`, `key`), `aggregate_search` (`aggregate`, `query`, `budget`), `aggregate_txn` (`ops`,
  memory profile) and `dli_read` (`path`; data described by a DBD/PSB under the view PSB), each
  the same answer as its network API route; refusals are tool errors carrying the problem
  document (403, 404, 429 retryable). `"mcp_data": false` in the configuration turns them off
  (docs page "MCP server", heading "Data of the server"). Memory results (heading "Results, ids
  and names"): `memory_recall` items carry `text` and `facts`; `memory_expand` of a digest
  returns all its facts; ids above 2^53 are strings in text and structured content (send ids
  as strings); an attribute has one canonical name (`build server` is `build_server`); a fact's
  timeline is per visibility scope (private, team, tenant): a write supersedes only within its
  scope and a reader sees the most specific visible value (`alternatives` for the rest);
  `state_update` takes `create_parents: false`; over HTTP a watch is read with `resources/read`
  (no `subscriptions/listen`), and a 401 names the `Token` and `Bearer` schemes (OAuth:
  `/.well-known/oauth-protected-resource`).
* **External models for agent memory** (docs page "Models", "Your own models"): the `models`
  block's `embedder` (`{"provider": "openai", "url", "model", "dims", "api_key_env"}`: OpenAI,
  Azure OpenAI, LiteLLM in front of Bedrock, Ollama, vLLM) and `reranker` (`{"provider":
  "cohere", ...}`); `send_masked` masks personal data before text leaves; `timeout_ms`,
  `retries`. The key stays in the environment variable `api_key_env` names. In the image:
  `OLIVIADB_MODELS_BLOCK` (the block as JSON). After a change of provider, model, `dims` or
  `send_masked` the server refuses to start until `oliviadb-server memory-index reindex
  --config FILE` ran with the server stopped.
* **Editors** (docs page "Editor support"): `oliviadb-lsp` (in every release archive) is the
  `.olv` language server: diagnostics as `oliviadb schema check`, completion, hover with the
  IMS equivalent, go to definition, formatting. There are no
  dedicated VS Code or IntelliJ plugins yet: connect any LSP client (LSP4IJ, Neovim, Helix) to
  `oliviadb-lsp` for files `*.olv`, language id `olv`. In CI run `oliviadb schema check` and `oliviadb profile check`.
* **Operating it** (backups, upgrades, rotation, monitoring, HA): the oliviadb-operate skill.

## Where things are documented

Get started (run, connect, databases, schemas, applications), the banking guide (a full
application with tests), network API (every route and rule), native protocol specification,
schema language specification, protocols (what to use when), platforms (versions), limits,
agent memory, MCP server, models, SQL projection, protocol facades, editor support. The
docs page "Skills for coding agents" lists which skill covers which page.
