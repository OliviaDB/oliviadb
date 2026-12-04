<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# 5. Connect an application

What this step does: an application opens customer `RS1` (or `JV1`, `JS1`, `PY1`) with an
account, posts an entry to the account and changes its balance **in one transaction**, then
reads the customer back as one tree. It uses the official client of its language over the
**native protocol**: one long-lived TLS connection carrying many requests at once, reads
answered in rows that are decoded field by field ([protocols](protocols.md)).

## Install the client

=== "Rust"

    ```sh
    cargo add oliviadb serde_json
    ```

=== "Java"

    Java 17 or later; Maven:

    ```xml
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-client</artifactId>
      <version>0.1.1</version>
    </dependency>
    ```

    Java trusts a server certificate through a trust store:
    `keytool -importcert -noprompt -alias oliviadb -file server.pem -keystore oliviadb.jks -storepass changeit`,
    then run with `-Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit`
    (the native connection below takes the CA file directly).

=== "TypeScript / JavaScript"

    Node.js 18 or later:

    ```sh
    npm install @olivia-db/client
    ```

=== "Python"

    Python 3.10 or later:

    ```sh
    pip install oliviadb
    ```

## The program

Each program reads the settings of [step 2](connect.md) (`. ./oliviadb.env`) and checks
what it reads back: 100.00 opened, 12.50 posted, 87.50 left.

=== "Rust"

    <!-- test: app-rust/main.rs -->
    ```rust
    use oliviadb::native::{Native, TlsOptions};
    use serde_json::json;

    fn main() -> oliviadb::Result<()> {
        let env = |k: &str| std::env::var(k).unwrap();
        let addr = format!("{}:{}", env("OLIVIADB_NATIVE_HOST"), env("OLIVIADB_NATIVE_PORT"));
        let tls = TlsOptions { ca_file: Some(env("OLIVIADB_CA_FILE").into()), server_name: None };
        let db = Native::connect_tls(&addr, &tls, "token", &env("OLIVIADB_KEY"))?;

        // Writes: each answered with the HTTP route's status and JSON.
        let (st, _) = db.write("POST", "Customer/RS1", &json!({"fields": {"name": "Grace Hopper", "branch": "B1", "email": ""}}))?;
        assert_eq!(st, 201);
        db.write("POST", "Customer/RS1/Account/RS1-EUR", &json!({"fields": {"currency": "EUR", "balance": "100.00", "status": "open"}}))?;

        // One transaction: the entry and the balance, all or none.
        let (st, _) = db.txn(&json!({"ops": [
            {"op": "insert", "path": "Customer/RS1/Account/RS1-EUR/Entry/2026-12-01T10:00:00Z,1",
             "fields": {"amount": "-12.50", "memo": "coffee beans"}},
            {"op": "update", "path": "Customer/RS1/Account/RS1-EUR", "add": {"balance": "-12.50"}}
        ]}))?;
        assert_eq!(st, 200);

        // The customer and everything under it: one read, in rows.
        let rows = db.get("Customer/RS1", &[("tree", "true")])?;
        for n in rows.nodes() {
            let n = n?;
            let d = n.desc();
            match d.type_name() {
                "Customer" => println!("customer {}", n.json(&d.field("name").unwrap()).unwrap()),
                "Account" => {
                    let balance = n.json(&d.field("balance").unwrap()).unwrap();
                    println!("account {} balance {balance}", n.segment()?);
                    assert_eq!(balance, json!("87.50"));
                }
                "Entry" => println!("entry {}", n.json(&d.field("amount").unwrap()).unwrap()),
                _ => {}
            }
        }
        Ok(())
    }
    ```

    `cargo run`.

=== "Java"

    <!-- test: app-java/Main.java -->
    ```java
    import com.fasterxml.jackson.databind.ObjectMapper;
    import com.oliviadb.client.NativeClient;
    import java.nio.file.Path;
    import java.util.Map;

    public class Main {
        public static void main(String[] args) throws Exception {
            ObjectMapper json = new ObjectMapper();
            var tls = new NativeClient.TlsOptions().caFile(Path.of(System.getenv("OLIVIADB_CA_FILE")));
            try (NativeClient db = NativeClient.connectTls(System.getenv("OLIVIADB_NATIVE_HOST"),
                    Integer.parseInt(System.getenv("OLIVIADB_NATIVE_PORT")), tls, "token", System.getenv("OLIVIADB_KEY"))) {
                // Writes: each answered with the HTTP route's status and JSON.
                var ack = db.write("POST", "Customer/JV1",
                        json.readTree("{\"fields\": {\"name\": \"Grace Hopper\", \"branch\": \"B1\", \"email\": \"\"}}"));
                if (ack.status != 201) throw new IllegalStateException("insert: " + ack.status + " " + ack.body);
                db.write("POST", "Customer/JV1/Account/JV1-EUR",
                        json.readTree("{\"fields\": {\"currency\": \"EUR\", \"balance\": \"100.00\", \"status\": \"open\"}}"));

                // One transaction: the entry and the balance, all or none.
                var txn = db.txn(json.readTree("""
                    {"ops": [
                      {"op": "insert", "path": "Customer/JV1/Account/JV1-EUR/Entry/2026-12-01T10:00:00Z,1",
                       "fields": {"amount": "-12.50", "memo": "coffee beans"}},
                      {"op": "update", "path": "Customer/JV1/Account/JV1-EUR", "add": {"balance": "-12.50"}}
                    ]}"""));
                if (txn.status != 200) throw new IllegalStateException("txn: " + txn.status + " " + txn.body);

                // The customer and everything under it: one read, in rows.
                for (NativeClient.Node n : db.get("Customer/JV1", Map.of("tree", "true")).nodes()) {
                    var d = n.desc();
                    switch (d.typeName()) {
                        case "Customer" -> System.out.println("customer " + n.json(d.field("name")));
                        case "Account" -> {
                            String balance = n.json(d.field("balance")).asText();
                            System.out.println("account " + n.segment() + " balance " + balance);
                            if (!balance.equals("87.50")) throw new IllegalStateException(balance);
                        }
                        case "Entry" -> System.out.println("entry " + n.json(d.field("amount")));
                        default -> { }
                    }
                }
            }
        }
    }
    ```

    `java -cp <the client and its dependencies> Main.java`.

=== "TypeScript / JavaScript"

    <!-- test: app-js/main.mjs -->
    ```js
    import { NativeClient } from "@olivia-db/client/native";

    const env = process.env;
    const db = await NativeClient.connectTls(env.OLIVIADB_NATIVE_HOST, Number(env.OLIVIADB_NATIVE_PORT), "token",
      env.OLIVIADB_KEY, { caFile: env.OLIVIADB_CA_FILE });

    // Writes: each answered with the HTTP route's status and JSON.
    const [st] = await db.write("POST", "Customer/JS1", { fields: { name: "Grace Hopper", branch: "B1", email: "" } });
    if (st !== 201) throw new Error(`insert: ${st}`);
    await db.write("POST", "Customer/JS1/Account/JS1-EUR", { fields: { currency: "EUR", balance: "100.00", status: "open" } });

    // One transaction: the entry and the balance, all or none.
    const [tst, tbody] = await db.txn({ ops: [
      { op: "insert", path: "Customer/JS1/Account/JS1-EUR/Entry/2026-12-01T10:00:00Z,1",
        fields: { amount: "-12.50", memo: "coffee beans" } },
      { op: "update", path: "Customer/JS1/Account/JS1-EUR", add: { balance: "-12.50" } },
    ] });
    if (tst !== 200) throw new Error(`txn: ${tst} ${JSON.stringify(tbody)}`);

    // The customer and everything under it: one read, in rows.
    const rows = await db.get("Customer/JS1", { tree: "true" });
    for (const n of rows.nodes()) {
      const d = n.desc;
      if (d.typeName === "Customer") console.log("customer", n.json(d.field("name")));
      if (d.typeName === "Account") {
        const balance = n.json(d.field("balance"));
        console.log("account", n.segment(), "balance", balance);
        if (balance !== "87.50") throw new Error(String(balance));
      }
      if (d.typeName === "Entry") console.log("entry", n.json(d.field("amount")));
    }
    db.close();
    ```

    `node main.mjs` (the same in TypeScript, with the package's types).

=== "Python"

    <!-- test: app-python/main.py -->
    ```python
    import os

    from oliviadb.native import NativeClient

    env = os.environ
    with NativeClient.connect_tls(env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), "token",
                                  env["OLIVIADB_KEY"], ca_file=env["OLIVIADB_CA_FILE"]) as db:
        # Writes: each answered with the HTTP route's status and JSON.
        status, body = db.write("POST", "Customer/PY1", {"fields": {"name": "Grace Hopper", "branch": "B1", "email": ""}})
        assert status == 201, body
        db.write("POST", "Customer/PY1/Account/PY1-EUR", {"fields": {"currency": "EUR", "balance": "100.00", "status": "open"}})

        # One transaction: the entry and the balance, all or none.
        status, body = db.txn({"ops": [
            {"op": "insert", "path": "Customer/PY1/Account/PY1-EUR/Entry/2026-12-01T10:00:00Z,1",
             "fields": {"amount": "-12.50", "memo": "coffee beans"}},
            {"op": "update", "path": "Customer/PY1/Account/PY1-EUR", "add": {"balance": "-12.50"}},
        ]})
        assert status == 200, body

        # The customer and everything under it: one read, in rows.
        for n in db.get("Customer/PY1", {"tree": "true"}).nodes():
            d = n.desc
            if d.type_name == "Customer":
                print("customer", n.json(d.field("name")))
            elif d.type_name == "Account":
                balance = n.json(d.field("balance"))
                print("account", n.segment(), "balance", balance)
                assert balance == "87.50", balance
            elif d.type_name == "Entry":
                print("entry", n.json(d.field("amount")))
    ```

    `python3 main.py`.

What to know about these calls:

* **Paths** alternate types and keys: `Customer/PY1/Account/PY1-EUR`; a key of several
  parts is its parts separated by commas (`Entry/2026-12-01T10:00:00Z,1`), each
  percent-encoded when it holds other characters than letters, digits and `-._:`
  ([paths](network-api.md#native-aggregates)).
* **`add`** changes a number relative to its current value inside the transaction: no read
  first, no lost update.
* **A transaction** writes within one customer (the profile's `txn scope aggregate`, the
  default). Moving money between two customers is two transactions; the
  [banking guide](guide-bank.md#transfers-between-customers) shows how to make that safe.
* **Errors** come back as the status and problem document of [step 2](connect.md); a 409 on
  an insert means the node exists, 403 that the profile does not grant the call.
* Over **HTTP** the same requests are `POST /v1/aggregates/...`, `POST /v1/txn` and
  `GET /v1/aggregates/...?tree=true` ([HTTP API by example](http-examples.md)); the Rust
  client has them as `agg_insert`, `txn`, `agg_tree`.

## Typed clients

`oliviadb schema client` generates a client of one profile in Rust or TypeScript: one
method per grant, one type per node type with the fields that profile shows, so a call the
profile does not grant does not compile.

<!-- test: start/08-typed.sh -->
```sh
oliviadb schema client bank.olv --lang ts --profile app --out bank-client-ts
oliviadb schema client bank.olv --lang rust --profile app --out bank-client-rs
ls bank-client-ts bank-client-rs
```

How the generated methods are named and typed: [generated clients](network-api.md#generated-clients).
The next release replaces them with [typed models and queries](typed-clients.md) in all four
languages.

## With your coding agent

With the OliviaDB skills installed ([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)), the agent writes such code from one request:

!!! tip "Ask your agent"
    *Using the oliviadb-develop skill, write a Java service method that posts an entry to an
    account of a customer and updates the balance in one OliviaDB transaction, and a test
    that runs it against a local server.*

Next: the [banking application guide](guide-bank.md), or the [protocols](protocols.md) to
choose between HTTP and the native protocol.
