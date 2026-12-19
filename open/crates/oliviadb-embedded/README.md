# oliviadb-embedded

OliviaDB's native aggregates inside a Rust test's own process. `Embedded::open(schema)` starts what
`oliviadb-server` starts for a schema (a store on a temporary directory that is removed when the
value is dropped, the schema's profiles as the access rules, the native data) and answers requests
by calling the server's handlers directly: the same code and the same refusals as over HTTP, with
no socket, no container and no second implementation.

This crate is the supported Rust entry point to OliviaDB's engine in process. The crates it is built
from (`oliviadb-core`, `oliviadb-server` and the others published with it) are internal: they carry no
stability guarantee, are pinned to this crate's exact version, and are not meant to be depended on
directly.

It is for tests of a Rust service against its own schema. It is not a way to run data you want to
keep: use `oliviadb-server` for that.

```toml
[dev-dependencies]
oliviadb-embedded = "0.6"
```

```rust
use oliviadb_embedded::Embedded;

let e = Embedded::open(include_str!("ledger.olv"))?;
let s = e.fresh_tenant("svc");            // its own keyspace: no restart, no key per test
s.load_ndjson(include_str!("fixtures/accounts.ndjson"))?;
let a = s.get("/v1/aggregates/Account/A1")?;
```

Notes:

* The crate links the server's handlers, so a build of a test binary compiles the server
  (about as much as `oliviadb-server` itself).
* Fixtures are one operation per line in the shape of an operation of `POST /v1/txn`, applied in
  transactions of 16 lines.
* For a client that talks to a real server over the wire (any language), see the `OliviaDbContainer`
  of each client and the testing page of the documentation: <https://olivia-db.com>.

Licence: Apache-2.0.
