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
| `oliviadb_embedded_request(h, tenant, principal, method, path, body, &status, &out, &len)` | One request of the network API's native routes as `principal` of `tenant`: the HTTP status (a refusal too) and the JSON answer or problem document. `-1` and a message when the call itself failed (a body that is not JSON, a panic). |
| `oliviadb_embedded_load_ndjson(h, tenant, principal, text, len, &out, &len)` | Loads NDJSON operations as the fixture loader does; the count or `-1`. |
| `oliviadb_embedded_free(buf, len)`, `oliviadb_embedded_close(h)` | Free a returned buffer; close the store and remove its files. |

Strings are UTF-8 with their length, not NUL-terminated. The answer of a request is the server's: the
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
  `OLIVIADB_EMBEDDED_TARGET`) and opens a store; `close()` or leaving the `with` block removes its files.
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

* `Db` takes any `com.oliviadb.client.JsonTransport` (`OliviaDbClient` is one; `EmbeddedClient` is the in-process
  one). A refusal is the `OliviaDbException` the HTTP client throws (status, problem document); a failure of
  the library itself (not found, another ABI version, a refused schema, a closed store) is an `EmbeddedException`.
* The library is found at `-Doliviadb.embedded.lib=FILE`, else `OLIVIADB_EMBEDDED_LIB`, else the jar's copy for the
  platform, else the library path. An ABI version other than 1 is refused at load.
* Not available: the change stream (`watch`). The tests (`EmbeddedTest`) skip without the library and fail with
  `OLIVIADB_REQUIRE_EMBEDDED=1`, which `check.sh` and CI set.

## JavaScript

```ts
const store = Embedded.open(readFileSync("ledger.olv", "utf8"));
const client = store.freshTenant("svc"); // a tenant no other client sees
client.loadNdjson(readFileSync("seed.ndjson", "utf8"));
const db = new Db(client); // generated typed code runs unchanged
store.close();
```

* `Db` takes any `HttpTransport` (`request`, `requestRead`; `OliviaDbClient` is one, `EmbeddedClient` the
  in-process one). A refusal rejects with the `OliviaDbError` subclass the HTTP client throws; a failure of the
  library itself is an `EmbeddedError`.
* The addon is found at `OLIVIADB_EMBEDDED_LIB`, else the package's `native/<os>-<arch>/embedded.node`. Calls are
  synchronous inside the process (the engine answers in memory).
* Not available: the change stream (`watch`). The tests skip without the addon and fail with
  `OLIVIADB_REQUIRE_EMBEDDED=1`, which `check.sh` and CI set.

## Next

1. Change streams in process (a handle for `GET /v1/changes` frames).
2. Each SDK's contract tests run once more against the embedded client and compare status, body and version with
   the server's on the same schema.
3. A release smoke test that installs each SDK's published package and opens a store.
