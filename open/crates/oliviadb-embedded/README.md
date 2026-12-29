# oliviadb-embedded

OliviaDB inside your own Rust program: the server's handlers with no socket and no container.

`Embedded::open_at(dir, schema, mode)` opens a database that stays on disk, in the layout of a
server's data directory, with commits synced before they are acknowledged. `Embedded::open(schema)`
is a temporary database for tests, removed when the value is dropped.

This crate is the supported Rust entry point to OliviaDB's engine in process. The crates it is built
from (`oliviadb-core`, `oliviadb-server` and the others published with it) are internal: they carry no
stability guarantee, are pinned to this crate's exact version, and are not meant to be depended on
directly.

One process holds a database. For several processes or machines, authentication or an audit log,
use `oliviadb-server`: it serves the same directory. See the documentation's "Embedded database".

```toml
[dependencies]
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
