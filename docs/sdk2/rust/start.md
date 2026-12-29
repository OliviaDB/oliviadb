<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: ten minutes to a first object

You write two structs, start a development server with the schema they give, and run a program that
saves an account, withdraws money in a transaction and is refused when the balance would go below
zero.

You need a current Rust toolchain and the OliviaDB binaries `oliviadb` and `oliviadb-server` on your `PATH`
(from a release archive, Homebrew or a source build: [run the server](../../run.md)).

## 1. The project

`Cargo.toml`:

<!-- test: guide-model-rust/Cargo.toml -->
```toml
[package]
name = "bank"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

## 2. The structs

An **aggregate** is a root object with its key; a **child** belongs to one parent and is stored with
it. `funds` is a **condition** the server checks on a write that asks for it. `#[olv(model)]` makes a
struct the model: without it the struct only describes a schema. The **profile** says what the program
may do; `dev` is the principal of the key below.

`src/lib.rs`:

<!-- test: guide-model-rust/src/lib.rs -->
```rust
use oliviadb::model::{Children, Decimal};
use oliviadb::schema::{Profile, Schema};

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model, condition(funds = "after balance >= 0"))]
pub struct Account {
    #[olv(key, ty = "string(12)")]
    pub number: String,
    #[olv(field, ty = "string(80)")]
    pub owner: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub balance: Decimal,
    #[olv(children)]
    pub postings: Children<Posting>,
}

#[derive(oliviadb::Node, Debug)]
#[olv(child, parent = Account, unique, model)]
pub struct Posting {
    #[olv(key, ty = "string(36)")]
    pub r#ref: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub amount: Decimal,
}

pub fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "idempotency keep 1d",
        "get Account/{id}/**",
        "insert Account",
        "update Account/{id}",
        "insert Account/{id}/Posting",
    ] {
        app = app.line(line);
    }
    Schema::new("bank", 1).node::<Account>().node::<Posting>().profile(app)
}
```

A small binary writes the schema file:

`src/bin/schema.rs`:

<!-- test: guide-model-rust/src/bin/schema.rs -->
```rust
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(oliviadb::schema::cli::run(&bank::schema(), &args));
}
```

## 3. The server

The first command writes `schema.olv` from the structs. The second starts a server for this machine
only, with that schema and a key in `oliviadb-dev/api-key`. It runs in the background;
`kill $(cat oliviadb.pid)` stops it.

<!-- test: guide-model-rust/01-server.sh -->
```sh
cargo run -q --bin schema -- --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`oliviadb dev` is for your own machine: plain HTTP on the loopback address. For a server that others
reach, see [connect](../../connect.md) and [run the server](../../run.md).

### With Docker only

The image holds the server, so you need no `oliviadb` command. After `cargo run -q --bin schema -- --out schema.olv`, this starts a server
with your schema, a new key for the principal `dev`, and copies the certificate the server made.
`docker rm -f oliviadb` removes it with its data.

```sh
export OLIVIADB_API_KEY=$(openssl rand -hex 24)
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 \
  -e OLIVIADB_API_KEY -e OLIVIADB_PRINCIPAL=dev -e OLIVIADB_DEMO=0 \
  -e OLIVIADB_SCHEMA=/schema.olv -v "$PWD/schema.olv:/schema.olv:ro" \
  ghcr.io/oliviadb/oliviadb:0.7.1
until docker cp oliviadb:/data/tls/server.pem server.pem 2>/dev/null &&
  curl -fs --cacert server.pem -o /dev/null https://localhost:8443/readyz; do sleep 0.5; done
export OLIVIADB_URL=https://localhost:8443
```

The server speaks TLS, so give the client the certificate in `src/main.rs`, and run it in the same shell:

```rust
let client = Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).ca_file("server.pem").build()?;
```

## 4. The program

`src/main.rs`:

<!-- test: guide-model-rust/src/main.rs -->
```rust
use bank::{Account, Posting};
use oliviadb::model::{Decimal, EntityDb, RefusalKind};
use oliviadb::{Client, Error};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &bank::schema())?;

    db.insert(&Account {
        number: "A-1".into(),
        owner: "Ann".into(),
        balance: Decimal::parse("100.00")?,
        postings: Default::default(),
    })?;
    let account = db.reference::<Account>("A-1"); // an address: nothing is read yet
    let accounts = db.repository::<Account>();

    let mut loaded = accounts.get(&account)?;
    loaded.owner = "Ann Baker".into();
    db.save(&mut loaded)?; // refused if somebody else changed the account since it was read

    let withdraw = |name: &str, amount: &str| -> Result<(), Box<dyn std::error::Error>> {
        let change = Decimal::parse(&format!("-{amount}"))?;
        db.run_txn(|tx| -> oliviadb::Result<()> {
            tx.increment(&account, Account::BALANCE, change.clone())?;
            tx.require(&account, Account::FUNDS)?;
            tx.insert_under(&account, &Posting { r#ref: name.into(), amount: change.clone() })?;
            Ok(())
        })?;
        Ok(())
    };

    withdraw("p-1", "30.00")?;
    match withdraw("p-2", "500.00") {
        Err(e) => match e.downcast_ref::<Error>() {
            Some(Error::Refused(r)) if r.kind == RefusalKind::Condition => println!("refused: insufficient funds"),
            _ => return Err(e),
        },
        Ok(()) => unreachable!("the balance would be below zero"),
    }

    let ann = accounts.get_with(&account, &[Account::POSTINGS])?;
    let mut postings = Vec::new();
    for p in ann.postings.iter()? {
        let p = p?;
        postings.push(format!("{} {}", p.r#ref, p.amount));
    }
    println!("{} {} {postings:?}", ann.owner, ann.balance);
    Ok(())
}
```

<!-- test: guide-model-rust/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin bank
```

It prints:

<!-- test: guide-model-rust/02-run.out -->
```text
refused: insufficient funds
Ann Baker 70.00 ["p-1 -30.00"]
```

What happened:

* `insert` created the account. A second run is refused as "already exists": the development server
  keeps its data in `oliviadb-dev/data`.
* `save` sent the one field that changed, on the condition that the node was as read.
* `run_txn` sent the balance change, the condition and the new posting as one request. The second
  withdrawal broke `funds`, so nothing of it was written.
* The last read fetched the account with its postings.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to this Rust project: model our <entity> and its
    children with #[derive(oliviadb::Node)] and #[olv(model)], write schema.olv with a small schema
    binary, start `oliviadb dev` with it, and add a test that inserts, saves and reads one object. Run
    the test and show me its output.
    ```
