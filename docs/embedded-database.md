<!-- SPDX-License-Identifier: Apache-2.0 -->
# Embedded database

OliviaDB can run inside your own program, as SQLite or RocksDB do: no server process, no socket,
no container. The program opens a directory and calls the same routes a server answers. What it
writes is on disk when the call returns, and a server of the same version can open the same
directory later.

Use it when one program owns the data: a desktop or command-line application, an agent on one
machine, an edge device, a batch job. Use [the server](get-started.md) instead when more than one
process or machine needs the data, or when you need authentication, an audit log, high
availability, SQL, event streams or DL/I. Moving later needs no conversion: start a server on the
directory.

To use your own classes (`EntityDb`) on it instead of the routes shown here, see
[your classes on the embedded database](embedded-aggregates.md#your-classes-on-the-embedded-database),
in Python, Java, TypeScript and Rust. On JDK 24 and later, run a Java program with
`--enable-native-access=ALL-UNNAMED`: without it the JVM warns about loading the library.

## Open, write, read

A database has a [schema](schemas.md). Its profiles say what each principal may do; in process
there are no keys or passwords, so the program names the principal it acts as.

<!-- test: embedded-database/ledger.olv -->
```text
schema ledger version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
}
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}
profile app for service "app" {
  txn scope cross
  get Account/{id}
  insert Account
  update Account/{id}
  watch Account
  get Customer/{id}
  insert Customer
}
```

=== "Rust"

    `oliviadb-embedded = "0.7.1"` in `Cargo.toml`, which links the engine into your program. To run
    the classes of the model on it, use the SDK's `embedded` feature instead:
    [your classes on the embedded database](embedded-aggregates.md#your-classes-on-the-embedded-database).

    <!-- test: embedded-database/tests/ledger.rs -->
    ```rust
    use oliviadb_embedded::{Embedded, Mode};
    use serde_json::json;

    #[test]
    fn what_is_written_stays() {
        let dir = std::env::temp_dir().join(format!("ledger-{}", std::process::id()));
        let schema = include_str!("../ledger.olv");

        let db = Embedded::open_at(&dir, schema, Mode::OpenOrCreate).unwrap();
        let app = db.session("acme", "app"); // tenant, principal
        app.post("/v1/aggregates/Account/A1", json!({"balance": "10.50"})).unwrap();
        db.close().unwrap();

        let db = Embedded::open_at(&dir, schema, Mode::Open).unwrap();
        let a = db.session("acme", "app").get("/v1/aggregates/Account/A1").unwrap();
        assert_eq!(a["fields"]["balance"], "10.50");
        db.close().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
    ```

=== "C"

    Header `oliviadb_embedded.h`, library `liboliviadb_embedded_ffi` (both are in the release
    archives).

    <!-- test: embedded-database/ledger.c -->
    ```c
    #include <assert.h>
    #include <stdio.h>
    #include <string.h>
    #include "oliviadb_embedded.h"

    #define S(x) (const uint8_t *)(x), strlen(x)

    int main(int argc, char **argv) {
        static char schema[4096];
        FILE *f = fopen("ledger.olv", "rb");
        assert(argc == 2 && f);
        size_t n = fread(schema, 1, sizeof schema - 1, f);
        fclose(f);

        uint8_t *out = NULL;
        size_t len = 0;
        /* 2: open or create; 0: a commit is on disk before it is acknowledged */
        void *db = oliviadb_embedded_open_at(S(argv[1]), (const uint8_t *)schema, n, 2, 0, &out, &len);
        if (!db) {
            fprintf(stderr, "%.*s\n", (int)len, (const char *)out);
            return 1;
        }
        uint16_t status = 0;
        int rc = oliviadb_embedded_request(db, S("acme"), S("app"), S("POST"), S("/v1/aggregates/Account/A1"),
                                           S("{\"fields\":{\"balance\":\"10.50\"}}"), &status, &out, &len);
        assert(rc == 0 && status == 201);
        oliviadb_embedded_free(out, len);
        rc = oliviadb_embedded_request(db, S("acme"), S("app"), S("GET"), S("/v1/aggregates/Account/A1"),
                                       NULL, 0, &status, &out, &len);
        assert(rc == 0 && status == 200);
        printf("%.*s\n", (int)len, (const char *)out);
        oliviadb_embedded_free(out, len);
        oliviadb_embedded_close(db);
        return 0;
    }
    ```

=== "Python"

    `pip install oliviadb-embedded`.

    <!-- test: embedded-database/main.py -->
    ```python
    import shutil
    from oliviadb.embedded import Embedded

    schema = open("ledger.olv").read()
    with Embedded.open_at("ledger-python.db", schema) as db:  # create it, or open it
        app = db.client("acme", "app")  # tenant, principal
        app.request("POST", "/v1/aggregates/Account/A1", {"fields": {"balance": "10.50"}})

    with Embedded.open_at("ledger-python.db", schema, mode="open") as db:
        account = db.client("acme", "app").request("GET", "/v1/aggregates/Account/A1")
        assert account["fields"]["balance"] == "10.50"
    shutil.rmtree("ledger-python.db")
    ```

=== "Java"

    `com.olivia-db:oliviadb-embedded`.

    <!-- test: embedded-database/Main.java -->
    ```java
    import com.oliviadb.embedded.Embedded;
    import java.nio.file.Files;
    import java.nio.file.Path;
    import java.util.Map;

    public class Main {
        public static void main(String[] args) throws Exception {
            String schema = Files.readString(Path.of("ledger.olv"));
            Path dir = Path.of("ledger-java.db");
            try (Embedded db = Embedded.openAt(dir, schema)) { // create it, or open it
                db.client("acme", "app") // tenant, principal
                        .request("POST", "/v1/aggregates/Account/A1", Map.of("fields", Map.of("balance", "10.50")));
            }
            try (Embedded db = Embedded.openAt(dir, schema, Embedded.Mode.OPEN, Embedded.Durability.SYNCED)) {
                var account = db.client("acme", "app").request("GET", "/v1/aggregates/Account/A1", null);
                if (!account.path("fields").path("balance").asText().equals("10.50")) {
                    throw new AssertionError(account);
                }
            }
        }
    }
    ```

=== "JavaScript"

    `npm install @olivia-db/embedded @olivia-db/client`.

    <!-- test: embedded-database/main.mjs -->
    ```js
    import assert from "node:assert/strict";
    import { readFileSync, rmSync } from "node:fs";
    import { Embedded } from "@olivia-db/embedded";

    const schema = readFileSync("ledger.olv", "utf8");
    let db = await Embedded.openAt("ledger-js.db", schema); // create it, or open it
    const app = db.client("acme", "app"); // tenant, principal
    await app.request("POST", "/v1/aggregates/Account/A1", { fields: { balance: "10.50" } });
    await db.close();

    db = await Embedded.openAt("ledger-js.db", schema, { mode: "open" });
    const account = await db.client("acme", "app").request("GET", "/v1/aggregates/Account/A1");
    assert.equal(account.fields.balance, "10.50");
    await db.close();
    rmSync("ledger-js.db", { recursive: true });
    ```

## Create or open

The open call says what it may do:

| Mode | Directory missing or empty | Database there |
| --- | --- | --- |
| create | makes one | refused |
| open | refused | opens it |
| open or create | makes one | opens it |

A directory that holds other files is refused in every mode. So are a schema that does not
load, a schema the stored data cannot follow, a database written by a newer format, a damaged
store, a `master.key` that is missing or does not open the data, and a database that another
process (or another handle of this one) holds open. A refusal is an error with the reason, and
the files are left as they are.

## Options of the open call

| Option | Values | Default | Effect |
| --- | --- | --- | --- |
| directory | a path | required | The data directory, the same as a server's |
| schema | the schema text | required | What the database holds and what each principal may do |
| mode | create, open, open or create | open or create in Python, Java and JavaScript; an argument in Rust and C | See [Create or open](#create-or-open) |
| durability | synced, may lose data on power failure | synced | See [What a write survives](#what-a-write-survives) |

Each language writes them its own way:

| Language | Open call | Mode | Durability |
| --- | --- | --- | --- |
| Rust | `Embedded::open_at(dir, schema, mode)`, `Embedded::open_with(dir, schema, mode, durability)` | `Mode::Create`, `Mode::Open`, `Mode::OpenOrCreate` | `Durability::Synced`, `Durability::MayLoseDataOnPowerFailure` |
| Python | `Embedded.open_at(path, schema, mode=..., durability=...)` | `"create"`, `"open"`, `"open_or_create"` | `"synced"`, `"may_lose_data_on_power_failure"` |
| Java | `Embedded.openAt(dir, schema)`, `Embedded.openAt(dir, schema, mode, durability)` | `Embedded.Mode` | `Embedded.Durability` |
| JavaScript | `Embedded.openAt(path, schema, { mode, durability })` | `"create"`, `"open"`, `"openOrCreate"` | `"synced"`, `"mayLoseDataOnPowerFailure"` |
| C | `oliviadb_embedded_open_at(dir, len, schema, len, mode, durability, &err, &err_len)` | 0 create, 1 open, 2 open or create | 0 synced, 1 may lose data on power failure |

## Errors

Two kinds of failure are told apart. The **library** fails when it is not found or has another C ABI
version, the open call is refused (see [Create or open](#create-or-open)), or the database is closed.
A **request** is refused as by a server, with an HTTP status and a problem document.

| Language | Library failure | Refused request |
| --- | --- | --- |
| Rust | `Err(String)` from the open call | `Err(Problem)` from the session |
| Python | `EmbeddedError` (status 0); `ValueError` for an unknown mode or durability | the `OliviaDbError` subclass the HTTP client raises |
| Java | `EmbeddedException` | the `OliviaDbException` subclass the HTTP client throws |
| JavaScript | `EmbeddedError` | the `OliviaDbError` subclass the HTTP client throws |
| C | the open call returns `NULL` with a message; a call returns `-1` with a message | the status and the problem document |

## What a write survives

By default a commit is synced to disk before the call returns, as on the server: an
acknowledged write survives a killed process, a crash of the system and a loss of power, and a
transaction is there whole or not at all.

The other setting is `Durability::MayLoseDataOnPowerFailure` (C: `durability` 1). Commits are
not synced. A killed process still loses nothing; a crash of the system or a power failure can
lose acknowledged writes and can leave a database that does not open. Use it only for data you
can make again.

`open(schema)` without a directory is a third thing, a temporary database for tests
([Embedded aggregates](embedded-aggregates.md)): it is removed when it is closed.

## Closing

Close the database when you are done. Close waits for the calls in progress, stops the
background threads and frees the directory; later calls are refused. In Rust, dropping the value
closes it. A program that ends without closing, or is killed, loses nothing that was
acknowledged: the next open replays the log.

A close is `close()` in every language: Python and Java close at the end of `with` and `try`; Node's
`close()` returns a promise. In C, `oliviadb_embedded_shutdown` closes the database and keeps the handle, so that other
threads get an error and not freed memory; `oliviadb_embedded_close` frees the handle and may
only be called when no thread uses it.

## Threads, processes and fork

One handle serves any number of threads. One process holds a directory at a time.

| Language | Calls | Other processes |
| --- | --- | --- |
| Rust, C | block the calling thread | a child of `fork` is refused |
| Python | block the calling thread; the global interpreter lock is released | a child of `fork` (`multiprocessing`) is refused: use the `spawn` start method |
| Java | block the calling thread, with no monitor held; a virtual thread stays on its carrier | the JVM does not fork |
| Node.js | run on the thread pool (`UV_THREADPOOL_SIZE`, 4 by default) and give promises | a `cluster` worker is another process: its open of the directory is refused |

In Node.js a database belongs to the thread that opened it. It cannot be posted to a worker thread, a second
open of the directory from another thread is refused, and it is closed when its thread ends. To share it,
send the requests to the thread that has it.

A child made by `fork` must not use its parent's handle: it has none of the background threads, and the files
belong to the parent. Every call in such a child is refused, and dropping or closing the handle there leaves
the parent's database alone. (SQLite gives the [same rule](https://www.sqlite.org/howtocorrupt.html).)

## Changing the schema

After your application is updated, open the directory with the new schema version. The rules are
the server's ([schema evolution](schemas.md#change-it-later)): compatible changes are deployed by the open; a
change that the stored data cannot follow is refused, naming each change, and so is an older
version than the one the database holds. For a change that needs the data rewritten, close the
database and use [`oliviadb migrate`](migrations.md) on the directory.

## What can be called

Every route of the [network API](network-api.md) that answers once: aggregates and transactions,
[agent memory](guide-agent-memory.md) and agent state, watches, the change stream, erasure and
the operator's reports. There are no event streams: ask `GET /v1/changes?path=Account&from=now`
for a position, then ask again from that position whenever you want to see what changed.

Nothing goes over the network: nothing listens and nothing is sent. Agent memory works as on a
server with no `models` configured.

## Administration

The program that opens a directory is its administrator, but an ordinary session is not: it
cannot erase a person by accident. Ask for the administrator by name.

| Task | Rust, Python | Java, JavaScript | C |
| --- | --- | --- | --- |
| Erase a data subject, operator reports | `db.admin().session` (Python: `.client`) | `db.admin().client` | `oliviadb_embedded_admin_request` |
| Back up while open | `db.admin().backup` | `db.admin().backup` | `oliviadb_embedded_backup` |
| Restore into a new directory | `Embedded::restore_backup`, `Embedded.restore_backup` | `Embedded.restoreBackup` | `oliviadb_embedded_restore` |
| Release old history now | `db.admin().release_history` | `db.admin().releaseHistory` | `oliviadb_embedded_release_history` |

The erasure of a person is confirmed by a second administrator, as on the server: one session
asks (`POST /v1/admin/aggregates/erase`, answered 202 with a `request_state`), another confirms
it (`POST /v1/admin/confirmations/...`), the first asks again with the `request_state`.

While the database is open, a thread removes expired records and builds new indexes every
second, and another releases old history every ten minutes. History is kept for 30 days, or for
what the server that last ran on the directory was configured to keep. As on a server, nothing
is released for some days after an upgrade or a shortened setting, and for a day after a long
stop.

## The directory and its key

```text
DIR/master.key   the key that opens the encrypted data (mode 0600)
DIR/memory/      the data
```

This is a server's data directory: `oliviadb check --server-dir DIR`, `oliviadb backup
--server-dir DIR` and `oliviadb restore` work on it while it is closed, and `oliviadb-server`
with `"dir": "DIR"` serves it. A server holds the same lock, so the two never run on one
directory at once.

`master.key` lies beside the data, as it does for a server. Whoever can copy the directory can
read everything in it: protect the directory and its backups as you protect the data. The key
cannot be given to the open call instead: the server reads it from this file only, and both use
one layout.

## Size

The engine is one native library that your program loads. The macOS libraries, built as a release builds
them (in MB; compressed with gzip in brackets):

| Library | Used by | arm64 | x86_64 |
| --- | --- | --- | --- |
| `liboliviadb_embedded_ffi` | C, Python | 18.0 (7.6) | 20.7 (8.2) |
| `liboliviadb_embedded_jni` | Java | 18.2 (7.7) | 20.9 (8.3) |
| `liboliviadb_embedded_node` | Node.js | 15.1 (6.5) | 17.0 (7.1) |

A Rust program links the engine in and carries the part of it that it uses.

## Versions and platforms

Use the packages of one release together (Python: `oliviadb-embedded`; Java:
`com.olivia-db:oliviadb-embedded`; JavaScript: `@olivia-db/embedded`; Rust: `oliviadb-embedded`).
Python 3.10 or later, Java 17 or later, Node.js 22.18 or later. The platforms each library is built
and tested on are in [Platforms and languages](platforms.md). A server of the same version opens the
directory; an older directory is upgraded with `oliviadb upgrade`.

## Limits

* One process at a time, on a local file system.
* No authentication, rate limits or audit log: the program and the file permissions are the
  authority.
* A server's configuration file is not read. A directory that was served with its own models
  for agent memory cannot be opened embedded; other server settings (transaction limits, cache
  sizes) are the defaults.
* No DL/I databases, SQL listener or event streams.
* An older directory is not upgraded by opening it: run `oliviadb upgrade` once.
* Windows: a directory cannot be synced there; see [platforms](platforms.md).
