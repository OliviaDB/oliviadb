<!-- SPDX-License-Identifier: Apache-2.0 -->
# Embedded aggregates

The aggregate engine runs in the test's own process, as H2 or SQLite do for relational code: the
server's handlers on a temporary directory, no socket, no container, no server process. It is for
tests and tools: one store per open, one tenant per `fresh_tenant`, no TLS, no high availability, never
a network listener.

| Language | Embedded mode | Status |
| --- | --- | --- |
| Rust | `oliviadb-embedded` (`Embedded`, `Session`) | published |
| Python | `oliviadb.embedded` (`Embedded`, `EmbeddedClient`) over `liboliviadb_embedded_ffi` | this page |
| Java | `com.olivia-db:oliviadb-embedded` (`Embedded`, `EmbeddedClient`) over `liboliviadb_embedded_jni` | this page |
| JavaScript | `@olivia-db/embedded` (`Embedded`, `EmbeddedClient`) over the N-API addon `liboliviadb_embedded_node` | this page |

The embedded client serves the aggregate routes only: agent state, agent memory and the change stream answer
`404` (`no native route POST /v1/state/put`, `POST /v1/memory/remember`, `GET /v1/changes`), so the framework
adapters, which use state and memory, cannot be tested in process: use the container or `OliviaDbServer`
for them.

Where the change stream (`watch`) is needed, `OliviaDbServer` (all four SDKs) with
`oliviadb-server --ephemeral` is the fast path; it needs no Docker (`docs/testing.md`).

## The C library

`oliviadb-embedded-ffi` builds `liboliviadb_embedded_ffi` (`cdylib`), header
`open/crates/oliviadb-embedded-ffi/include/oliviadb_embedded.h`, **C ABI version 1**. The library sets no
global allocator, so the process's own allocator stays in charge (a JVM, CPython and Node choose
theirs), and a panic is caught at the boundary and returned as an error, never unwound into the caller.

| Function | Does |
| --- | --- |
| `oliviadb_embedded_abi_version()` | The ABI version; a binding refuses a library whose version it does not know. |
| `oliviadb_embedded_open(schema, len, &err, &err_len)` | Opens a store for the schema source; `NULL` and a message when the schema is refused. |
| `oliviadb_embedded_fresh_tenant(h, &out, &len)` | The name of a tenant no request has used. |
| `oliviadb_embedded_request(h, tenant, principal, method, path, body, &status, &out, &len)` | One request of the network API's native routes as `principal` of `tenant`: the HTTP status (a refusal too) and the JSON answer or problem document. `-1` and a message when the call itself failed (a body that is not JSON, text that is not UTF-8 (`the request body is not UTF-8`, likewise the tenant, principal, method and path), a panic). |
| `oliviadb_embedded_load_ndjson(h, tenant, principal, text, len, &out, &len)` | Loads NDJSON operations as the fixture loader does; the count or `-1`. **Not all-or-nothing:** the lines are applied in transactions of at most 16, and a refused transaction leaves the ones before it written (40 inserts with a missing parent at line 38: 32 lines stay applied, and the message is `fixture lines from 33: 404 ...`, the first line of the transaction that was refused). Under `txn scope aggregate` a batch of several roots is sent again as one transaction per root. Malformed JSON is found before anything is written. |
| `oliviadb_embedded_free(buf, len)`, `oliviadb_embedded_close(h)` | Free a returned buffer; close the store and remove its files. |

A line of the NDJSON that `load_ndjson` takes is one operation of `POST /v1/txn`, as in the fixtures of
[Testing](testing.md): `{"op": "insert", "path": "Customer/C1", "fields": {"name": "Ann"}}` (blank lines and lines
that start with `#` are skipped).


Strings are UTF-8 with their length, not NUL-terminated. A string that is not UTF-8 is read as an **empty**
string, not refused as such: a request body of the bytes `ff fe` answers `400 malformed json`, and the same
holds for the tenant, the principal and the path. Only the native aggregate routes are served (the handler
`oliviadb_server::native::handle`): any other route (the change stream `GET /v1/changes`, `/v1/memory/*`,
state, SQL, admin) answers `404 not-found` with `no native route METHOD PATH`; for those use the ephemeral
server. No file of an embedded store is synced (a commit reaches the operating system's cache only), which is what makes a
test fast; the store is thrown away with the value. The setting belongs to that store alone (`Config::unsynced`,
`oliviadb_core::vfs::UnsyncedOsVfs`): a Rust program that links `oliviadb-embedded` **and** opens a store it needs
durable (DL/I in process, an embedded server) keeps full durability for that store. The store's directory is `oliviadb-embedded-<pid>-<n>` in the
temporary directory, and `open` removes a directory of that name first: two processes that share one temporary
directory and have the same process id (containers that run `node` as PID 1) must be given a `TMPDIR` each. The answer of a request is the server's: the
same status, body and version as `POST /v1/txn` or `GET /v1/aggregates/...` over HTTP, produced by
the same handler (`oliviadb_server::native::handle`) with a caller built from the tenant and principal.
Tests: `open/crates/oliviadb-embedded-ffi/tests/abi.rs` calls the functions as a C caller does.

Three crates build the libraries; the two bindings are thin (each function is one C ABI call) and keep their
stores behind numbers of a registry (`oliviadb_embedded_ffi::registry`), never pointers, so a stale or forged
handle of a Java or JavaScript program is refused and a close waits for the calls in progress:

| Crate | Library | For |
| --- | --- | --- |
| `oliviadb-embedded-ffi` | `liboliviadb_embedded_ffi` | the C ABI itself; Python (`ctypes`) |
| `oliviadb-embedded-jni` | `liboliviadb_embedded_jni` | Java (`com.oliviadb.embedded.Native`, JNI) |
| `oliviadb-embedded-node` | `liboliviadb_embedded_node` | JavaScript (N-API; the file is loaded as `embedded.node`) |

The JNI library is chosen over Panama because the Java SDKs target release 17 (Panama is final in 22). The N-API
addon declares the few `napi_*` functions it calls itself (the Node API is a stable C ABI), so it needs no
build tool and no crate beyond the C library's; Node supplies them when it loads the file.

Build: `cargo build --release -p oliviadb-embedded-ffi -p oliviadb-embedded-jni -p oliviadb-embedded-node` gives
the three libraries in `target/release/`. The release archives of each platform (Linux and macOS, x86_64 and
aarch64; none on musl) carry them and `oliviadb_embedded.h`; the native image used by the SDKs' CI has them in
`/oliviadb/lib/`. Each SDK ships its library: the wheels of `oliviadb-embedded` (`tools/embedded_wheels.py`), the
jar of `oliviadb-embedded` (`/native/<os>-<arch>/`, `tools/natives.sh`), the npm package `@olivia-db/embedded`
(`native/<os>-<arch>/embedded.node`, `tools/natives.sh`), each taken from the core's release of the same version
and checked against `SHA256SUMS`.

## Python

```python
from oliviadb.embedded import Embedded
from oliviadb.dsl import Db

with Embedded(open("ledger.olv").read()) as store:
    client = store.fresh_tenant("svc")        # a tenant no other client sees
    client.load_ndjson(open("seed.ndjson").read())
    db = Db(client)                            # the generated typed code runs unchanged
```

* `Embedded(schema)` loads the library (`OLIVIADB_EMBEDDED_LIB`, else `oliviadb/_native/`, else
  `OLIVIADB_EMBEDDED_TARGET`) and opens a store; `close()` or leaving the `with` block removes its files (see "A store that is not closed" below).
* `client(tenant, principal)` and `fresh_tenant(principal)` give an `EmbeddedClient`. `Db` takes it where it
  takes an `OliviaDbClient`: it answers the same routes (`request`, `load_ndjson`).
* A refusal raises the same `OliviaDbError` subclass the HTTP client raises (status, problem document,
  members). A failure of the library itself (not found, another ABI version, a refused schema, a closed
  store) is an `EmbeddedError`, a client-side `OliviaDbError` with status 0.
* Not available: the change stream (`watch`; `NotImplementedError`). Use `OliviaDbServer` or the container.
* `pip install oliviadb-embedded` (or `pip install "oliviadb[embedded]"`) installs the wheel that carries the
  library; `OLIVIADB_EMBEDDED_LIB` names another file.
* The tests (`oliviadb-client/tests/test_embedded.py`) skip when the library is not built; with
  `OLIVIADB_REQUIRE_EMBEDDED=1` (`check.sh` and CI set it) a missing library fails them, and `check.sh` runs them
  once more against the installed wheel.

## Java

```java
try (Embedded store = Embedded.open(Files.readString(Path.of("ledger.olv")))) {
    EmbeddedClient client = store.freshTenant("svc"); // a tenant no other client sees
    client.loadNdjson(Files.readString(Path.of("seed.ndjson")));
    Db db = new Db(client);                           // generated typed code runs unchanged
}
```

Import `com.oliviadb.client.dsl.Db`. Generated typed paths and models run unchanged. The generated `<Schema>Db`
class (`ShopDb`) has a `JsonTransport` constructor from 0.6.4 on (code generated by 0.6.0 and 0.6.1 has only ones for
`OliviaDbClient` and `NativeTransport`: regenerate, or use the base `Db` with the generated paths), so `new
ShopDb(embeddedClient)` compiles. On JDK 24 and
later the JVM warns about loading the native library unless it runs with `--enable-native-access=ALL-UNNAMED`
([Spring Boot](spring.md#java-24-and-later-native-access) has the same note).
* `Db` takes any `com.oliviadb.client.JsonTransport` (`OliviaDbClient` is one; `EmbeddedClient` is the in-process
  one). A refusal is the `OliviaDbException` the HTTP client throws (status, problem document); a failure of
  the library itself (not found, another ABI version, a refused schema, a closed store) is an `EmbeddedException`.
* The library is found at `-Doliviadb.embedded.lib=FILE`, else `OLIVIADB_EMBEDDED_LIB`, else the jar's copy for the
  platform, else the library path. An ABI version other than 1 is refused at load.
* Not available: the change stream (`watch`) and the memory and state routes: they answer `404 not-found`
  (`no native route ...`), not an exception that names the embedded mode. The tests (`EmbeddedTest`) skip without the library and fail with
  `OLIVIADB_REQUIRE_EMBEDDED=1`, which `check.sh` and CI set.

## JavaScript

```ts
import { readFileSync } from "node:fs";
import { Embedded } from "@olivia-db/embedded";
import { Db } from "@olivia-db/client/dsl";

const store = Embedded.open(readFileSync("ledger.olv", "utf8"));
const client = store.freshTenant("svc"); // a tenant no other client sees
client.loadNdjson(readFileSync("seed.ndjson", "utf8"));
const db = new Db(client); // generated typed code runs unchanged
store.close();
```

* `Db` takes any `HttpTransport` (`request`, `requestRead`; `OliviaDbClient` is one, `EmbeddedClient` the
  in-process one). A refusal rejects with the `OliviaDbError` subclass the HTTP client throws; a failure of the
  library itself is an `EmbeddedError`.
* The package needs Node 22.18 or later (`engines` of `@olivia-db/embedded`).
* The addon is found at `OLIVIADB_EMBEDDED_LIB`, else the package's `native/<os>-<arch>/embedded.node`. Calls are
  synchronous inside the process (the engine answers in memory).
* Not available: the change stream (`watch`) and the memory and state routes: they answer `404 not-found`
  (`no native route ...`), not an error that names the embedded mode. The tests skip without the addon and fail with
  `OLIVIADB_REQUIRE_EMBEDDED=1`, which `check.sh` and CI set.

## Next

1. Change streams in process (a handle for `GET /v1/changes` frames).
2. Each SDK's contract tests run once more against the embedded client and compare status, body and version with
   the server's on the same schema.
3. A release smoke test that installs each SDK's published package and opens a store.

## A store that is not closed

A store is a directory `oliviadb-embedded-<pid>-<n>` in the temporary directory (`TMPDIR`); an empty one is already
8 MB. `close()` removes it. A process that ends normally without `close()` (a test that failed before its cleanup, a
forgotten close) has the library remove the directories of its open stores at exit (`atexit`; `remove_open_stores()`
in the Rust crate does the same on request). A process that cannot run exit code (`kill -9`, a CI timeout, a crash)
leaves its directory; the next `open` in any process removes the directories of stores whose owning process is gone
(each store holds a lock on `<dir>/.owner`, which the system releases when the process dies; a directory without that
file is removed only when it has been idle for ten minutes). A store in use by another process, also in another
container that shares the temporary directory, is never removed. `remove_stale_stores(parent)` in the Rust crate runs
the same sweep on a directory. The library directory that the Java SDK extracts is a different directory
(see that SDK's page) and is not a store.
