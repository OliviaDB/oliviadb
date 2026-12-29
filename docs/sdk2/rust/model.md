<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: the model

Your structs are what the SDK reads, writes and returns. Attributes say what the database needs to
know.

| Word | Is |
|---|---|
| aggregate | a root object and everything that belongs to it: stored and guarded together |
| child | a node that belongs to one parent |
| key | what names a node among its siblings |
| address | the chain of types and keys from the root: `db.reference::<Customer>("c1").child::<Order>("o-1")` |

## A model with all the parts

`Cargo.toml`:

<!-- test: guide-model-rust-classes/Cargo.toml -->
```toml
[package]
name = "shop"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

`src/lib.rs`:

<!-- test: guide-model-rust-classes/src/lib.rs -->
```rust
use oliviadb::model::{Children, Decimal, Ref, Version};
use oliviadb::schema::{Index, Profile, Schema};
use oliviadb::Error;

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Manager {
    #[olv(key, ty = "string(8)")]
    pub id: String,
    #[olv(field, ty = "string(80)")]
    pub name: String,
}

/// A value type: a newtype is stored as what it holds.
#[derive(oliviadb::Value, Debug, Clone, PartialEq)]
pub struct Email(pub String);

/// An enum is stored as its codes.
#[derive(oliviadb::Value, Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    #[olv(code = "R")]
    Retail,
    #[olv(code = "B")]
    Business,
}

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model, condition(within_credit = "after owed <= credit"))]
pub struct Customer {
    #[olv(key, ty = "string(32)")]
    pub id: String,
    #[olv(field, ty = "string(120)")]
    pub email: Email,
    #[olv(field)]
    pub segment: Segment,
    #[olv(field, ty = "ref Manager")]
    pub manager: Option<Ref<Manager>>,
    #[olv(field, ty = "decimal(12,2)")]
    pub owed: Decimal,
    #[olv(field, ty = "decimal(12,2)")]
    pub credit: Decimal,
    #[olv(field, ty = "string(200)", pii)]
    pub note: Option<String>,
    #[olv(children)]
    pub orders: Children<Order>,
    /// The version the node was read at.
    #[olv(version)]
    pub version: Version,
}

#[derive(oliviadb::Node, Debug)]
#[olv(child, parent = Customer, unique, model)]
pub struct Order {
    #[olv(key, ty = "string(36)")]
    pub number: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub total: Decimal,
}

/// Part of a customer, to read only.
#[derive(oliviadb::Node, Debug)]
#[olv(projection = Customer)]
pub struct CustomerContact {
    #[olv(field)]
    pub email: Email,
}

pub fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope cross",
        "get Manager/{id}",
        "insert Manager",
        "get Customer/{id}/**",
        "insert Customer",
        "update Customer/{id}",
        "insert Customer/{id}/Order",
        "list Customer/{id}/Order limit 100",
        "lookup customer_by_email -> Customer",
    ] {
        app = app.line(line);
    }
    Schema::new("shop", 1)
        .node::<Manager>()
        .node::<Customer>()
        .node::<Order>()
        .index(Index::new::<Customer>("customer_by_email", &["email"]).unique())
        .profile(app)
}

/// The refusals the shop knows, under its own names.
#[derive(Debug)]
pub enum ShopError {
    EmailTaken,
    CreditExceeded,
    Db(Error),
}

impl From<Error> for ShopError {
    fn from(e: Error) -> Self {
        match &e {
            Error::Refused(r) if r.index.as_deref() == Some("customer_by_email") => ShopError::EmailTaken,
            Error::Refused(r) if r.condition.as_deref() == Some("within_credit") => ShopError::CreditExceeded,
            _ => ShopError::Db(e),
        }
    }
}

impl std::fmt::Display for ShopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShopError::EmailTaken => f.write_str("another customer has this email"),
            ShopError::CreditExceeded => f.write_str("over the credit limit"),
            ShopError::Db(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ShopError {}

pub fn client() -> Result<oliviadb::Client, Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    Ok(oliviadb::Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?)
}

pub fn money(text: &str) -> Decimal {
    Decimal::parse(text).expect("an amount")
}
```

## The attributes

| Attribute | Says |
|---|---|
| `#[derive(oliviadb::Node)]`, `#[olv(aggregate, model)]` | a root type |
| `#[olv(child, parent = T, unique, model)]` | a child type of `T`; `unique`: one child per key, `duplicate`: twins may share a key |
| `#[olv(key, ty = "..")]` | a key part, in the order of the struct |
| `#[olv(field, ty = "..", pii)]` | a field; `renamed_from`, `label` |
| `#[olv(children)]` on `Children<T>` | the fetched children; not a stored field |
| `#[olv(version)]` on `Version` | the version the node was read at |
| `condition(name = "after ..")` | a rule the server can check; it becomes `Type::NAME` |
| `#[olv(projection = T)]` | a struct that reads part of a node, read only |
| `#[derive(oliviadb::Value)]` | a newtype, or an enum with `#[olv(code = "R")]` |

`Option<X>` is an optional field, `Ref<T>` a stored reference. The indexes and the profile are added
to the `Schema`; a unique index gives `find_by`. Every field and collection of a model struct becomes a
constant (`Customer::EMAIL`, `Customer::ORDERS`), so a misspelled name does not compile.

## Types of other crates

A field of a model can be a type of `rust_decimal`, `chrono` or `time`. Turn on the feature of the
same name:

| Feature | Field types | Field of the schema | Note |
|---|---|---|---|
| `rust_decimal` | `rust_decimal::Decimal` | the `decimal(p,s)` you give in `ty` | a number of more than 29 digits is an error when read |
| `chrono` | `NaiveDate`, `DateTime<Utc>` | `date`, `timestamp` | |
| `time` | `time::Date`, `time::OffsetDateTime` | `date`, `timestamp` | |

A timestamp keeps microseconds; digits below are cut off towards the earlier instant. The same
features give `From` and `TryFrom` between these types and `Decimal`, `Date` and `Timestamp` of the
library.

`Cargo.toml`:

<!-- test: guide-types-rust/Cargo.toml -->
```toml
[package]
name = "billing"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1", features = ["rust_decimal", "chrono"] }
rust_decimal = "1"
chrono = "0.4"

[workspace]
```

`src/lib.rs`:

<!-- test: guide-types-rust/src/lib.rs -->
```rust
use chrono::{DateTime, NaiveDate, Utc};
use oliviadb::schema::{Profile, Schema};
use rust_decimal::Decimal;

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Invoice {
    #[olv(key, ty = "string(12)")]
    pub number: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub total: Decimal,
    #[olv(field)]
    pub due: NaiveDate,
    #[olv(field)]
    pub sent: DateTime<Utc>,
}

pub fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in ["consistency strong", "idempotency keep 1d", "get Invoice/{id}", "insert Invoice", "update Invoice/{id}"] {
        app = app.line(line);
    }
    Schema::new("billing", 1).node::<Invoice>().profile(app)
}
```

`src/bin/schema.rs`:

<!-- test: guide-types-rust/src/bin/schema.rs -->
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(oliviadb::schema::cli::run(&billing::schema(), &args));
}
```

`src/main.rs`:

<!-- test: guide-types-rust/src/main.rs -->
```rust
use billing::Invoice;
use chrono::{NaiveDate, TimeZone, Utc};
use oliviadb::model::EntityDb;
use oliviadb::Client;
use rust_decimal::Decimal;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &billing::schema())?;

    db.insert(&Invoice {
        number: "I-1".into(),
        total: "120.50".parse::<Decimal>()?,
        due: NaiveDate::from_ymd_opt(2027, 1, 31).ok_or("no such day")?,
        sent: Utc.with_ymd_and_hms(2027, 1, 2, 9, 30, 0).single().ok_or("no such instant")?,
    })?;
    let invoice = db.repository::<Invoice>().get(&db.reference::<Invoice>("I-1"))?;
    println!("{} {} due {} sent {}", invoice.number, invoice.total, invoice.due, invoice.sent.to_rfc3339());
    Ok(())
}
```

<!-- test: guide-types-rust/01-run.sh -->
```sh
cargo run -q --bin schema -- --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin billing
```

It prints:

<!-- test: guide-types-rust/01-run.out -->
```text
I-1 120.50 due 2027-01-31 sent 2027-01-02T09:30:00+00:00
```

## Refusals under your own names

The SDK returns `Error::Refused` with the kind, the path, the index or the condition. Turn it into
your own error once, with `From`, as `ShopError` above does: `?` then gives your type, in
`run_txn` too.

## Model your domain

Say `unique` on a child whose key identifies it: there is one such child per parent, and you can
insert it with its own children in one transaction. Say `duplicate` where several children may have
the same key; the server then names each by the key and an ordinal, which is known once the insert
has committed.

A newtype that derives `oliviadb::Value` is stored as **one** value. A value of several parts, such
as an amount with its currency or a postal address, is not a field type: store its parts as fields
and give the value back from a method, as `Purchase::total` does below. Where a node has several of
them, make them children.

An index on a child type lists the nodes of **all** parents. `list_by` names an index by its fields
and walks it in its order, so an index on `placed desc` gives the newest first. With
`(status, placed)` and one value, for `status`, it gives the nodes of that status, newest first. A
node in such a list does not say which parent it belongs to: keep the parent's key in a field. Give
a child that you list this way a key that is unique under its parent (`unique`), and grant the index
to the profile (`lookup <index> -> <aggregate>`).

`delete` removes a node with everything below it.

`Cargo.toml`:

<!-- test: guide-domain-rust/Cargo.toml -->
```toml
[package]
name = "orders"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

`src/lib.rs`:

<!-- test: guide-domain-rust/src/lib.rs -->
```rust
use oliviadb::model::{Children, Decimal, Timestamp};
use oliviadb::schema::{Index, Profile, Schema};

/// Not a field type: the node stores its parts and gives the value back.
pub struct Money {
    pub amount: Decimal,
    pub currency: String,
}

#[derive(oliviadb::Value, Debug, Clone, Copy, PartialEq)]
pub enum Status {
    #[olv(code = "OPEN")]
    Open,
    #[olv(code = "PAID")]
    Paid,
}

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Buyer {
    #[olv(key, ty = "string(32)")]
    pub id: String,
    #[olv(field, ty = "string(120)")]
    pub name: String,
    #[olv(children)]
    pub purchases: Children<Purchase>,
}

#[derive(oliviadb::Node, Debug)]
#[olv(child, parent = Buyer, unique, model)]
pub struct Purchase {
    #[olv(key, ty = "string(36)")]
    pub number: String,
    #[olv(field)]
    pub status: Status,
    #[olv(field, ty = "timestamp")]
    pub placed: Timestamp,
    /// A listing shows the node, not its parent.
    #[olv(field, ty = "string(32)")]
    pub buyer_id: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub amount: Decimal,
    #[olv(field, ty = "string(3)")]
    pub currency: String,
}

impl Purchase {
    pub fn total(&self) -> Money {
        Money { amount: self.amount.clone(), currency: self.currency.clone() }
    }
}

pub fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope cross",
        "get Buyer/{id}/**",
        "insert Buyer",
        "delete Buyer/{id}",
        "insert Buyer/{id}/Purchase",
        "lookup purchase_by_status -> Buyer",
        "lookup purchase_by_time -> Buyer",
    ] {
        app = app.line(line);
    }
    Schema::new("orders", 1)
        .node::<Buyer>()
        .node::<Purchase>()
        .index(Index::new::<Purchase>("purchase_by_status", &["status", "placed desc"]))
        .index(Index::new::<Purchase>("purchase_by_time", &["placed desc"]))
        .profile(app)
}
```

`src/bin/schema.rs`:

<!-- test: guide-domain-rust/src/bin/schema.rs -->
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(oliviadb::schema::cli::run(&orders::schema(), &args));
}
```

<!-- test: guide-domain-rust/01-server.sh -->
```sh
cargo run -q --bin schema -- --out domain.olv
oliviadb dev domain.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`src/bin/newest.rs`:

<!-- test: guide-domain-rust/src/bin/newest.rs -->
```rust
use oliviadb::model::{Decimal, EntityDb, Timestamp};
use orders::{schema, Buyer, Purchase, Status};

/// Ten o'clock UTC on a day of January 2026.
fn january(day: i64) -> Timestamp {
    Timestamp { micros: (1_767_261_600 + (day - 1) * 86_400) * 1_000_000 }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = oliviadb::Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &schema())?;

    for (id, name) in [("b1", "Ann"), ("b2", "Bob")] {
        db.insert(&Buyer { id: id.into(), name: name.into(), purchases: Default::default() })?;
    }
    for (number, buyer, day) in [("p-1", "b1", 1), ("p-2", "b2", 2), ("p-3", "b1", 3)] {
        let purchase = Purchase {
            number: number.into(),
            status: Status::Open,
            placed: january(day),
            buyer_id: buyer.into(),
            amount: Decimal::parse("10.00").expect("an amount"),
            currency: "EUR".into(),
        };
        db.insert_under(&db.reference::<Buyer>(buyer), &purchase)?;
    }

    let purchases = db.repository::<Purchase>();
    for p in purchases.list_by(Purchase::PLACED, ())?.limit(2).page()?.items {
        println!("{} of {} {}", p.number, p.buyer_id, p.total().amount);
    }
    let mut open = vec![];
    for p in purchases.list_by((Purchase::STATUS, Purchase::PLACED), (Status::Open,))?.iter() {
        open.push(p?.number.clone());
    }
    println!("open: {}", open.join(" "));

    db.delete(&db.reference::<Buyer>("b1"))?;
    let mut left = vec![];
    for p in purchases.list_by(Purchase::PLACED, ())?.iter() {
        left.push(p?.number.clone());
    }
    println!("left: {}", left.join(" "));
    Ok(())
}
```

<!-- test: guide-domain-rust/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin newest
```

<!-- test: guide-domain-rust/02-run.out -->
```text
p-3 of b1 10.00
p-2 of b2 10.00
open: p-3 p-2 p-1
left: p-2
```

## Using it

`src/bin/schema.rs`:

<!-- test: guide-model-rust-classes/src/bin/schema.rs -->
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(oliviadb::schema::cli::run(&shop::schema(), &args));
}
```

<!-- test: guide-model-rust-classes/01-server.sh -->
```sh
cargo run -q --bin schema -- --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`src/bin/try_model.rs`:

<!-- test: guide-model-rust-classes/src/bin/try_model.rs -->
```rust
use oliviadb::model::{EntityDb, Ref};
use shop::{client, money, Customer, CustomerContact, Email, Manager, Order, Segment, ShopError};

fn customer(id: &str, email: &str, credit: &str) -> Customer {
    Customer {
        id: id.into(),
        email: Email(email.into()),
        segment: Segment::Retail,
        manager: None,
        owed: money("0.00"),
        credit: money(credit),
        note: None,
        orders: Default::default(),
        version: Default::default(),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = EntityDb::open(client()?, &shop::schema())?;
    db.insert(&Manager { id: "m1".into(), name: "Grace".into() })?;
    let grace = db.reference::<Manager>("m1");

    let mut ann = customer("c1", "ann@example.com", "500.00");
    ann.manager = Some(Ref::from(&grace));
    db.insert(&ann)?;
    let at = db.reference::<Customer>("c1");
    db.insert_under(&at, &Order { number: "o-1".into(), total: money("40.00") })?;

    let customers = db.repository::<Customer>();
    let found = customers.find_by(Customer::EMAIL, Email("ann@example.com".into()))?.expect("inserted above");
    println!("{} {:?} {}", found.id, found.segment, found.email.0);
    if let Some(manager) = &found.manager {
        println!("manager: {}", db.repository::<Manager>().get(manager)?.name);
    }
    let contact = db.repository::<CustomerContact>().get(&db.reference::<CustomerContact>("c1"))?;
    println!("contact: {}", contact.email.0);

    let second = customer("c2", "ann@example.com", "0.00");
    match db.insert(&second).map_err(ShopError::from) {
        Err(refused) => println!("refused: {refused}"),
        Ok(_) => unreachable!("the email is taken"),
    }
    Ok(())
}
```

<!-- test: guide-model-rust-classes/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin try_model
```

<!-- test: guide-model-rust-classes/02-run.out -->
```text
c1 Retail ann@example.com
manager: Grace
contact: ann@example.com
refused: another customer has this email
```

## Arithmetic on money

A `decimal(12,2)` field is `oliviadb::model::Decimal`, which is exact: `try_add`, `try_sub`,
`try_mul`, `try_neg`, the usual comparisons, and `try_scale_to`, which refuses to drop a digit that
is not zero. To round, `round_to` takes the mode:

<!-- test: guide-money-rust/Cargo.toml -->
```toml
[package]
name = "money"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

<!-- test: guide-money-rust/src/main.rs -->
```rust
use oliviadb::model::Decimal;
use oliviadb::v2::Rounding;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let price = Decimal::parse("19.99")?;
    let total = price.try_mul(&Decimal::from_i64(3))?.try_add(&Decimal::parse("4.50")?)?;
    let net = total.try_mul(&Decimal::parse("0.9")?)?.round_to(2, Rounding::HalfUp)?; // 10% off, to the cent
    println!("{total} {net}");
    let credit = Decimal::parse("50.00")?;
    if net > credit {
        println!("over the credit of {credit}");
    }
    Ok(())
}
```

<!-- test: guide-money-rust/01-run.sh -->
```sh
cargo run -q
```

<!-- test: guide-money-rust/01-run.out -->
```text
64.47 58.02
over the credit of 50.00
```

## What is read, and when

* A `Ref` loads nothing: `get(&reference)` reads it.
* `reference.keys()` is the target's key as text, level by level with `/` between the levels and `,`
  between the parts of one key; a `/`, `,` or space inside a part is percent-encoded.
* The version of a node you read is the version of that read, not a counter of the node: it moves
  with writes anywhere. To refuse a later request's write when the node changed, see
  [transactions](transactions.md#if-version).
* Children are read when a `get_with` names them. Iterating a collection that was not fetched is
  `Error::NotLoaded`.
* A required field that an answer does not have is a decode error at the read: nothing is shown as
  zero or empty. Where your access profile hides an optional field, it reads as `None`.
* A read gives `Loaded<T>`: your struct (by `Deref`) plus what the SDK needs to save it.
* Adding to or removing from a collection in memory changes nothing on the server, and a key cannot
  be changed.

## Variants: cases as an enum

A node whose fields depend on its kind has one field whose type is an enum that derives
`oliviadb::Variant`: a case for each kind, with the fields of that kind. `#[olv(variant)]` marks the
field, and its name is the discriminator in the schema. A read gives the case, so `match` tells them
apart. To change the case of a stored node, assign another case and `save` it.

The example is a package of its own.

<!-- test: guide-variants-rust/Cargo.toml -->
```toml
[package]
name = "parties"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

`src/main.rs`:

<!-- test: guide-variants-rust/src/main.rs -->
```rust
use oliviadb::model::EntityDb;
use oliviadb::schema::{Profile, Schema};

#[derive(oliviadb::Variant, Debug)]
enum PartyKind {
    #[olv(code = "P")]
    Person {
        #[olv(field, ty = "string(20)")]
        nick: String,
    },
    #[olv(code = "C")]
    Company {
        #[olv(field, ty = "string(20)")]
        reg_no: String,
    },
}

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
struct Party {
    #[olv(key, ty = "string(32)")]
    id: String,
    #[olv(field, ty = "string(80)")]
    name: String,
    #[olv(variant)]
    kind: PartyKind,
}

fn parties() -> Schema {
    let mut profile = Profile::new("app").service("dev");
    for line in ["consistency strong", "idempotency keep 1d", "txn scope cross", "get Party/{id}", "insert Party", "update Party/{id}"] {
        profile = profile.line(line);
    }
    Schema::new("parties", 1).node::<Party>().profile(profile)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(oliviadb::schema::cli::run(&parties(), &args));
    }
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = oliviadb::Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &parties())?;

    db.insert(&Party { id: "p1".into(), name: "Ann Lee".into(), kind: PartyKind::Person { nick: "ann".into() } })?;
    db.insert(&Party { id: "c1".into(), name: "Acme".into(), kind: PartyKind::Company { reg_no: "77-1".into() } })?;

    for id in ["p1", "c1"] {
        let party = db.repository::<Party>().get(&db.reference::<Party>(id))?;
        match &party.kind {
            PartyKind::Person { nick } => println!("{id} is a person, {nick}"),
            PartyKind::Company { reg_no } => println!("{id} is a company, {reg_no}"),
        }
    }
    Ok(())
}
```

<!-- test: guide-variants-rust/01-server.sh -->
```sh
cargo run -q -- --out parties.olv
oliviadb dev parties.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-variants-rust/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q
```

<!-- test: guide-variants-rust/02-run.out -->
```text
p1 is a person, ann
c1 is a company, 77-1
```

A case with `#[olv(unknown)]` that holds a `String` is what a value written by a newer schema is
read as.

The rules of cases:

* Field numbers are one set for the whole aggregate: the common fields, the fields of every case and
  the discriminator each take one.
* A field that several cases have belongs to the common part, the struct that holds the enum.
* A field of a case is required: it cannot be optional and takes no `backfill`. To add something that
  may be absent, add an optional field to the common part. A required field added to a case reads as
  the empty value of its type (`""`, 0) in the nodes written before, and code of the older version
  can no longer insert that case; `schema plan` says so.

## Objects as JSON

An entity is the database's object: besides its fields it holds its key, its version and its links to
other nodes. To answer a web request with JSON, copy the fields you publish into a type of your own (a
serde struct) and serialize that: your response then stays the same when the model grows, and a field that
must not leave the service is never copied. The guides for [axum](../frameworks/axum.md) and [Actix Web](../frameworks/actix.md) do so.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, model our <domain> as Rust structs for the OliviaDB model: one
    aggregate per thing that is changed together, a condition for each rule that must always hold, and a
    unique index for each business key. Write schema.olv, start `oliviadb dev` with it and show me the
    schema and the output of one insert and one read.
    ```
