# Testing against OliviaDB

!!! tip "New in 0.7.1"
    With your own classes as the model, each language has a short testing page with a tested example: [Python](sdk2/python/testing.md), [TypeScript](sdk2/typescript/testing.md), [Java](sdk2/java/testing.md), [Rust](sdk2/rust/testing.md).

A test of code that uses OliviaDB needs a real server: schemas, access profiles, transactions
and retries are the server's work, and a fake would test the fake. A server in a container
starts in about two seconds, so each test class can have its own.

The test libraries do what every project's test setup had to do by hand: make a certificate
the clients trust, make API keys and write the configuration with the schema, choose ports and
keep them across a restart, wait until the server is ready, restart it with another schema,
run the `oliviadb` command in the same container, and remove everything afterwards.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/testing.svg"

<figcaption>The test's setup builds the configuration; the server runs in a container; the clients it hands out trust the container's certificate</figcaption>
</figure>

## Three ways to a server in a test

| Way | Starts in | Data survives a restart | Needs |
| --- | --- | --- | --- |
| **Container** (`OliviaDbContainer`) | about two seconds | yes (the container's directory) | Docker and the image |
| **Ephemeral container** (`OliviaDbContainer` with `ephemeral`) | about the same; a write costs no sync | no, and `restartWith` is refused | Docker and an image of 0.5.0 or newer |
| **In process, Rust** (`oliviadb-embedded`) | no process to start | not applicable | the crate; no Docker, no socket |
| **In process, Java and JavaScript** (`com.olivia-db:oliviadb-embedded`, `@olivia-db/embedded`; Python: `oliviadb.embedded`, see [Embedded aggregates](embedded-aggregates.md)) | no process to start | not applicable | the package, which carries a native library per platform; no Docker, no socket; no change stream |

Take the container when the test restarts the server or evolves the schema, the ephemeral container for
everything else that runs in a container, and the in-process mode for a service's own tests in Rust, Java or JavaScript. The same
ephemeral server also runs without Docker: see [An ephemeral server](#an-ephemeral-server).

To test the paths a client cannot reach from outside (a commit whose answer is lost, a concurrent writer, an unreachable server), a server built for tests can make them happen to one tenant: [Test hooks](test-hooks.md).

## What you need

Docker (or a compatible daemon) and an image of the server, `ghcr.io/oliviadb/oliviadb:0.7.1`
or one you built ([Docker](docker.md)). The libraries below run the image's `oliviadb-server`
with a configuration of their own, so the image's start variables (`OLIVIADB_*`) do not apply.

| Language | Library | Needs |
| --- | --- | --- |
| Java | `com.olivia-db:oliviadb-testcontainers` (`OliviaDbContainer`, a Testcontainers module) | Testcontainers 2.x |
| Python | `oliviadb.testing.OliviaDbContainer` in the `oliviadb` package | the `docker` command; no other package |
| JavaScript | `@olivia-db/client/testing` (`OliviaDbContainer`) | the `docker` command; no other package |
| Rust | `oliviadb::testing::OliviaDbContainer` (feature `testing` of the `oliviadb` crate) | the `docker` command; no other crate |

All four have the same calls: the schema, keys for the principals the test acts as, `start`,
a client of each protocol per principal, `restartWith(schema)`, `cli(...)` and `stop`.

## Java

```java
@Container
static OliviaDbContainer db = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1")
        .withSchema(Path.of("src/main/resources/ledger.olv"))
        .withKey("teller", Map.of())                       // principal, attributes
        .withKey("support", Map.of("branch", "B1"));

@Test
void postsAnEntry() {
    try (NativeClient c = db.connect("teller")) { /* the generated typed DSL runs on it */ }
    OliviaDbClient h = db.http("teller");
}
```

* `withKey(principal, attrs)` makes a random key with the scopes `read` and `write`;
  `withKey(tenant, principal, attrs, profiles)` another tenant or the `admin` scope. The key is
  read back with `db.key("teller")`. Keys belong to the configuration: they are given before the
  container starts.
* `db.restartWith(Path.of("ledger-v2.olv"))` stops the server, gives it the new schema and
  starts it on the same data, ports and keys. A refused schema fails the call with the server's
  message and its last log lines.
* `db.cli("schema", "check", "/data/schema.olv")` runs the `oliviadb` command in the container;
  the result has the exit code and both outputs. The schema is at `/data/schema.olv` and the
  server's directory at `/data/store` (to run `schema plan ... --against /data/store`, stop the
  server first, because only one process opens a store at a time; while it runs, pass the
  deployed schema file to `--against`).
* Every container has its own data. For fast per-test isolation without restarting the container,
  `db.freshTenant("teller")` mints an ephemeral ES256 bearer JWT for a new tenant (`test-1`,
  `test-2`, ...) using a test key set configured in the container automatically, and returns a
  `TenantSession` with `http()`, `connect()`, and `loadNdjson(...)`.
* **A fresh tenant for the Spring Boot beans.** `withFreshTenantConnection(principal)`, given before the
  container starts, makes the `@ServiceConnection` connection of a `@SpringBootTest` (native address,
  HTTPS URL) carry the bearer token of a fresh tenant of that principal instead of the default key;
  `db.connectionTenant()` returns that `TenantSession` (minted at the first call), for seeding the
  same tenant, and is `null` without `withFreshTenantConnection`. See [Spring Boot](spring.md#the-slice-test-dataoliviadbtest).
* **NDJSON fixtures.** `db.loadNdjson("teller", Path.of("fixtures/accounts.ndjson"))`,
  `session.loadNdjson(...)`, or `OliviaDbFixtures.loadNdjson(httpClient, ...)` seeds through
  `POST /v1/txn` (one JSON operation per line, skipping blank lines and `#` comments) in atomic
  batches of 16 operations by default (or an explicit batch size matching `txn scope cross max N`).
  Under the default `txn scope aggregate` a transaction may write one aggregate record, so a batch of
  several roots is refused (403, nothing applied) and the loaders of every client, and the in-process
  `Session::load_ndjson`, then send it again as one transaction for each run of operations on the same root (give the fixture grouped by
  root to keep the batches full).
* **Spring Boot `@ServiceConnection`.** With `oliviadb-spring-boot-starter` and
  `spring-boot-testcontainers`, annotating an `OliviaDbContainer` field or `@Bean` with
  `@ServiceConnection` wires `OliviaDbConnectionDetails` (native address, HTTPS URL, CA file,
  and the first key's secret — or `withDefaultPrincipal("support")`) automatically without
  `oliviadb.client.*` test properties; see [Spring Boot](spring.md#testing-with-serviceconnection).

* **No Docker: `OliviaDbServer`.** The same module runs the `oliviadb-server` binary as a process in
  its ephemeral mode, with the connection side of the container and a port range and a name for CI
  that hands them out:

  ```java
  try (OliviaDbServer s = OliviaDbServer.builder()
          .binary(Path.of("/opt/oliviadb/oliviadb-server"))   // or OLIVIADB_SERVER_BIN
          .name("ledger-it-1").ports(21100, 21200)
          .schema(Path.of("ledger.olv")).start()) {
      OliviaDbClient h = s.http();                           // principal "tester", tenant "test"
  }
  ```

  It needs `openssl` on the path for the test certificate. `close()` stops the process and removes its
  directory. It has one tenant and one principal (`principal("ledger-svc")` names the service a typed
  schema's profile is written for); use the container for several keys, `restartWith` and
  `freshTenant`. The same helper is in [Python](#python), [JavaScript](#javascript) and [Rust](#rust)
  (below). For in-process aggregates with no server process, see [Embedded aggregates](embedded-aggregates.md).

The module is built on Testcontainers 2; with 1.x the Docker Desktop of 2026 is not found.

## Python

```python
import unittest

from oliviadb.testing import OliviaDbContainer

class LedgerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.db = OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1", schema="ledger.olv",
                                   keys={"teller": {}, "support": {"branch": "B1"}}).start()

    @classmethod
    def tearDownClass(cls):
        cls.db.stop()

    def test_post(self):
        with self.db.connect("teller") as native:   # NativeClient
            ...
        with self.db.http("teller") as http:        # OliviaDbClient
            ...
```

With pytest, the package registers the plugin `oliviadb.pytest_plugin`: the session fixtures `oliviadb_container`
(the image in `OLIVIADB_IMAGE`; the test is skipped without it or without Docker) and `oliviadb_server` (the
binary in `OLIVIADB_SERVER_BIN`, no Docker; skipped without it). Constructor arguments come from the session fixtures
`oliviadb_container_options` and `oliviadb_server_options`, which return `{}` and which you override:

```python
@pytest.fixture(scope="session")
def oliviadb_container_options():
    return {"schema": "ledger.olv", "keys": {"teller": {}}}


def test_balance(oliviadb_container):
    with oliviadb_container.http("teller") as http: ...
```

`pytest -p no:oliviadb` turns the plugin off. In async code, `await db.connect_async("teller")` (also on
`TenantSession` and `OliviaDbServer`) is the asyncio native client of `connect`; give it to
`AsyncDb.native(...)` for typed requests and end it with `await client.aclose()`.

No Docker: `OliviaDbServer` runs the `oliviadb-server` binary (`binary=` or `OLIVIADB_SERVER_BIN`; `openssl`
makes the certificate) in its ephemeral mode, with the connection side of the container, a port range and a
name:

```python
from oliviadb.testing import OliviaDbServer

with OliviaDbServer(name="ledger-it-1", port_range=(21100, 21200), schema="ledger.olv", principal="teller") as srv:
    with srv.http() as http, srv.connect() as native:
        ...
```

(`port_range=(low, high)` includes both endpoints `low` and `high` on both `OliviaDbContainer` and `OliviaDbServer`.)

For a tenant of its own per test and a seed from a fixture file:

```python
session = cls.db.fresh_tenant("teller")           # a bearer JWT; no restart, no new key
session.load_ndjson("fixtures/accounts.ndjson")   # POST /v1/txn, 16 operations at a time
with session.http() as http, session.connect() as native: ...
```

## JavaScript

```ts
import { OliviaDbContainer } from "@olivia-db/client/testing";

const db = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1", { schema: "ledger.olv" });
db.addKey("teller");
db.addKey("support", { attrs: { branch: "B1" } });
await db.start();
const http = db.http("teller");
const native = await db.connect("teller");
// ...
db.stop();
```

```ts
const session = db.freshTenant("teller");        // a bearer JWT; no restart, no new key
await session.loadNdjson("fixtures/accounts.ndjson");
const http = session.http();
const native = await session.connect();
```

No Docker: `OliviaDbServer` runs the `oliviadb-server` binary (`binary` or `OLIVIADB_SERVER_BIN`; `openssl` makes
the certificate) in its ephemeral mode, with the connection side of the container, a port range and a name:

```ts
import { OliviaDbServer } from "@olivia-db/client/testing";

const srv = await OliviaDbServer.start({ name: "ledger-it-1", portRange: { from: 21100, to: 21200 }, schema: "ledger.olv" });
try {
  const http = srv.http();
  const native = await srv.connect();
} finally {
  await srv.stop();                // the process ends and its directory is removed
}
```

`@olivia-db/client/testing` imports Node's modules; the client itself does not, so it stays
usable where only `fetch` exists. Every `OliviaDbContainer` is created with the Docker label
`org.olivia-db.testing`, removed by a `process.on("exit")` hook if the test process ends
before `stop()`, and reaped on the next `start()` if a previous test process was killed
abruptly (containers without that label are never touched).

## Rust

```toml
[dev-dependencies]
oliviadb = { version = "0.7", features = ["testing"] }
```

```rust
use oliviadb::testing::OliviaDbContainer;

let mut db = OliviaDbContainer::new("ghcr.io/oliviadb/oliviadb:0.7.1").schema("ledger.olv");
db.add_key("teller")?;
db.add_key_with("support", &[("branch", "B1")], &["read", "memory"])?;
db.start()?;                       // keys are configuration: give them before start
let http = db.http("teller")?;     // oliviadb::Client
let native = db.connect("teller")?; // oliviadb::native::Native over TLS
db.restart_with("ledger-v2.olv")?;
let out = db.cli(&["schema", "check", "/data/schema.olv"])?;
```

```rust
let s = db.fresh_tenant("teller", &[], &["read", "memory"])?; // a bearer JWT; no restart, no new key
s.load_ndjson("fixtures/accounts.ndjson", oliviadb::testing::DEFAULT_BATCH_SIZE)?;
let http = s.http()?;
```

No Docker: `OliviaDbServer` runs the `oliviadb-server` binary (`OliviaDbServer::new(path)`, or `from_env()` with
`OLIVIADB_SERVER_BIN`; `openssl` makes the certificate) in its ephemeral mode, with the connection side of the
container, a port range and a name; `stop()` or a drop removes its directory:

```rust
use oliviadb::testing::OliviaDbServer;

let srv = OliviaDbServer::from_env()?.name("ledger-it-1").port_range(21100, 21200).schema("ledger.olv").principal("teller").start()?;
let http = srv.http()?;
let native = srv.connect()?;
```

The container is removed when `db` is dropped. For a test binary with many tests, start it once
(`std::sync::OnceLock`) and keep it for the process: a `static` is not dropped, so call `stop()`
from the last test or let the daemon's cleanup remove it.

## Port ranges

`OliviaDbServer` (Java `ports(from, to)`, Python `port_range=(from, to)`, TypeScript `portRange: { from, to }`, Rust
`port_range(from, to)`) takes **both bounds as candidates**: a range of two ports, `(18590, 18591)`, starts a server
(HTTP on one, the native port on the other); a range of one port cannot, and the error says how many ports are needed.
The ranges of the Docker `OliviaDbContainer` stay half-open, `[from, to)`, as their own documentation says. The server's
ports are chosen free by a probe that is closed before the server binds, so two CI jobs that pick from the same range at
the same moment can still meet on a port: give each job its own range.

## An ephemeral server

`oliviadb-server` has a mode for tests. Its data is kept in a directory the server makes under the system's
temporary directory when it starts and removes when it ends, **no file or directory is ever synced**, and
every start is an empty store. It needs both of two things in the configuration, so that it cannot be switched
on by accident:

* `"dir": ":memory:"` (the name is a request, not a path: no directory of that name is made), and
* `"ephemeral": true` in the configuration, or `--ephemeral` on the command line.

One without the other is refused at start-up with exit status 2: `":memory:"` without the switch (a
production configuration that picked it up would lose its data at the next restart), and the switch with a
real `dir` or with `dli` databases (it would turn syncs off for data meant to stay). The server writes a
`WARNING: EPHEMERAL mode` line to its log when it starts this way.

A commit is a write into the operating system's cache with no fsync, so nothing is made durable against a
crash of the machine, which is the point. SIGTERM and SIGINT remove the directory after the shutdown; a
SIGKILL leaves it in the temporary directory, where the system's cleanup takes it.

<!-- test: guide-testing/01-start.sh -->
```sh
key=$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')
echo "$key" > api-key
cat > ephemeral.json <<EOF
{"listen": "127.0.0.1:8443", "dir": ":memory:", "ephemeral": true,
 "api_keys": [{"sha256": "$(printf '%s' "$key" | oliviadb-server --hash-key -)", "tenant": "test",
               "principal": "tester", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config ephemeral.json > server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 1 100); do curl -fs http://127.0.0.1:8443/healthz >/dev/null && break; sleep 0.1; done
grep -o 'WARNING: EPHEMERAL mode' server.log
```

<!-- test: guide-testing/01-start.out -->
```text
WARNING: EPHEMERAL mode
```

Without the switch the same file is refused:

<!-- test: guide-testing/02-refuse.sh -->
```sh
sed 's/"ephemeral": true,//' ephemeral.json > unsafe.json
if oliviadb-server --config unsafe.json 2> refused.log; then echo started; exit 1; fi
grep -o 'it needs "ephemeral": true' refused.log
```

<!-- test: guide-testing/02-refuse.out -->
```text
it needs "ephemeral": true
```

Start the server from the release archive like this in a test's setup and you have a fast server with no
Docker at all; give the test's clients the URL and the key.

**In the container modules** of the four languages the same mode is one call. It runs the image's server
with `"dir": ":memory:"` and `"ephemeral": true`, checks the server's log for the warning (an image older
than 0.5.0 does not know the mode and is refused with its log, not run silently on disk), and refuses
`restartWith` / `restart_with`, because a restart forgets everything: the restart tests of a schema's
evolution take a normal container.

| Language | Call |
| --- | --- |
| Java | `new OliviaDbContainer(image).ephemeral()` |
| Python | `OliviaDbContainer(image, ephemeral=True)` |
| JavaScript | `new OliviaDbContainer(image, { ephemeral: true })` or `.ephemeral()` before `start()` |
| Rust | `OliviaDbContainer::new(image).ephemeral()` |

## A schema's evolution

The reason for keeping ports and data across a restart: start with version 1, write data, restart
with version 2 and check that the old data reads through the new layout, and that `schema plan`
refuses what it should.

```java
db.restartWith(Path.of("ledger-v2.olv"));
assertEquals(0, db.cli("schema", "check", "/data/schema.olv").getExitCode());
```

## Fast tests, fixtures and tenants

* **Fast:** a container per test class, not per test. Starting is the cost (about two seconds);
  an operation is milliseconds. Every container module configures an ephemeral ES256 JWT issuer
  (the server's `jwt` configuration, with a key set made for the container), so each test can ask
  for a tenant of its own without a new key in the configuration and without a restart:
  `db.freshTenant("teller")` in Java, `db.fresh_tenant("teller")` in Python,
  `db.freshTenant("teller")` in JavaScript, `db.fresh_tenant("teller", &[], &["read", "memory"])`
  in Rust. The session (`test-1`, `test-2`, ...) has `http()`, `connect()` and `loadNdjson`, and
  its data is invisible to every other tenant. Attributes of the principal that the schema's row
  predicates read go with the call (`attrs`); names that no `withKey` gave are declared with
  `withJwtAttrClaims` (`jwt_attr_claims`, `jwtClaims`) before the container starts.
* **Fixtures:** seed through the typed client or via NDJSON fixtures (`db.loadNdjson` and
  `OliviaDbFixtures.loadNdjson` in Java, `db.load_ndjson` and `oliviadb.testing.load_ndjson` in
  Python, `db.loadNdjson` and `loadNdjson` of `@olivia-db/client/testing`, `db.load_ndjson` and
  `oliviadb::testing::load_ndjson` in Rust, `Session::load_ndjson` of the in-process mode), so the
  seed goes through the schema's checks and access profile grants like production data. The
  loaders of the container modules send the lines through `POST /v1/txn` in transactions of 16
  operations by default (give another size to match a profile's `txn scope cross max N`).
* **In process, in Rust: `oliviadb-embedded`.** `Embedded::open(schema_text)` starts what the
  server starts for a schema (the store on a temporary directory, removed when the value is
  dropped and never synced; the schema's profiles as the access rules; the native aggregates) and
  calls the server's handlers directly: the answers, refusals (grants, masks, the codec's 422s) and
  versions are the HTTP routes' own, with no socket and no container. It is for tests of a Rust
  service against its own schema, published to crates.io as `oliviadb-embedded` with the crates it
  is built from (the DL/I engine among them is `oliviadb-engine-dli`; `oliviadb-dli` on crates.io is the DL/I client). It is the supported Rust entry point; the crates it is built from are internal,
  carry no stability guarantee and are pinned to its exact version. It links the server's handlers, so the first build of a test binary compiles the
  server.

  ```toml
  [dev-dependencies]
  oliviadb-embedded = "0.7"
  ```

  It needs Rust 1.99 or later: it links the server, which is built with that toolchain.

  <!-- test: testing-embedded/ledger.olv -->
  ```text
  schema ledger version 1
  aggregate Account {
    key id: string(4)
    balance: decimal(9,2)
    owner: string(20)
  }
  profile teller for service "svc" {
    txn scope cross
    get Account/{id}
    insert Account
    list Account limit 50
  }
  ```

  A fixture is one operation per line in the shape of an operation of `POST /v1/txn`
  (blank lines and `#` lines are skipped):

  <!-- test: testing-embedded/fixtures/accounts.ndjson -->
  ```text
  # two accounts of the test
  {"op":"insert","path":"Account/A1","fields":{"balance":"10.50","owner":"Ada"}}
  {"op":"insert","path":"Account/A2","fields":{"balance":"0.00","owner":"Bob"}}
  ```

  <!-- test: testing-embedded/tests/ledger.rs -->
  ```rust
  use oliviadb_embedded::Embedded;

  #[test]
  fn a_teller_reads_the_seeded_account() -> Result<(), Box<dyn std::error::Error>> {
      let e = Embedded::open(include_str!("../ledger.olv"))?;
      let s = e.fresh_tenant("svc");            // its own keyspace: no restart, no key per test
      assert_eq!(s.load_ndjson(include_str!("../fixtures/accounts.ndjson"))?, 2);
      let a = s.get("/v1/aggregates/Account/A1")?;
      assert_eq!(a["fields"]["balance"], "10.50");
      // another test's tenant sees none of it
      assert_eq!(e.fresh_tenant("svc").get("/v1/aggregates/Account/A1").unwrap_err().status, 404);
      Ok(())
  }
  ```

  It is applied in transactions of 16 lines, and a refused transaction is an error that names its first
  line. The load is **not all-or-nothing**: the transactions before it stay applied. Under the default `txn scope aggregate` a batch of several roots is
  refused (403, nothing applied) and is sent again as one transaction for each run of operations on the
  same root, as the loaders of the clients do; a profile with `txn scope cross` takes the batch whole
  (the records a `txn scope cross` without `max` allows).
* **In process in Java and JavaScript** (since 0.6.0; Python's `oliviadb.embedded` is described on the page
  and is not in the 0.6.0 package): the server's handlers run in the test's own process behind a native library
  that each package carries ([Embedded aggregates](embedded-aggregates.md)). They have no change stream and no
  memory or state routes. For those, use the ephemeral container, or the server binary in ephemeral mode: the
  same code as production, on a store that costs no syncs. The DL/I engine is embedded already (see [Spring
  Boot](spring.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a test class for the ledger service that starts
    OliviaDbContainer with ledger.olv and keys for teller and support (branch B1), posts an
    entry as teller, checks that support in another branch cannot read it, restarts with
    ledger-v2.olv and checks the entry is still there. Run it with OLIVIADB_IMAGE set.
    ```

## Simulation and fuzzing of OliviaDB itself

This section is for people who change OliviaDB. The repository tests the engine four ways, from the
engine out to the protocols; each has a short run in every pull request and a long one every night.

| What | Checks | Run it | Long run (nightly) |
| --- | --- | --- | --- |
| `oliviadb-sim` | The core engine over simulated storage with write and sync errors, torn tails and crashes; every commit synced, background threads off | `cargo run --release -p oliviadb-sim -- --seeds 100` | `--seeds 2000` |
| `oliviadb-engine-dli` `tests/sim.rs` | DL/I programs (ISRT, GU, REPL, DLET) over the same simulated storage: what a program leaves in the database across crashes | `cargo test -p oliviadb-engine-dli --test sim` | none yet (a fixed set of seeds) |
| `oliviadb-engine-dli` `tests/positional_model.rs` | Each DL/I call's status, segment and **position**: GU, GN, GNP, GHN with DLET and REPL, ISRT, against a model of the hierarchy | `cargo test -p oliviadb-engine-dli --test positional_model` | `OLIVIADB_SIM_SEEDS=3000` |
| `oliviadb-server` `tests/txn_model.rs` | The server's transaction path: `POST /v1/txn` with insert, update (`fields` and `add`), delete (`if_exists`), `check` conditions and a unique index, against a model that says which transactions commit and what they leave | `cargo test -p oliviadb-server --test txn_model` | `OLIVIADB_SIM_SEEDS=400` |
| `open/fuzz` | Parsers of bytes from outside (frames, SQL text, WAL, tables, schema source) under libFuzzer | see `open/fuzz/Cargo.toml` | `fuzz.yml` |

A failing seed prints its number and the call or transaction that differed. Run that seed alone by
setting `OLIVIADB_SIM_SEEDS` to it and reading the first lines of the output; the per-seed functions
are deterministic (the random generator is `oliviadb_core::rng::Rng`).

The model tests are not allowed to pass vacuously. Each asserts that every kind of call or outcome
occurred in quantity, and each has a second test that plants a fault in the model (the model forgets a
deleted dependent segment, or ignores the unique index) and requires the run to report it. When you add a
call or an operation to a generator, extend the model first, and the counts the test asserts.

A model follows a public rule, never what the engine printed: the DL/I model uses the rules of IBM's
*IMS Application Programming* manual (GN returns the next segment after the position, GB at the end; GNP
returns the next dependent of the established parent, GE when there is none; DLET removes the dependents and
leaves the position at the deleted segment), and the transaction model uses the documented all-or-nothing
rule of `native-protocol.md`. Where a rule is not stated (the position after a failed call), the model
issues no call that depends on it.

Not covered yet: the simulator with background flush and compaction and group commit (`oliviadb-sim` runs
with `sync: true` and background threads off), and the same request over HTTP, native, RESP, MCP and SQL
compared with each other. Both stay open in issue 301.
