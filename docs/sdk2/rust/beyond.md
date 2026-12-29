<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: changes, history and agent memory

The same client that the model uses also follows changes, reads the past and keeps an agent's memory
and state. These are calls of the client, beside your classes.

| You want | Call | Needs |
|---|---|---|
| to hear of each change | the change stream under a path | a `watch` grant for the path |
| the data as they were | a read with `as_of`, a version or an RFC 3339 time | `as_of allowed` in the profile; versions are kept for the schema's `history` |
| what an agent was told about somebody | `remember`, `recall` | a key with `write`, `read` |
| a document an agent keeps between runs | state: put, get, search | a key with `write`, `read` |

The classes are those of [the first ten minutes](start.md), with `as_of allowed` and one more grant,
`watch Account/{id}/**`.

??? example "Cargo.toml"

    <!-- test: guide-beyond-rust/Cargo.toml -->
    ```toml
    [package]
    name = "bank"
    version = "0.1.0"
    edition = "2021"

    [dependencies]
    oliviadb = { version = "0.7.1" }
    serde_json = "1"

    [workspace]
    ```

??? example "src/lib.rs"

    <!-- test: guide-beyond-rust/src/lib.rs -->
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
            "consistency strong, as_of allowed",
            "idempotency keep 1d",
            "txn scope cross",
            "get Account/{id}/**",
            "insert Account",
            "update Account/{id}",
            "insert Account/{id}/Posting",
            "watch Account/{id}/**",
            "list Account/{id}/Posting limit 100",
        ] {
            app = app.line(line);
        }
        Schema::new("bank", 1).node::<Account>().node::<Posting>().profile(app)
    }
    ```

??? example "src/bin/schema.rs"

    <!-- test: guide-beyond-rust/src/bin/schema.rs -->
    ```rust
    fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::process::exit(oliviadb::schema::cli::run(&bank::schema(), &args));
    }
    ```

## The server

<!-- test: guide-beyond-rust/01-server.sh -->
```sh
cargo run -q --bin schema -- --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

## The program

`src/main.rs`:

<!-- test: guide-beyond-rust/src/main.rs -->
```rust
use bank::Account;
use oliviadb::memory::{Fact, Recall, Remember, StatePut};
use oliviadb::model::{Decimal, EntityDb};
use oliviadb::{Client, Since, Transport};
use serde_json::{json, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("OLIVIADB_URL").unwrap_or_else(|_| "http://127.0.0.1:8443".into());
    let client = Client::builder([url]).api_key(&std::env::var("OLIVIADB_API_KEY")?).build()?;
    let db = EntityDb::open(client.clone(), &bank::schema())?;
    let ann = db.reference::<Account>("A-1");

    // Changes: open the stream, then write. Each event is one committed change.
    let mut stream = client.change_stream_started(&["Account/A-1"], &Since::Now)?;
    let opened = db.insert(&Account {
        number: "A-1".into(),
        owner: "Ann".into(),
        balance: Decimal::parse("100.00")?,
        postings: Default::default(),
    })?;
    let change: Value = serde_json::from_str(&stream.next().expect("a change")?.data)?;
    println!("changed: {} {}", change["op"].as_str().unwrap_or(""), change["path"].as_str().unwrap_or(""));

    // History: the version of a write reads the state at that moment.
    let mut account = db.repository::<Account>().get(&ann)?;
    account.balance = Decimal::parse("70.00")?;
    db.save(&mut account)?;
    let version = opened.version()?.expect("an insert has a version");
    let (_, body) = client.send("GET", &format!("/v1/aggregates/Account/A-1?as_of={version}"), None)?;
    let then: Value = serde_json::from_str(&body)?;
    let now = db.repository::<Account>().get(&ann)?;
    println!("balance then: {} now: {}", then["fields"]["balance"].as_str().unwrap_or(""), now.balance);

    // Agent memory: what was said about a person, recalled within a token budget.
    client.remember(&Remember {
        thread: "support-1".into(),
        step_id: "support-1-1".into(),
        text: "Ann prefers email.".into(),
        facts: vec![Fact { entity: "Ann".into(), attr: "contact".into(), value: "email".into() }],
        ..Default::default()
    })?;
    let recalled = client.recall(&Recall { query: "How should we contact Ann?".into(), budget: Some(200), ..Default::default() })?;
    println!("recalled: {}", recalled["text"].as_str().is_some_and(|t| t.contains("email")));

    // Agent state: a document an agent keeps between runs.
    let space = vec!["support".to_string(), "ann".to_string()];
    client.state_put(&StatePut {
        namespace: space,
        key: "case".into(),
        value: json!({"step": "waiting for the customer"}),
        ..Default::default()
    })?;
    let state = client.state_get(&["support", "ann"], "case")?.expect("put above");
    println!("state: {}", state["value"]["step"].as_str().unwrap_or(""));
    Ok(())
}
```

<!-- test: guide-beyond-rust/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) cargo run -q --bin bank
```

<!-- test: guide-beyond-rust/02-run.out -->
```text
changed: insert Account/A-1
balance then: 100.00 now: 70.00
recalled: true
state: waiting for the customer
```

## More of each

* **Changes.** An event carries the change (`op`, `path`, the values the profile lets you see) and its
  position: keep the position and open the stream there to miss nothing
  ([the change stream](../../network-api.md)). Events are those of committed transactions.
* **History.** `repo.list(parent)` takes `as_of` too, with the version of any receipt
  ([reads as of a version](../../network-api.md)). A version older than the history kept is a 410.
* **Memory** has corrections, recall as of a moment, erasure of a person, teams and more
  ([agent memory](../../agent-memory.md)); **state** has lists, search, expiry and revisions
  ([agent state](../../agent-memory.md)).
  Where you have a private and a tenant document of one key, `state_delete_visible(ns, key, "tenant")` deletes that one.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add to our service: a worker that follows the changes under
    <path> and keeps its position, and a read of <entity> as it was at a given time. Grant exactly
    what they need in the profile, and show me the output of a run.
    ```
