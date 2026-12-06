<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Client libraries

OliviaDB has client libraries for Rust, Java, JavaScript/TypeScript and Python. A program uses
one to read and write its records, to remember and recall as an agent, and to follow changes,
without writing HTTP requests or wire frames itself. Each library has two clients, one per
protocol the server speaks, and the same calls on both where both serve them:

* **The native client**, the default for services, speaks the [native protocol](spec/native-protocol.md): one long-lived
  connection (TCP with TLS, or a Unix socket) carrying many requests at once. Reads come back as
  rows, decoded only when a field is read; writes are acknowledged in JSON. It serves records
  only: agent memory and agent state stay on HTTP.
* **The HTTP client** speaks the [network API](network-api.md): everything, JSON in and out; agent memory and state (AI agents themselves connect through
  [MCP](mcp.md)), scripts and tools.

## Which client { #which-client }

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/sdks-choose.svg"

<figcaption>Which client to use: the HTTP client for agent memory, state and operator calls; the native client for many reads and writes of records; typed code over either for models from your schema; the DL/I binding for programs that make DL/I calls</figcaption>
</figure>

| You are building | Use | Why |
|---|---|---|
| A service that reads and writes records at a high rate, or needs low tail latency | the native client | one connection shared by every thread, small binary answers: reading a customer with all its accounts and entries, 3 times the throughput of HTTP and a p99 of 3.7 ms against 44 ms; small reads are close on both ([lab notes](benchmarks.md#oliviadb-over-its-native-protocol-postgresql-over-its-own-2026-12-02)) |
| A service with a schema, that wants `Customer` and `Account` types instead of paths and JSON | [typed code](typed-clients.md) (`oliviadb codegen`), on either client | operations the profile does not grant do not compile |
| An agent, or anything that uses agent memory or agent state | [MCP](mcp.md) for the agent itself; the HTTP client for code that calls memory and state | memory and state are served over MCP and HTTP |
| A program that makes DL/I calls (GU, GN, ISRT, ...) | the DL/I binding of the language (`oliviadb-dli` packages) | calls on a store in the process, or through a DL/I server ([Start: a COBOL DL/I program](dli-quickstart.md#the-same-calls-from-c-rust-java-and-python)) |
| A script, a tool, a serverless function, a browser backend | the HTTP client | no connection to keep, works through any HTTPS proxy |
| A Spring Boot application | `com.olivia-db:oliviadb-spring-boot-starter` (repository `oliviadb-java`; [Spring Boot](spring.md)) | the typed client (`oliviadb.client.*`: a template, repositories, `@Transactional`, `@AsOf`) and DL/I databases in process (`oliviadb.data-dir`: a template, Spring Data repositories, a transaction manager), health and metrics |
| A language without a library | the network API itself, or the Redis protocol ([facades](facades.md)) | any HTTP or Redis client works |

A service can hold both clients: the native one for its records, the HTTP one for memory.

## Install

| Language | Package | Repository | HTTP client | Native client |
|---|---|---|---|---|
| Rust | `oliviadb` on crates.io | [OliviaDB/oliviadb-rust](https://github.com/OliviaDB/oliviadb-rust) | `oliviadb::Client` | `oliviadb::native::Native` |
| Java (17+) | `com.olivia-db:oliviadb-client` on Maven Central | [OliviaDB/oliviadb-java](https://github.com/OliviaDB/oliviadb-java) | `OliviaDbClient` | `NativeClient` |
| JavaScript / TypeScript | `@olivia-db/client` on npm | [OliviaDB/oliviadb-js](https://github.com/OliviaDB/oliviadb-js) | `OliviaDbClient` (any `fetch`) | `@olivia-db/client/native` (Node.js) |
| Python (3.10+) | `oliviadb` on PyPI | [OliviaDB/oliviadb-python](https://github.com/OliviaDB/oliviadb-python) | `oliviadb.OliviaDbClient` | `oliviadb.native.NativeClient` |

```sh
cargo add oliviadb
npm install @olivia-db/client
pip install oliviadb
```

```xml
<dependency>
  <groupId>com.olivia-db</groupId>
  <artifactId>oliviadb-client</artifactId>
  <version>0.2.2</version>
</dependency>
```

Each library's contract tests run against a server built from the core; the native clients'
tests check that a read's rows, given as JSON, are the HTTP answer to the same read. The
DL/I layer is embedded through its C ABI, the Rust API or the Java binding:
[embedding the DL/I layer](integration.md). Editors: [editors](editors.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, pick the OliviaDB client for this service from the
    "Which client" table of the client libraries page: native for its record reads and writes,
    HTTP for agent memory. Add the package, create each client once at start-up from
    OLIVIADB_URL, OLIVIADB_KEY, OLIVIADB_NATIVE_HOST, OLIVIADB_NATIVE_PORT and OLIVIADB_CA_FILE,
    close it at shutdown, and test one write and one read against a local server.
    ```

## Concurrency and lifecycle

**One client per process, shared by every thread.** Each library's clients are safe to use from
many threads (or, in JavaScript, from many requests in flight at once). The native client is one
connection that carries many requests at once: each request travels on a stream of its own and
its answer comes back on that stream, so answers never cross between threads. The HTTP clients
keep and reuse their connections themselves. So do not open a client per request, and do not
put clients in a pool.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/client-connection.svg"

<figcaption>Threads of one process share one client: each request travels on a stream of its own over one connection, and its answer comes back on that stream</figcaption>
</figure>

| Question | Answer, in every language |
|---|---|
| Thread-safe? | The HTTP client, the native client and the typed `Db` are. A transaction object, a change stream and a DL/I program belong to one thread (below). |
| One per process or one per request? | One per process (per server), created at start and closed at shutdown. |
| Several native connections? | One carries up to the server's `max_streams` requests in flight (1024 by default; one more is answered 429). The server serves one connection's small reads (one node, a unique-key lookup) one after another, so a process whose many threads issue small reads in a tight loop can open a few connections and spread its threads over them. |
| Pooling? | No. Neither a connection pool nor an object pool: the HTTP client pools its connections, and one native connection is already shared. |
| Idle connections? | A quiet native connection sends a PING every 60 s, so the server's `idle_timeout` (300 s by default, `native_limits.idle_timeout_ms`) does not close it. Set a shorter interval for a server configured below 60 s. |
| Server restart, failover? | The HTTP clients connect again on the next request and, given every node of an HA pair, move to the primary. A native connection that ended is not reconnected: its requests fail with a connection error and `closed` / `is_closed()` says so. Connect again (to the new primary after a failover). Send a read again. For a write whose answer you did not get, read before you write again: it may or may not have been applied. |
| Close? | Close the native client when the application stops: an open connection holds a socket and a reader thread (in Node.js it keeps the process running). The HTTP clients have nothing to close. |

The tests that back this table run, in each library, many threads (or requests in flight) on one
client doing transactions and reads at once, each on records of its own, and check that every
answer is its own request's; and, against a small server of their own, the PING, `close` and a
request on a connection the server closed (`tests/concurrency.rs`, `ConcurrencyTest.java`,
`test/concurrency.test.ts`, `tests/test_concurrency.py`).

=== "Rust"

    | Type | Threads | How many | Lifecycle |
    |---|---|---|---|
    | `Client` (HTTP) | `Send + Sync`, `Clone` (clones share it) | one per process | nothing to close |
    | `native::Native` | `Send + Sync`, `Clone` (clones are the same connection) | one per process | `close()`, or dropped with its last clone; `set_keepalive`, `is_closed()` |
    | `dsl::Db` (typed) | `Send + Sync`: share it as `Arc<Db>` | one per process | its connection's |
    | `dsl::Txn` | `&mut` inside the closure of `Db::txn` | one per transaction | sent when the closure returns |
    | `native::Changes`, `EventStream` | `Send`; one thread reads it | one per watch | dropped: cancelled |
    | `oliviadb_dli::System` | `Send + Sync` | one per store or DL/I server | dropped: closed |
    | `oliviadb_dli::Program` | `Send`, not `Sync`; calls take `&mut self` | one per thread or unit of work | `terminate()` commits, `abort()` or drop backs out |

    The calls block. In async code (tokio) run them in `tokio::task::spawn_blocking`.

=== "Java"

    | Class | Thread-safe | How many | Lifecycle |
    |---|---|---|---|
    | `OliviaDbClient` (HTTP) | yes (immutable after `build()`) | one per process, e.g. a singleton bean | nothing to close |
    | `NativeClient` | yes | one per process, e.g. a singleton bean | `close()` (try-with-resources) at shutdown; closed when garbage-collected otherwise; `keepalive(Duration)`, `isClosed()` |
    | `dsl.Db` (typed) | yes | one per process | its client's |
    | `dsl.Txn` | no: inside the function of `Db.txn` only | one per transaction | sent when the function returns |
    | `NativeClient.Changes` | no: one thread reads it | one per watch | `close()` cancels it |
    | `OliviaDbSystem` (DL/I) | yes | one per store or DL/I server | `close()` after its programs ended |
    | `DliProgram` | no: one thread at a time | one per thread or unit of work | `close()` commits, `abort()` backs out |

    Calls block; virtual threads are fine. **Spring:** `OliviaDbTransactionManager` binds a
    transaction to the thread that began it (Spring's `TransactionSynchronizationManager`), so a
    transaction's DL/I programs are used by that thread only. Work handed to another thread (an
    `@Async` method, a parallel stream) runs outside the caller's transaction.

=== "TypeScript"

    JavaScript runs your code on one thread; "concurrent" means many requests in flight at once.

    | Object | Shared | How many | Lifecycle |
    |---|---|---|---|
    | `OliviaDbClient` (HTTP) | yes | one per process | nothing to close |
    | `NativeClient` | yes: start requests without awaiting the previous one (`Promise.all`) | one per process; one per worker thread (it cannot cross `worker_threads`) | `close()` at shutdown (an open connection keeps Node.js running); `keepalive(ms)`, `closed` |
    | `Db` (typed) | yes | one per process | its client's |
    | the argument of a `txn` callback | inside the callback only | one per transaction | sent when the callback returns |
    | `watchStream`, `changes` iterators | one consumer each | one per watch | stopping the iteration cancels it |

=== "Python"

    | Class | Thread-safe | How many | Lifecycle |
    |---|---|---|---|
    | `OliviaDbClient` (HTTP) | yes | one per process | nothing to close (one HTTPS connection per request) |
    | `native.NativeClient` | yes | one per process | `close()` or `with`; closed when garbage-collected otherwise; `keepalive(seconds)`, `closed` |
    | `dsl.Db` (typed) | yes | one per process | its client's |
    | the `Txn` of `Db.txn` / `run_txn` | no: inside the `with` block or function only | one per transaction | sent at its end |
    | `native.Changes`, `watch_stream` | no: one thread reads it | one per watch | `close()` cancels it |
    | `oliviadb_dli.System` | yes (calls release the GIL: programs run in parallel) | one per store or DL/I server | `close()` or `with` |
    | `oliviadb_dli.Program` | no: one thread at a time | one per thread or unit of work | `terminate()` commits, `abort()` backs out |

    Calls block. From asyncio run them with `asyncio.to_thread`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make the OliviaDB client of this service one shared
    instance created at start-up and closed at shutdown, used by every request handler; add a
    test that runs 8 handlers at once against a local server and checks each gets its own
    answer.
    ```

## Examples

Each example connects over the native protocol (aggregates: a write, acknowledged in JSON,
and a tree read in rows with typed accessors) and over HTTP (agent memory). They read the
server from `OLIVIADB_URL`, `OLIVIADB_KEY`, `OLIVIADB_NATIVE_HOST`, `OLIVIADB_NATIVE_PORT` and
`OLIVIADB_CA_FILE` (the server's CA certificate; for the image's self-signed one,
`docker cp oliviadb:/data/tls/server.pem oliviadb-ca.pem`). The native protocol is TLS, with ALPN
`oliviadb/1` (the image's native port, `OLIVIADB_NATIVE=1`); each client verifies the chain
(the platform's roots, or the CA file) and the server name. Over HTTP, the Rust client takes the
CA file itself; Java, Node.js and Python take it from their trust settings (a trust store,
`NODE_EXTRA_CA_CERTS`, `SSL_CERT_FILE`). They use the schema of [the HTTP examples](http-examples.md), and are run by
`tools/docs-snippets.py` against a checkout of each library.

### Rust

<!-- test: rust/main.rs -->
```rust
use oliviadb::memory::Remember;
use oliviadb::native::{Native, TlsOptions};
use oliviadb::Client;
use serde_json::json;

fn main() -> oliviadb::Result<()> {
    let env = |k: &str| std::env::var(k).unwrap();
    let key = env("OLIVIADB_KEY");
    let addr = format!("{}:{}", env("OLIVIADB_NATIVE_HOST"), env("OLIVIADB_NATIVE_PORT"));
    let tls = TlsOptions { ca_file: Some(env("OLIVIADB_CA_FILE").into()), server_name: None };
    let db = Native::connect_tls(&addr, &tls, "token", &key)?;
    // Writes: acknowledged with the HTTP route's status and JSON answer.
    let (status, _) = db.write("POST", "Shelf/rs1", &json!({"fields": {"label": "Rust shelf", "count": 1}}))?;
    assert_eq!(status, 201);
    db.write("POST", "Shelf/rs1/Book/9780000000031", &json!({"fields": {"title": "Ferns", "price": "4.20"}}))?;
    // Reads: rows, each field decoded when it is read.
    let rows = db.get("Shelf/rs1", &[("tree", "true")])?;
    for n in rows.nodes() {
        let n = n?;
        match n.desc().type_name() {
            "Shelf" => println!("shelf {:?}", n.str(&n.desc().field("label").unwrap())),
            "Book" => println!("book {:?}", n.decimal(&n.desc().field("price").unwrap())),
            _ => {}
        }
    }
    // Agent memory over HTTP.
    let http = Client::builder([env("OLIVIADB_URL")]).api_key(&key).ca_file(env("OLIVIADB_CA_FILE"))?.build()?;
    http.remember(&Remember {
        thread: "rs".into(),
        text: "Ann works at Acme.".into(),
        step_id: "rs-1".into(),
        entities: vec!["Ann".into()],
        ..Default::default()
    })?;
    Ok(())
}
```

### Java

<!-- test: java/Main.java -->
```java
import com.fasterxml.jackson.databind.ObjectMapper;
import com.oliviadb.client.NativeClient;
import com.oliviadb.client.OliviaDbClient;
import java.net.URI;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;

public class Main {
    public static void main(String[] args) throws Exception {
        String key = System.getenv("OLIVIADB_KEY");
        ObjectMapper json = new ObjectMapper();
        NativeClient.TlsOptions tls = new NativeClient.TlsOptions().caFile(Path.of(System.getenv("OLIVIADB_CA_FILE")));
        try (NativeClient db = NativeClient.connectTls(
                System.getenv("OLIVIADB_NATIVE_HOST"), Integer.parseInt(System.getenv("OLIVIADB_NATIVE_PORT")), tls, "token", key)) {
            // Writes: acknowledged with the HTTP route's status and JSON answer.
            NativeClient.Ack ack = db.write("POST", "Shelf/java1",
                    json.readTree("{\"fields\": {\"label\": \"Java shelf\", \"count\": 1}}"));
            if (ack.status != 201) throw new IllegalStateException("insert: " + ack.status);
            db.write("POST", "Shelf/java1/Book/9780000000048",
                    json.readTree("{\"fields\": {\"title\": \"Moss\", \"price\": \"3.10\"}}"));
            // Reads: rows, each field decoded when it is read.
            for (NativeClient.Node n : db.get("Shelf/java1", Map.of("tree", "true")).nodes()) {
                switch (n.desc().typeName()) {
                    case "Shelf" -> System.out.println("shelf " + n.str(n.desc().field("label")));
                    case "Book" -> System.out.println("book " + n.decimal(n.desc().field("price")));
                    default -> { }
                }
            }
        }
        // Agent memory over HTTP.
        OliviaDbClient http = OliviaDbClient.builder(URI.create(System.getenv("OLIVIADB_URL"))).apiKey(key).build();
        http.remember("java", "Ann works at Acme.", "java-1", List.of("Ann"), List.of());
    }
}
```

Compile `Main.java` with the client on the class path (`$CLASSPATH`: the client and its
dependencies) into `classes`. The HTTP client trusts the server through Java's trust store,
made from the server's certificate (`server.pem`); the native connection takes the CA file itself:

<!-- test: java/run.sh -->
```sh
keytool -importcert -noprompt -alias oliviadb -file server.pem -keystore oliviadb.jks -storepass changeit
java -Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit -cp "classes:$CLASSPATH" Main
```

### JavaScript (Node.js)

<!-- test: js/main.mjs -->
```js
import { NativeClient } from "@olivia-db/client/native";
import { OliviaDbClient } from "@olivia-db/client";

const env = process.env;
const db = await NativeClient.connectTls(env.OLIVIADB_NATIVE_HOST, Number(env.OLIVIADB_NATIVE_PORT), "token", env.OLIVIADB_KEY, {
  caFile: env.OLIVIADB_CA_FILE,
});
// Writes: acknowledged with the HTTP route's status and JSON answer.
const [status] = await db.write("POST", "Shelf/js1", { fields: { label: "JS shelf", count: 1 } });
if (status !== 201) throw new Error(`insert: ${status}`);
await db.write("POST", "Shelf/js1/Book/9780000000055", { fields: { title: "Ivy", price: "2.30" } });
// Reads: rows, each field decoded when it is read.
const rows = await db.get("Shelf/js1", { tree: "true" });
for (const n of rows.nodes()) {
  if (n.desc.typeName === "Shelf") console.log("shelf", n.str(n.desc.field("label")));
  if (n.desc.typeName === "Book") console.log("book", n.decimal(n.desc.field("price")));
}
db.close();
// Agent memory over HTTP.
const http = new OliviaDbClient({ baseUrl: env.OLIVIADB_URL, apiKey: env.OLIVIADB_KEY });
await http.remember({ thread: "js", text: "Ann works at Acme.", step_id: "js-1", entities: ["Ann"] });
```

### Python

<!-- test: python/main.py -->
```python
import os

from oliviadb import OliviaDbClient
from oliviadb.native import NativeClient

env = os.environ
host, port = env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"])
with NativeClient.connect_tls(host, port, "token", env["OLIVIADB_KEY"], ca_file=env["OLIVIADB_CA_FILE"]) as db:
    # Writes: acknowledged with the HTTP route's status and JSON answer.
    status, _ = db.write("POST", "Shelf/py1", {"fields": {"label": "Python shelf", "count": 1}})
    assert status == 201, status
    db.write("POST", "Shelf/py1/Book/9780000000062", {"fields": {"title": "Fern", "price": "1.90"}})
    # Reads: rows, each field decoded when it is read.
    for n in db.get("Shelf/py1", {"tree": "true"}).nodes():
        if n.desc.type_name == "Shelf":
            print("shelf", n.str(n.desc.field("label")))
        elif n.desc.type_name == "Book":
            print("book", n.decimal(n.desc.field("price")))
# Agent memory over HTTP.
http = OliviaDbClient(env["OLIVIADB_URL"], api_key=env["OLIVIADB_KEY"])
http.remember("py", "Ann works at Acme.", step_id="py-1", entities=["Ann"])
```

## Specifications

The open formats and protocols, from [OliviaDB/oliviadb-spec](https://github.com/OliviaDB/oliviadb-spec):
[native protocol](spec/native-protocol.md), [schema language](spec/schema.md),
[path keys](spec/path-keys.md), [storage format](spec/storage-format.md),
[unload format](spec/unload-format.md), [memory index](spec/memory-index.md),
[compatibility](spec/COMPATIBILITY.md).
