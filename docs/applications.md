<!-- SPDX-License-Identifier: Apache-2.0 -->
# 5. Connect an application

!!! tip "New in 0.7.1"
    Where your application owns the data, its own classes can be the model, with no generated code: [ten minutes to a first object](sdk2/index.md#by-language).

What this step does: an application opens customer `RS1` (or `JV1`, `JS1`, `PY1`) with an
account, posts an entry to the account and changes its balance **in one transaction**, then
reads the customer back as one tree. It uses **typed code generated from the schema** (a model
per node type, typed paths, the profile's grants checked by the compiler) on the official
client of its language, over the **native protocol**: one long-lived TLS connection carrying
many requests at once, reads answered in rows that are decoded field by field
([protocols](protocols.md)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/applications.svg"

<figcaption>From the schema to typed code, and from the application to the server in one transaction</figcaption>
</figure>

!!! note "These examples use API 1"
    In Python, TypeScript and Rust, API 1 (`codegen` without `--api 2`) is deprecated since 0.7.1;
    `codegen` says so when it writes it. For new code use [your classes as the model](sdk2/index.md)
    or [`--api 2`](typed-clients.md#generated-types-in-api-2-read-draft-patch-key).

## Install the client

!!! note "Client versions"
    The typed code below needs the clients of release 0.1.2 or later (for Java 0.1.3 or later:
    `oliviadb-client` 0.1.2 can send the parts of a key such as `Entry`'s out of order, and the
    server refuses the insert), and the `oliviadb` command of the same release to generate it.

=== "Rust"

    ```sh
    cargo add oliviadb
    ```

=== "Java"

    Java 17 or later; Maven:

    ```xml
    <dependency>
      <groupId>com.olivia-db</groupId>
      <artifactId>oliviadb-client</artifactId>
      <version>0.7.1</version>
    </dependency>
    ```

    Java trusts a server certificate through a trust store:
    `keytool -importcert -noprompt -alias oliviadb -file server.pem -keystore oliviadb.jks -storepass changeit`,
    then run with `-Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit`
    (the native connection below takes the CA file directly).

=== "TypeScript / JavaScript"

    Node.js 22.18 or later:

    ```sh
    npm install @olivia-db/client
    ```

=== "Python"

    Python 3.10 or later:

    ```sh
    pip install oliviadb
    ```

## Generate the typed code

From the schema the server serves ([step 4](schemas.md)), for the profile the application
holds a key of (`app`); generate again whenever the schema changes:

<!-- test: start/08-typed.sh -->
```sh
oliviadb codegen bank.olv --lang rust   --profile app --api 2 --out bank-app   # a crate
oliviadb codegen bank.olv --lang java   --profile app --api 2 --out src        # package com.oliviadb.gen.bank.app.v2
oliviadb codegen bank.olv --lang ts     --profile app --api 2 --out .          # bank_app_v2.ts
oliviadb codegen bank.olv --lang python --profile app --api 2 --out .          # bank_app_v2.py
ls bank-app/src src/com/oliviadb/gen/bank/app/v2 bank_app_v2.ts bank_app_v2.py
```

Each language needs only its own line. What is generated and how to add it to a project:
[typed clients](typed-clients.md#generate-the-code).

## The program

Each program reads the settings of [step 2](connect.md) (`. ./oliviadb.env`) and checks
what it reads back: 100.00 opened, 12.50 posted, 87.50 left.

=== "Rust"

    <!-- test: app-rust/main.rs -->
    ```rust
    use bank_app_v2::*;
    use oliviadb::native::{Native, TlsOptions};
    use oliviadb::v2::db::{Db, Guards};
    use oliviadb::v2::Change;

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let env = |k: &str| std::env::var(k).unwrap();
        let addr = format!("{}:{}", env("OLIVIADB_NATIVE_HOST"), env("OLIVIADB_NATIVE_PORT"));
        let tls = TlsOptions { ca_file: Some(env("OLIVIADB_CA_FILE").into()), server_name: None };
        let db = Db::new(Native::connect_tls(&addr, &tls, "token", &env("OLIVIADB_KEY"))?);
        let amount = |text: &str| text.parse::<Decimal>().unwrap();

        // A new node is a draft (its fields) and a key.
        let customer = CustomerKey { id: "RS1".into() };
        db.insert(&CustomerDraft { name: "Grace Hopper".into(), branch: "B1".into(), email: "".into() }, (&customer,))?;
        let eur = AccountKey { number: "RS1-EUR".into() };
        let opened = AccountDraft { currency: "EUR".into(), balance: amount("100.00"), status: AccountStatus::Open };
        db.insert(&opened, (&customer, &eur))?;

        // One transaction: the entry and the balance, all or none.
        db.run_txn(|t| {
            let entry = EntryDraft { amount: amount("-12.50"), memo: "coffee beans".into() };
            let at = EntryKey { posted: "2026-12-01T10:00:00Z".parse().expect("a time"), seq: 1 };
            t.insert(&entry, (&customer, &eur, &at))?;
            let patch = AccountPatch { balance: Change::Keep, status: Change::Keep, add_balance: Some(amount("-12.50")) };
            t.update(&patch, (&customer, &eur), &Guards::default())
        })?;

        // The customer and everything under it: one read.
        let tree = db.get_tree(CustomerSubtree::from_wire, &[&customer], None)?.value;
        for a in &tree.accounts {
            println!("{} account {} balance {}", tree.node.name, a.node.key.number, a.node.balance);
            for e in &a.entries {
                println!("entry {} {}", e.amount, e.memo);
            }
        }
        assert_eq!(tree.accounts[0].node.balance, amount("87.50"));
        Ok(())
    }
    ```

    `Cargo.toml`: `bank-app-v2 = { path = "bank-app" }` and the `oliviadb` crate; `cargo run`.

=== "Java"

    <!-- test: app-java/Main.java -->
    ```java
    import static com.oliviadb.gen.bank.app.v2.BankAppV2.*;

    import com.oliviadb.client.NativeClient;
    import com.oliviadb.client.dsl.V2Db;
    import com.oliviadb.client.v2.Guards;
    import com.oliviadb.client.v2.Keys;
    import java.math.BigDecimal;
    import java.nio.file.Path;
    import java.time.Instant;
    import java.util.Optional;

    public class Main {
        public static void main(String[] args) {
            var tls = new NativeClient.TlsOptions().caFile(Path.of(System.getenv("OLIVIADB_CA_FILE")));
            try (NativeClient nat = NativeClient.connectTls(System.getenv("OLIVIADB_NATIVE_HOST"),
                    Integer.parseInt(System.getenv("OLIVIADB_NATIVE_PORT")), tls, "token", System.getenv("OLIVIADB_KEY"))) {
                var db = new V2Db(nat);

                // A new node is a draft (its fields) and a key.
                var customer = new CustomerKey("JV1");
                db.insert(new CustomerDraft("Grace Hopper", "B1", ""), Keys.of(customer));
                var eur = new AccountKey("JV1-EUR");
                db.insert(new AccountDraft("EUR", new BigDecimal("100.00"), AccountStatus.OPEN), Keys.of(customer, eur));

                // One transaction: the entry and the balance, all or none.
                db.runTxn(t -> {
                    var at = new EntryKey(Instant.parse("2026-12-01T10:00:00Z"), 1);
                    t.insert(new EntryDraft(new BigDecimal("-12.50"), "coffee beans"), Keys.of(customer, eur, at));
                    var patch = AccountPatch.keepAll().withAddBalance(Optional.of(new BigDecimal("-12.50")));
                    t.update(patch, Keys.of(customer, eur), Guards.none());
                });

                // The customer and everything under it: one read.
                var tree = db.getTree(CustomerSubtree::fromWire, customer).value();
                for (var a : tree.accounts()) {
                    System.out.println(tree.node().name() + " account " + a.node().key().number() + " balance " + a.node().balance());
                    for (var e : a.entries()) System.out.println("entry " + e.amount() + " " + e.memo());
                }
                BigDecimal balance = tree.accounts().get(0).node().balance();
                if (!balance.equals(new BigDecimal("87.50"))) throw new IllegalStateException(balance.toString());
            }
        }
    }
    ```

    Compile the generated sources and `Main.java` with the client on the class path, then run
    `Main`.

=== "TypeScript / JavaScript"

    <!-- test: app-js/main.ts -->
    ```ts
    import { Decimal, Db2, Instant } from "@olivia-db/client/v2";
    import { NativeClient } from "@olivia-db/client/native";
    import {
      AccountDraft, AccountKey, AccountPatch, CustomerDraft, CustomerKey, CustomerSubtree, EntryDraft, EntryKey,
    } from "./bank_app_v2.ts";

    const env = process.env;
    const native = await NativeClient.connectTls(env.OLIVIADB_NATIVE_HOST!, Number(env.OLIVIADB_NATIVE_PORT), "token",
      env.OLIVIADB_KEY!, { caFile: env.OLIVIADB_CA_FILE });
    const db = new Db2(native);
    try {
      // A new node is a draft (its fields) and a key.
      const customer = CustomerKey.at({ id: "JS1" });
      await db.insert({ name: "Grace Hopper", branch: "B1", email: "" }, CustomerDraft.toFields, [customer]);
      const eur = AccountKey.at({ number: "JS1-EUR" });
      await db.insert({ currency: "EUR", balance: Decimal.parse("100.00"), status: "open" }, AccountDraft.toFields,
        [customer, eur]);

      // One transaction: the entry and the balance, all or none.
      await db.runTxn((t) => {
        const at = EntryKey.at({ posted: Instant.parse("2026-12-01T10:00:00Z"), seq: 1 });
        t.insert({ amount: Decimal.parse("-12.50"), memo: "coffee beans" }, EntryDraft.toFields, [customer, eur, at]);
        t.update({ addBalance: Decimal.parse("-12.50") }, AccountPatch, [customer, eur]);
      });

      // The customer and everything under it: one read.
      const tree = (await db.getTree(CustomerSubtree, [customer])).value;
      for (const a of tree.accounts) {
        console.log(tree.node.name, "account", a.node.key.number, "balance", a.node.balance.toString());
        for (const e of a.entries) console.log("entry", e.amount.toString(), e.memo);
      }
      const balance = tree.accounts[0]!.node.balance.toString();
      if (balance !== "87.50") throw new Error(balance);
    } finally {
      native.close();
    }
    ```

    `node main.ts` (Node.js runs the TypeScript as it is; `tsc --strict` checks it).

=== "Python"

    <!-- test: app-python/main.py -->
    ```python
    import datetime
    import os
    from decimal import Decimal

    from bank_app_v2 import (
        AccountDraft, AccountKey, AccountPatch, CustomerDraft, CustomerKey, CustomerSubtree, EntryDraft, EntryKey,
    )
    from oliviadb.native import NativeClient
    from oliviadb.v2 import Db, Txn

    env = os.environ
    with NativeClient.connect_tls(env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), "token",
                                  env["OLIVIADB_KEY"], ca_file=env["OLIVIADB_CA_FILE"]) as native:
        db = Db(native)

        # A new node is a draft (its fields) and a key.
        customer = CustomerKey(id="PY1")
        db.insert(CustomerDraft(name="Grace Hopper", branch="B1", email=""), customer)
        eur = AccountKey(number="PY1-EUR")
        db.insert(AccountDraft(currency="EUR", balance=Decimal("100.00"), status="open"), customer, eur)

        # One transaction: the entry and the balance, all or none.
        def post(t: Txn) -> None:
            posted = datetime.datetime(2026, 12, 1, 10, tzinfo=datetime.timezone.utc)
            t.insert(EntryDraft(amount=Decimal("-12.50"), memo="coffee beans"), customer, eur, EntryKey(posted=posted, seq=1))
            t.update(AccountPatch(add_balance=Decimal("-12.50")), customer, eur)

        db.run_txn(post)

        # The customer and everything under it: one read.
        tree = db.get_tree(CustomerSubtree, customer).value
        for a in tree.accounts:
            print(tree.node.name, "account", a.node.key.number, "balance", a.node.balance)
            for e in a.entries:
                print("entry", e.amount, e.memo)
        assert tree.accounts[0].node.balance == Decimal("87.50"), tree.accounts[0].node.balance
    ```

    `python3 main.py` (`mypy --strict main.py` checks the profile before it runs).

What to know about these calls:

* **Keys are typed**: `CustomerKey` and `AccountKey` name the node `Customer/PY1/Account/PY1-EUR`;
  a key of several parts takes each part with its type (`EntryKey`: a timestamp and a number). A write
  takes only the keys the profile grants it on, so an operation the profile does not grant does not
  compile.
* **`add`** (`add_balance`) changes a number relative to its current value inside the transaction: no
  read first, no lost update.
* **A transaction** is all or none over any records the profile lets it write: one
  customer under `txn scope aggregate` (the default), several under `txn scope cross`.
  Moving money between two customers is one transaction; the
  [banking guide](guide-bank.md#transfers-between-customers) shows it.
* **Errors** come back as the status and problem document of [step 2](connect.md); a 409 on
  an insert means the node exists, 403 that the profile does not grant the call.
* **Over HTTP** the same code runs on the HTTP client in place of the native connection. Lookups,
  listings page by page, checked updates and watches:
  [typed clients](typed-clients.md).

## Without generated code

The clients also take paths and JSON directly: `write`, `txn` and `get` on the native
connection, or the HTTP routes `POST /v1/aggregates/...`, `POST /v1/txn` and `GET
/v1/aggregates/...?tree=true` ([HTTP API by example](http-examples.md)). Use them for tools
that work with any schema; the typed code is built on them.

## With your coding agent

With the OliviaDB skills installed ([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)), the agent writes such code from one request:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a Java service method that posts an entry to an
    account of a customer and updates the balance in one OliviaDB transaction, and a test
    that runs it against a local server.
    ```

Next: the [banking application guide](guide-bank.md), or the [protocols](protocols.md) to
choose between HTTP and the native protocol.
