<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: change and deploy the schema

The schema file comes from your structs. Keep the deployed one under version control: the next change
is planned against it.

```sh
cargo run --bin schema -- --out schema.olv                        # write the file
oliviadb schema check schema.olv
cargo run --bin schema -- --out schema.olv --plan deployed.olv    # what a change does to the data
```

Then write the lock file and commit it with the schema ([field numbers](#commit-the-field-numbers)).
It keeps the number each field is stored under, the discriminator of a variant included:

```sh
oliviadb schema lock schema.olv
```

A change needs a higher version (`Schema::new("shop", 2)`). Here a new optional field is added to the
[model](model.md); the last line puts the source back.

<!-- test: guide-model-rust-classes/05-plan.sh -->
```sh
cp schema.olv deployed.olv
cp src/lib.rs lib.rs.v1
sed -i.bak 's/Schema::new("shop", 1)/Schema::new("shop", 2)/' src/lib.rs
awk '/pub note: Option<String>,/ { print; print "    #[olv(field, ty = \"string(20)\")]"; print "    pub phone: Option<String>,"; next } { print }' \
    src/lib.rs > lib.rs.v2 && cp lib.rs.v2 src/lib.rs
cargo run -q --bin schema -- --out next.olv --plan deployed.olv > plan.txt
grep -c 'phone: string(20) optional' next.olv
cp lib.rs.v1 src/lib.rs
```

<!-- test: guide-model-rust-classes/05-plan.out -->
```text
1
```

With Docker only, the image has the command:

```sh
docker run --rm -v "$PWD:/w:ro" -w /w --entrypoint oliviadb ghcr.io/oliviadb/oliviadb:0.7.1 \
  schema plan schema.olv --against deployed.olv
```

A change that would break stored data is refused with the reason and exit code 3. In a `build.rs`,
`oliviadb::schema::build::emit` does the same at every build. Then deploy the new file as
[any schema](../../schemas.md#check-it-and-deploy-it): name it in the server's configuration and
restart.

## Rename a field

Say which name the field had, so that the stored data follows:

```rust
    #[olv(field, ty = "string(120)", renamed_from = "name")]
    pub full_name: String,
```

Raise the version, plan against the deployed schema and deploy, as above. Records already stored
need no rewrite: a field keeps its number, and the server answers every record under the new name,
and filters, orders and finds records by it. Code that still uses the old name no longer sees the
field, so deploy it together with the schema. The change stream shows a version written before the
rename under the name it was written with. A server of release 0.7.0 or earlier answers older records under the
old name: renaming needs server 0.7.1, and on 0.7.0 do not rename a field of a type that has
records. After a rename, an index on the field is built again at the first start, and the requests
that need it answer 503 `index-building` until it is complete
([upgrading](../../upgrade-0.7.1.md#records-stored-before-a-field-was-renamed-or-removed)).

### Old records after a rename

A whole run: a product is stored, the field `name` is renamed, and the record is read, updated and
found through the index under the new name.

<!-- test: guide-rename-rust/Cargo.toml -->
```toml
[package]
name = "products"
version = "0.1.0"
edition = "2021"

[dependencies]
oliviadb = { version = "0.7.1" }

[workspace]
```

<!-- test: guide-rename-rust/src/bin/v1.rs -->
```rust
use oliviadb::model::{Decimal, EntityDb};
use oliviadb::schema::{Index, Profile, Schema};

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Product {
    #[olv(key, ty = "string(8)")]
    pub id: String,
    #[olv(field, ty = "string(80)")]
    pub name: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub price: Decimal,
}

fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope aggregate",
        "get Product/{id}",
        "insert Product",
        "update Product/{id}",
        "lookup product_by_name -> Product",
    ] {
        app = app.line(line);
    }
    Schema::new("products", 1)
        .node::<Product>()
        .index(Index::new::<Product>("product_by_name", &["name"]).unique())
        .profile(app)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(oliviadb::schema::cli::run(&schema(), &args)); // writes the schema file
    }
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = oliviadb::Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &schema())?;
    db.insert(&Product { id: "p1".into(), name: "Desk lamp".into(), price: Decimal::parse("10.00").expect("an amount") })?;
    Ok(())
}
```

<!-- test: guide-rename-rust/01-server.sh -->
```sh
cargo run -q --bin v1 -- --out products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-rust/02-seed.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin v1
```

Then the struct says the new name, and the schema version goes up:

<!-- test: guide-rename-rust/src/bin/v2.rs -->
```rust
use oliviadb::model::{Decimal, EntityDb};
use oliviadb::schema::{Index, Profile, Schema};

#[derive(oliviadb::Node, Debug)]
#[olv(aggregate, model)]
pub struct Product {
    #[olv(key, ty = "string(8)")]
    pub id: String,
    #[olv(field, ty = "string(80)", renamed_from = "name")]
    pub full_name: String,
    #[olv(field, ty = "decimal(12,2)")]
    pub price: Decimal,
}

fn schema() -> Schema {
    let mut app = Profile::new("app").service("dev");
    for line in [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope aggregate",
        "get Product/{id}",
        "insert Product",
        "update Product/{id}",
        "lookup product_by_name -> Product",
    ] {
        app = app.line(line);
    }
    Schema::new("products", 2)
        .node::<Product>()
        .index(Index::new::<Product>("product_by_name", &["full_name"]).unique())
        .profile(app)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(oliviadb::schema::cli::run(&schema(), &args)); // writes the schema file
    }
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = oliviadb::Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client, &schema())?;
    let products = db.repository::<Product>();
    let at = db.reference::<Product>("p1");
    let mut old = products.get(&at)?; // written before the rename
    println!("{} {}", old.full_name, old.price);
    old.price = Decimal::parse("12.00").expect("an amount");
    db.save(&mut old)?;
    println!("updated: {}", products.get(&at)?.price);
    let found = products.find_by(Product::FULL_NAME, "Desk lamp")?.expect("indexed");
    println!("found by the new name: {}", found.id);
    Ok(())
}
```

<!-- test: guide-rename-rust/03-rename.sh -->
```sh
kill "$(cat oliviadb.pid)"
# the new server opens the store after the old one has ended
while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
cargo run -q --bin v2 -- --out products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-rust/04-read.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin v2
```

<!-- test: guide-rename-rust/04-read.out -->
```text
Desk lamp 10.00
updated: 12.00
found by the new name: p1
```

## Commit the field numbers

`--out` writes the schema and no lock file. The lock file keeps the number each field is stored under;
write it from the schema and commit both (where `.gitignore` excludes `*.lock`, add `!schema.lock`):

```sh
oliviadb schema lock schema.olv     # writes or updates schema.lock
git add schema.olv schema.lock
```

Run it again after every change of the classes. Without it the server and the embedded database
report at each open that no lock file states the field numbers
([field numbers](../../schemas.md#field-numbers)).


!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add <field> to our <struct>: raise the schema version, show me the
    output of the plan against the deployed schema, and tell me what old clients will see.
    ```
