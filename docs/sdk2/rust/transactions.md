<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: transactions

A transaction is a closure. It **reads first, then writes**; when it returns `Ok`, everything it
queued is sent as one request that happens completely or not at all. When data it read changed
meanwhile, it runs again (four attempts in all; `TxnOptions::max_attempts`). `db.transaction(work)`
runs it once. An `Err` sends nothing.

| In a transaction | What the commit depends on |
|---|---|
| `tx.get`, `tx.find`, `tx.get_all` | the node as read; a node that was not there must still not be there |
| `tx.get_with`, `tx.list::<T>(&parent)` | the node and everything under it |
| `tx.peek` | nothing |
| `tx.find_by_unguarded`, `tx.list_unguarded`, `tx.list_by_unguarded` | nothing: `get` what your decision rests on |

Writes that need no read: `tx.increment`, `tx.set`, `tx.check(&at, condition)` (or `check_named`) and
`tx.require(&at, Customer::WITHIN_CREDIT)`. A `require` of an `after` condition is judged on the
result of the whole transaction.

`src/bin/work.rs`:

<!-- test: guide-model-rust-classes/src/bin/work.rs -->
```rust
use oliviadb::model::{Decimal, EntityDb, Tx, TxnOptions};
use oliviadb::Error;
use shop::{client, money, Customer, Order, ShopError};

fn place(db: &EntityDb, tx: &mut Tx, number: &str, total: &str) -> Result<Decimal, ShopError> {
    let ann = db.reference::<Customer>("c1");
    let customer = tx.get(&ann)?; // read first
    tx.increment(&ann, Customer::OWED, money(total))?; // then write
    tx.require(&ann, Customer::WITHIN_CREDIT)?;
    tx.insert_under(&ann, &Order { number: number.into(), total: money(total) })?;
    Ok(customer.owed.clone())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = EntityDb::open(client()?, &shop::schema())?;
    let customers = db.repository::<Customer>();
    let ann = db.reference::<Customer>("c1");

    println!("owed before {}", db.run_txn(|tx| place(&db, tx, "t-1", "100.00"))?);

    // The application's own key: the same work is done once, after a restart too.
    for _ in 0..2 {
        let done = db.run_txn_with(TxnOptions::new().key("order t-2"), |tx| place(&db, tx, "t-2", "10.00"));
        match done {
            Ok(_) => println!("placed"),
            Err(ShopError::Db(Error::AlreadyCommitted { result, .. })) => {
                println!("already placed: {} writes", result.receipts.len())
            }
            Err(e) => return Err(e.into()),
        }
    }

    // A declared condition refuses the whole transaction.
    if let Err(refused) = db.run_txn(|tx| place(&db, tx, "t-3", "1000.00")) {
        println!("refused: {refused}");
    }

    // A stale save: somebody else wrote the node after it was read.
    let mut mine = customers.get(&ann)?;
    let mut theirs = customers.get(&ann)?;
    theirs.note = Some("calls on Mondays".into());
    db.save(&mut theirs)?;
    mine.note = Some("prefers email".into());
    if let Err(Error::ConcurrentUpdate(_)) = db.save(&mut mine) {
        let mut fresh = customers.get(&ann)?;
        fresh.note = Some("prefers email".into());
        db.save(&mut fresh)?;
    }
    println!("{}", customers.get(&ann)?.note.as_deref().unwrap_or(""));

    let late = db.run_txn(|tx| -> oliviadb::Result<()> {
        tx.increment(&ann, Customer::OWED, money("1.00"))?;
        tx.get(&ann)?;
        Ok(())
    });
    if let Err(Error::ReadAfterWrite(_)) = late {
        println!("read first, then write");
    }
    Ok(())
}
```

<!-- test: guide-model-rust-classes/04-work.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin work
```

<!-- test: guide-model-rust-classes/04-work.out -->
```text
owed before 0.00
placed
already placed: 3 writes
refused: over the credit limit
prefers email
read first, then write
```

The closure is `FnMut` because it may run more than once: clone what you move into a write, and send
mail and take payments after the commit. A failed `check` or `require`, or an insert of a node that
exists, is not run again.

## Write only if nothing changed since the read { #if-version }

A web application reads a node in one request and writes it in a later one. Hand the version of what
you showed to the browser as the `ETag`, and give it back to the write as the version of `save_if_version`, `update_if_version` or `delete_if_version`: the write happens
only if the node was not written since. Otherwise it is `Error::ConcurrentUpdate`, and nothing is written.

* What counts is the node itself. A write of another node, of a child or of the parent does not
  refuse it.
* A node deleted and made again is refused.
* A version older than the history the server keeps is refused too (the same error, with status 410): read again.
* The version says when the node was read. It is not a counter of the node: it moves with writes
  anywhere. Hand it back as it came, and do not compare two of them yourself.
* In a transaction that runs again, your version stays the one you gave. A run that it refuses is
  not repeated.
* It works over HTTP and over the native protocol, with the `*_async` names on tokio.

<!-- test: guide-model-rust-classes/src/bin/etag.rs -->
```rust
use oliviadb::model::{EntityDb, Version};
use oliviadb::Error;
use shop::{client, Customer};

/// GET: the ETag of what the page shows.
fn show(db: &EntityDb) -> Result<String, Box<dyn std::error::Error>> {
    let customer = db.repository::<Customer>().get(&db.reference::<Customer>("c1"))?;
    Ok(format!("\"{}\"", customer.version().ok_or("no version")?))
}

/// PUT with If-Match: 204, or 412 when the customer was written since the GET.
fn edit(db: &EntityDb, note: &str, if_match: &str) -> Result<u16, Box<dyn std::error::Error>> {
    let version = Version::parse(if_match.trim_matches('"'))?;
    let mut customer = db.repository::<Customer>().get(&db.reference::<Customer>("c1"))?;
    customer.note = Some(note.into());
    match db.save_if_version(&mut customer, version) {
        Ok(_) => Ok(204),
        Err(Error::ConcurrentUpdate(_)) => Ok(412),
        Err(e) => Err(e.into()),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = EntityDb::open(client()?, &shop::schema())?;
    let etag = show(&db)?;
    println!("{}", edit(&db, "calls on Fridays", &etag)?);
    println!("{}", edit(&db, "prefers email", &etag)?); // the ETag from before that write
    println!("{}", edit(&db, "prefers email", &show(&db)?)?);
    Ok(())
}
```

<!-- test: guide-model-rust-classes/09-etag.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin etag
```

<!-- test: guide-model-rust-classes/09-etag.out -->
```text
204
412
204
```

## Options of a transaction

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `key` | none | a durable key of your application: work whose key has committed is not run again, and you are told it already committed | a thing that must happen once across restarts |
| `max_attempts` | 4 | how often the work runs at most when the data it read changed | more for a node that many writers change |

Pass them to `run_txn_with`: `TxnOptions::new().key("order-7").max_attempts(2)`.

## When the answer is lost

With `idempotency keep` in the profile the SDK sends every write under a key of its own and, when no
answer comes, sends the same request again. If that fails too you get `Error::OutcomeUnknown`, and
`db.txn_result(&key)` says whether it committed.

Give `run_txn_with` your own durable key (`TxnOptions::new().key(..)`) to do a thing once across
restarts. When the key has a stored result, the closure is not run and you get
`Error::AlreadyCommitted`: **this is the success path of a restart**, and `result.receipts` holds a
receipt for each write. The server keeps the result for
the profile's `idempotency keep`. After that it no longer knows the key, and a repeat under it runs
the work again as a new request. Where a repeat can come later than that, make it harmless in the data:
give the node that the work inserts the request's own id as its key, so that the second insert is
refused because the node exists.

## Two copies of one request at once

A key names **one set of writes**. A copy that arrives after the first has committed finds the stored
result and does not run the work (`Error::AlreadyCommitted`). Copies that run **at the same moment** find none, so
each runs it: when they queue the same writes, each succeeds; when they differ, for example because
the work takes the current time or makes an id itself, the later one is refused with 409
`idempotency-conflict` (`Refusal::IdempotencyConflict`).

So take such values from the request where you can, and otherwise take them before the first attempt
and store them with the record. Copies of a request each have their own, so treat a conflict whose key
has a result as done and read the record; do not answer it as a failure. Eight copies at once:

<!-- test: guide-model-rust-classes/src/bin/twice.rs -->
```rust
use std::time::{SystemTime, UNIX_EPOCH};

use oliviadb::model::{EntityDb, Tx, TxnOptions};
use oliviadb::{Error, Refusal};
use shop::{client, money, Customer, Order, ShopError};

fn place_once(db: &EntityDb, request_id: &str, total: &str) -> Result<(), ShopError> {
    let ann = db.reference::<Customer>("c1");
    // Once for this copy, not inside the work.
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let work = |tx: &mut Tx| -> Result<(), ShopError> {
        tx.increment(&ann, Customer::OWED, money(total))?;
        tx.set(&ann, Customer::NOTE, Some(format!("last order at {at}")))?;
        tx.insert_under(&ann, &Order { number: request_id.into(), total: money(total) })?;
        Ok(())
    };
    match db.run_txn_with(TxnOptions::new().key(request_id), work) {
        Ok(()) => Ok(()),
        Err(ShopError::Db(Error::AlreadyCommitted { .. })) => Ok(()), // done earlier
        // Another copy of this request committed it, unless the key was used for something else.
        Err(ShopError::Db(e))
            if matches!(e.refusal(), Some(Refusal::IdempotencyConflict)) && db.txn_result(request_id)?.is_some() =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = EntityDb::open(client()?, &shop::schema())?;
    let customers = db.repository::<Customer>();
    let ann = db.reference::<Customer>("c1");
    let before = customers.get(&ann)?.owed.clone();
    let done = std::thread::scope(|scope| {
        let copies: Vec<_> = (0..8).map(|_| scope.spawn(|| place_once(&db, "t-9", "10.00").is_ok())).collect();
        copies.into_iter().map(|c| c.join().unwrap_or(false)).filter(|ok| *ok).count()
    });
    let up = customers.get(&ann)?.owed.try_sub(&before)?;
    println!("{done} copies answered, owed went up by {up}");
    Ok(())
}
```

<!-- test: guide-model-rust-classes/08-twice.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin twice
```

<!-- test: guide-model-rust-classes/08-twice.out -->
```text
8 copies answered, owed went up by 10.00
```

A key names one request: the same conflict appears when an application reuses a key for another
request, so make the key from the request and nothing else.

A transaction that only reads still confirms what it read. With more than 100 nodes, or a dependency
on everything under a node, that needs the write scope: a read-only key gets 403.

## Several products in one transaction

An order with its lines, three levels deep (`Customer`, `Order`, `Line`), takes stock from several
products, all or none. A number of items is an integer field (`i32`, no `ty` needed). The profile
says `txn scope cross`, because the products are other aggregates, and the grant of a child names its
whole path. The time and the order's number are taken before the transaction, so that a second run
of the closure queues the same writes.

`Cargo.toml`:

<!-- test: guide-stock-rust/Cargo.toml -->
```toml
[package]
name = "stock"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

`src/lib.rs`:

<!-- test: guide-stock-rust/src/lib.rs -->
```rust
use oliviadb::model::{Children, Timestamp};
use oliviadb::schema::{Profile, Schema};

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Product {
    #[olv(key, ty = "string(16)")]
    pub sku: String,
    #[olv(field)]
    pub stock: i32,
}

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Customer {
    #[olv(key, ty = "string(16)")]
    pub id: String,
    #[olv(children)]
    pub orders: Children<Order>,
}

#[derive(oliviadb::Node, Debug)]
#[olv(child, parent = Customer, unique, model)]
pub struct Order {
    #[olv(key, ty = "string(36)")]
    pub number: String,
    #[olv(field, ty = "timestamp")]
    pub placed: Timestamp,
    #[olv(children)]
    pub lines: Children<Line>,
}

#[derive(oliviadb::Node, Debug)]
#[olv(child, parent = Order, unique, model)]
pub struct Line {
    #[olv(key, ty = "string(16)")]
    pub sku: String,
    #[olv(field)]
    pub quantity: i32,
}

pub fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "txn scope cross max 50 records",
        "get Product/{sku}",
        "insert Product",
        "update Product/{sku}",
        "get Customer/{id}/**",
        "insert Customer",
        "insert Customer/{id}/Order",
        "insert Customer/{id}/Order/{number}/Line",
    ] {
        app = app.line(line);
    }
    Schema::new("stock", 1)
        .node::<Product>()
        .node::<Customer>()
        .node::<Order>()
        .node::<Line>()
        .profile(app)
}
```

`src/bin/schema.rs`:

<!-- test: guide-stock-rust/src/bin/schema.rs -->
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(oliviadb::schema::cli::run(&stock::schema(), &args));
}
```

`src/bin/order.rs`:

<!-- test: guide-stock-rust/src/bin/order.rs -->
```rust
use std::time::{SystemTime, UNIX_EPOCH};

use oliviadb::model::{EntityDb, Timestamp};
use stock::{schema, Customer, Line, Order, Product};

fn now() -> Timestamp {
    let micros = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64);
    Timestamp { micros }
}

#[derive(Debug)]
enum OrderError {
    OutOfStock(String),
    Db(oliviadb::Error),
}

impl From<oliviadb::Error> for OrderError {
    fn from(e: oliviadb::Error) -> Self {
        OrderError::Db(e)
    }
}

fn place(db: &EntityDb, number: &str, wanted: &[(&str, i32)]) -> Result<(), OrderError> {
    let customer = db.reference::<Customer>("c1");
    let placed = now();
    db.run_txn(|tx| {
        // Read first: the commit holds only if these products did not change meanwhile.
        let mut taken = Vec::new();
        for &(sku, quantity) in wanted {
            let product = db.reference::<Product>(sku);
            if tx.get(&product)?.stock < quantity {
                return Err(OrderError::OutOfStock(sku.to_string()));
            }
            taken.push((product, sku, quantity));
        }
        let order = Order { number: number.into(), placed, lines: Default::default() };
        tx.insert_under(&customer, &order)?;
        let at = customer.child::<Order>(number);
        for (product, sku, quantity) in taken {
            tx.increment(&product, Product::STOCK, -quantity)?;
            tx.insert_under(&at, &Line { sku: sku.into(), quantity })?;
        }
        Ok(())
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = oliviadb::Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &schema())?;
    db.insert(&Product { sku: "lamp".into(), stock: 3 })?;
    db.insert(&Product { sku: "chair".into(), stock: 1 })?;
    db.insert(&Customer { id: "c1".into(), orders: Default::default() })?;

    place(&db, "o-1", &[("lamp", 2), ("chair", 1)]).map_err(|e| format!("{e:?}"))?;
    if let Err(refused) = place(&db, "o-2", &[("lamp", 1), ("chair", 1)]) {
        println!("refused: {refused:?}");
    }
    let products = db.repository::<Product>();
    for sku in ["lamp", "chair"] {
        println!("{sku} left: {}", products.get(&db.reference::<Product>(sku))?.stock);
    }
    Ok(())
}
```

<!-- test: guide-stock-rust/01-server.sh -->
```sh
cargo run -q --bin schema -- --out stock.olv
oliviadb dev stock.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-stock-rust/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin order
```

<!-- test: guide-stock-rust/02-run.out -->
```text
refused: OutOfStock("chair")
lamp left: 1
chair left: 0
```

## How large a transaction may be

A transaction within one aggregate (`txn scope aggregate`) has that aggregate as its bound. One that
writes several aggregates (`txn scope cross`) writes at most **100 records** (16 on servers before
0.7.1) unless the profile says another number; a larger one is refused with 413, an error with `ErrorKind::TooLarge`, and nothing of it is written. A record here
is an aggregate record, a root node with everything below it: a root and ten of its children are one
record, ten products are ten. Say the number your largest business operation needs in the profile:

```rust
app = app.line("txn scope cross max 50 records");   // a line of the Profile
```

The profile is part of the schema: emit it again, raise the schema version and
[deploy](deploy.md). The server can also bound what profiles may ask for
([cross-aggregate transactions](../../consistency-transactions.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, turn <use case> into one `run_txn` on the OliviaDB model: read
    first, a declared condition for the rule that must hold, and the request id as the idempotency key.
    Write a test with two concurrent callers and show me that the rule holds.
    ```
