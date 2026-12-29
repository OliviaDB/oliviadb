<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: repositories and queries

`db.repository::<T>()` reads the objects of one type; the handle `db` writes them. This page goes on
from [the model](model.md).

## Reading

| Call | Gives |
|---|---|
| `find(&address)` | `Option` of the object |
| `get(&address)` | the object, or `Error::Refused` of kind `NotFound` |
| `get_with(&address, &[Customer::ORDERS])` | with the children named, at one version |
| `get_all(&addresses)` | in their order; a missing one is not found. Over 100 are several requests |
| `list()`, `list_of(&parent)` | a `Listing` |
| `find_by(Customer::EMAIL, value)` | by a unique index: `Option` |
| `list_by(fields, values)` | by an index that is not unique: a `Listing` |

## Listings

`iter()` reads page by page as it is iterated; `page()` reads one. Each option returns the listing:
`from(key)`, `to(key)` (both inclusive), `where_(Order::TOTAL.ge(x))`, `limit(n)` (of one page),
`descending()`, `after(cursor)`, `as_of(version)` (the profile must say `as_of allowed`),
`snapshot(Snapshot::Required)`. A walk never stops short without an error. A cursor is text
(`to_string()`, `Cursor::new(text)`): hand it to your own caller for the next page.

`descending()` turns a listing by key around. An index listing (`list_by`) comes in the order of the
index itself (a part declared `desc` in the index runs from the highest), and `descending()` on it is
refused with 400.

`src/bin/queries.rs`:

<!-- test: guide-model-rust-classes/src/bin/queries.rs -->
```rust
use oliviadb::model::{EntityDb, Loaded};
use oliviadb::Error;
use shop::{client, money, Customer, Order};

fn numbers(orders: impl Iterator<Item = oliviadb::Result<Loaded<Order>>>) -> oliviadb::Result<Vec<String>> {
    orders.map(|o| Ok(o?.number.clone())).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = EntityDb::open(client()?, &shop::schema())?;
    let customers = db.repository::<Customer>();
    let orders = db.repository::<Order>();
    let ann = db.reference::<Customer>("c1");

    for (number, total) in [("o-2", "15.00"), ("o-3", "99.00"), ("o-4", "7.00")] {
        db.insert_under(&ann, &Order { number: number.into(), total: money(total) })?;
    }

    // One node, or none; with its children; several at once.
    println!("{}", customers.find(&db.reference::<Customer>("nobody"))?.is_some());
    let with = customers.get_with(&ann, &[Customer::ORDERS])?;
    println!("{:?}", numbers(with.orders.iter()?)?);
    let two = orders.get_all(&[ann.child::<Order>("o-3"), ann.child::<Order>("o-1")])?;
    println!("{:?}", two.iter().map(|o| o.number.clone()).collect::<Vec<_>>());

    // Children are read only when asked for.
    let bare = customers.get(&ann)?;
    if let Err(Error::NotLoaded(_)) = bare.orders.iter() {
        println!("orders were not fetched");
    }

    // Listings: iterate for all, page() for one page.
    let listing = orders.list_of(&ann);
    println!("{:?}", numbers(listing.clone().from("o-2").to("o-3").iter())?);
    println!("{:?}", numbers(listing.clone().where_(Order::TOTAL.ge(money("15.00"))).iter())?);
    let page = listing.clone().descending().limit(2).page()?;
    println!("{:?} {}", page.items.iter().map(|o| o.number.clone()).collect::<Vec<_>>(), page.has_more);
    let next = listing.descending().limit(2).after(page.cursor.expect("there is more")).page()?;
    println!("{:?}", next.items.iter().map(|o| o.number.clone()).collect::<Vec<_>>());
    Ok(())
}
```

<!-- test: guide-model-rust-classes/03-queries.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin queries
```

<!-- test: guide-model-rust-classes/03-queries.out -->
```text
false
["o-1", "o-2", "o-3", "o-4"]
["o-3", "o-1"]
orders were not fetched
["o-2", "o-3"]
["o-1", "o-2", "o-3"]
["o-4", "o-3"] true
["o-2", "o-1"]
```

## Writing

| Call | Does |
|---|---|
| `insert(&value)`, `insert_under(&parent, &value)` | a new root, a new child |
| `save(&mut loaded)` | sends the changed fields; refused if the node changed since it was read |
| `update(&before, &after)` | the same, with the new value as a plain struct |
| `save_by_field(&mut loaded)` | guards only the changed fields: two writers of different fields both succeed, and no rule between two fields holds |
| `delete(&loaded or &address)` | the node; with a read value, guarded like `save` |

`delete` removes a node with everything below it, children that somebody added after
you read it included. To be refused in that case, read the node with `fetch` and delete it in one
[transaction](transactions.md). Inserts and saves write one node each. Every write returns a `Receipt`
(`address()`, `version()`, `outcome()`, `replayed()`, `value()`). For many inserts in one request,
queue them in a [transaction](transactions.md).

The calls block. In an async runtime call them in `spawn_blocking`, or connect over the native protocol
with the crate's `async` feature and use the `_async` twins (`open_async`, `find_async`,
`run_txn_async`). Counts, sums, search, change streams and agent memory are not calls on your structs:
use the generated client or the client's own methods beside the model, on the same connection
([typed clients](../../typed-clients.md), [queries](../../queries.md)).

[Changes, history and agent memory](beyond.md) has tested examples of the calls beside the model.

## A page cursor as text

A cursor is opaque text: a web service hands it out and takes it back.

```rust
use oliviadb::model::Cursor;

let next = page.cursor.map(|c| c.to_string());        // into the answer of your service
listing = listing.after(Cursor::new(after));          // and back from ?after=
```

A cursor belongs to its listing: the same parent, node, index and values, `from` and `to`, order and
condition; only `limit` may differ. A cursor of another customer's orders, of another index or of the
opposite order, a text that was cut or changed, and a made-up or empty text all raise an error whose `kind()` is `ErrorKind::InvalidRequest` before
anything is sent. The caller sent it, so answer 400. A condition with a value computed anew for each
request (a moment counted from now) makes another listing each time: carry that value from the first
page to the later ones.

The checksum in the text catches mistakes and is no signature. A cursor can be read (it is base64url)
and can hold keys of the listing: the key the next page starts behind. It grants nothing, since the
server checks every request against the profile. Where a caller of your service must not alter the
position, sign the text and check the signature before you give it to `after`. A signature does not
hide the text: keep the cursor on your server, or encrypt it, where its keys are not for the caller.

With the crates `hmac` and `sha2`:

<!-- test: guide-cursor-rust/Cargo.toml -->
```toml
[package]
name = "signed-cursor"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }
hmac = "0.12"
sha2 = "0.10"

[workspace]
```

<!-- test: guide-cursor-rust/src/main.rs -->
```rust
use hmac::{Hmac, Mac};
use oliviadb::model::Cursor;
use sha2::Sha256;

fn mac(cursor: &str, key: &[u8]) -> Hmac<Sha256> {
    Hmac::<Sha256>::new_from_slice(key).expect("any length").chain_update(cursor)
}

fn sign(cursor: &Cursor, key: &[u8]) -> String {
    let text = cursor.to_string();
    let tag: String = mac(&text, key).finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{text}~{tag}")
}

/// The cursor, or `None` when the signature is not of it.
fn open(signed: &str, key: &[u8]) -> Option<Cursor> {
    let (text, tag) = signed.rsplit_once('~')?;
    let tag: Vec<u8> = (0..tag.len()).step_by(2).map(|i| u8::from_str_radix(tag.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    mac(text, key).verify_slice(&tag).ok()?;
    Some(Cursor::new(text))
}

fn main() {
    let key = b"32 bytes from your secret store.";
    let signed = sign(&Cursor::new("the text of page.cursor"), key);
    println!("{:?}", open(&signed, key).map(|c| c.to_string()));
    println!("{:?}", open(&format!("T{}", &signed[1..]), key).map(|c| c.to_string()));
}
```

<!-- test: guide-cursor-rust/01-cursor.sh -->
```sh
cargo run -q
```

<!-- test: guide-cursor-rust/01-cursor.out -->
```text
Some("the text of page.cursor")
None
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write the reads our screens need on the OliviaDB model: an index
    for each lookup by business key and a paged listing for each list, with the cursor passed through our
    API. Add a test and show me its output.
    ```
