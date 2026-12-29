<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: testing

Test against a real server: conditions, guards and indexes run in the server, so a mock would test
nothing.

| Way | Needs | Use it for |
|---|---|---|
| `oliviadb dev` started by the test | the `oliviadb` and `oliviadb-server` binaries on `PATH` | fast tests on your machine and in CI |
| `testing::OliviaDbContainer` (feature `testing`) | Docker | tests of a released image |

A test of the classes of [the model](model.md), in `tests/credit.rs`. `oliviadb dev` keeps its data in
the directory it runs in, so a temporary directory gives an empty database. Give every test that runs
at the same time its own port.

`tests/credit.rs`:

<!-- test: guide-model-rust-classes/tests/credit.rs -->
```rust
use oliviadb::model::EntityDb;
use shop::{money, Customer, Email, Order, Segment, ShopError};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// `oliviadb dev` in a directory of its own, stopped when the test ends.
struct DevServer {
    server: Child,
    dir: std::path::PathBuf,
}

impl DevServer {
    fn start(port: u16) -> Result<DevServer, Box<dyn std::error::Error>> {
        // A directory of its own for each test: the tests of one file share the process.
        let dir = std::env::temp_dir().join(format!("shop-test-{}-{port}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        shop::schema().write(dir.join("schema.olv"))?;
        let server = Command::new("oliviadb")
            .args(["dev", "schema.olv", "--port", &port.to_string()])
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(DevServer { server, dir })
    }

    /// Waits for the server and opens the model on it.
    fn open(&self, port: u16) -> Result<EntityDb, Box<dyn std::error::Error>> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(key) = std::fs::read_to_string(self.dir.join("oliviadb-dev/api-key")) {
                let client = oliviadb::Client::builder([format!("http://127.0.0.1:{port}")]).api_key(key.trim()).build()?;
                match EntityDb::open(client, &shop::schema()) {
                    Ok(db) => return Ok(db),
                    Err(e) if Instant::now() > deadline => return Err(e.into()),
                    Err(_) => {}
                }
            }
            assert!(Instant::now() < deadline, "the server did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for DevServer {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn an_order_over_the_limit_changes_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let server = DevServer::start(8973)?;
    let db = server.open(8973)?;
    db.insert(&Customer {
        id: "c1".into(),
        email: Email("ann@example.com".into()),
        segment: Segment::Retail,
        manager: None,
        owed: money("0.00"),
        credit: money("50.00"),
        note: None,
        orders: Default::default(),
        version: Default::default(),
    })?;
    let ann = db.reference::<Customer>("c1");

    let refused = db.run_txn(|tx| -> Result<(), ShopError> {
        tx.increment(&ann, Customer::OWED, money("60.00"))?;
        tx.require(&ann, Customer::WITHIN_CREDIT)?;
        tx.insert_under(&ann, &Order { number: "o-1".into(), total: money("60.00") })?;
        Ok(())
    });
    assert!(matches!(refused, Err(ShopError::CreditExceeded)));

    let customer = db.repository::<Customer>().get_with(&ann, &[Customer::ORDERS])?;
    assert_eq!(customer.owed, money("0.00"));
    assert_eq!(customer.orders.iter()?.count(), 0);
    Ok(())
}
```

<!-- test: guide-model-rust-classes/06-test.sh -->
```sh
cargo test -q
```

## With Docker only

`OliviaDbContainer` takes the place of the `DevServer` above: no `oliviadb` command and no fixed
port. It needs the feature `testing` of the `oliviadb` crate in `[dev-dependencies]`.

```rust
use oliviadb::testing::OliviaDbContainer;

shop::schema().write("test-schema.olv")?;
let mut server = OliviaDbContainer::new("ghcr.io/oliviadb/oliviadb:0.7.1").schema("test-schema.olv");
server.add_key("dev")?;
server.start()?;
let db = EntityDb::open(server.http("dev")?, &shop::schema())?;
```

[Testing](../../testing.md) has the container's options, fixtures and tenants.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add tests for each rule our model must keep: one that breaks the
    rule and checks that nothing changed, and one with two writers at once. Run them and show me the
    output.
    ```
