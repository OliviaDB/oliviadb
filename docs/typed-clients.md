<!-- SPDX-License-Identifier: Apache-2.0 -->
# Typed clients

What it does: `oliviadb codegen` reads a schema and writes, for Rust, Java, TypeScript or
Python, a model per node type and typed paths, so a program reads and writes `Customer`,
`Account` and `Entry` values instead of paths and JSON. With `--profile` the profile is the
contract: an operation it does not grant, or a field it does not let change, does not
compile (in Python, mypy rejects it). The code runs on the official client of its language,
over the native binary protocol (the recommended way for services) or over HTTP, with the same
calls on both.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/typed-clients.svg"

<figcaption>The schema's profile becomes typed code; the client of the language sends its requests; nodes of older layouts are read by field number</figcaption>
</figure>

This page uses the schema of the [Get started](get-started.md) path as the server serves it
after [step 4](schemas.md#change-it-later) (version 2, profile `app`), and the server and
settings of [step 2](connect.md).

!!! note "Client versions"
    Typed code needs the clients of release 0.1.2 or later (`oliviadb` crate, `oliviadb-client`
    for Java, `@olivia-db/client`, `oliviadb` for Python); for Java 0.1.3 or later, since
    `oliviadb-client` 0.1.2 can send the parts of a key with several parts out of order and the
    server refuses the insert. Generate it with the `oliviadb` of the same release.

## Generate the code

`oliviadb codegen FILE --lang L --profile NAME --out DIR` writes the code of one profile, the
one your application holds a key of; without `--profile` it writes the whole schema, for
services that read under several profiles. (`oliviadb schema client` is the same command and
requires `--profile`.) Generate from the schema the server serves, and
again whenever it changes.

=== "Rust"

    <!-- test: typed-rust/gen.sh -->
    ```sh
    oliviadb codegen bank.olv --lang rust --profile app --out bank-app
    ```

    A crate `bank-app` on the `oliviadb` crate. Add it to your application's `Cargo.toml`:
    `bank-app = { path = "bank-app" }`, with the `oliviadb` crate of the same release. `--sdk path:DIR` makes the
    crate depend on a checkout of the client instead.

=== "Java"

    <!-- test: typed-java/gen.sh -->
    ```sh
    oliviadb codegen bank.olv --lang java --profile app --out src
    ```

    Sources in the package `com.oliviadb.gen.bank.app` (`--package` names another): one record
    per node type, its paths, `Index`, and `BankDb`. Compile them with your code, with
    `oliviadb-client` on the class path.

=== "TypeScript / JavaScript"

    <!-- test: typed-js/gen.sh -->
    ```sh
    oliviadb codegen bank.olv --lang ts --profile app --out .
    ```

    One module, `bank_app.ts`, on `@olivia-db/client`. Node.js 22.18 or later runs it as it
    is; `tsc --strict` checks it with your code. `--package NAME` names the module (`NAME.ts`).

=== "Python"

    <!-- test: typed-python/gen.sh -->
    ```sh
    oliviadb codegen bank.olv --lang python --profile app --out .
    ```

    A package `bank_app` (typed, with `py.typed`) on the `oliviadb` client. Run `mypy
    --strict` on your code to have the profile checked before it runs. `--package NAME` names
    the package directory (with `--api 2`, the module `NAME.py`). For Rust, `--package NAME`
    is the crate name in `Cargo.toml`; two profiles of one schema need two names in one
    workspace. A name the language cannot use is refused.

What is generated, per node type of the profile:

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| model | `struct Customer` | `record Customer` | `interface Customer` | `@dataclass Customer` |
| new node | `NewCustomer` | `Customer.New` | `NewCustomer` | `Customer.New` |
| path, collection | `Customer::key("42")`, `.accounts()` | `Customer.key("42")`, `.accounts()` | the same | the same |
| change | `AccountPatch::new().add_balance(..)` | `a -> a.addBalance(..)` | `{ add: { balance } }` | `Account.Patch(add_balance=..)` |
| enum | `enum AccountStatus` | `enum AccountStatus` | `"open" \| "closed"` | `class AccountStatus(Enum)` |

Decimals are exact (`Decimal`, `BigDecimal`, the client's `Decimal`, `decimal.Decimal`),
timestamps and dates are the language's own (Python `datetime`, Java `Instant` and
`LocalDate`, TypeScript `Instant` and `PlainDate` of the client). A tree read fills the child
lists (`accounts`, `entries`) and sets `is_tree` (`isTree`); a node read leaves them empty (an empty
list, in every language: check `is_tree` before you take an empty list for data). A tree read that
was **cut** (by `each`, or by the 1000 nodes of a tree) leaves `is_tree` false in Rust, TypeScript and
Python too: its lists hold only what was read, and an empty one is not "no children". The cut
listings and where each goes on are `get_cuts` / `getCuts` / `send_cuts` (the `next` of the answer,
the empty text for a listing the limit stopped before its first child); read them with `list` and
`after`. Over HTTP and over the native protocol the same nodes are kept: a tree is read in key order,
which is the order of the child types as the schema declares them, not the order of their names.

A masked value is shown as a string. A masked number, decimal or date (`****`) is a decode error
naming the field in every language; a masked text field is text like any other (the answer has no
marker for it, for example `********lace`), so no client can tell it: generate the code with the
profile of the key that reads, and do not store a masked profile's text back.

## The program

Each program opens customer `TR1` (or `TJ1`, `TS1`, `TP1`) with an account, posts an entry
and changes the balance in one transaction, reads the customer back as one tree, pages through
its accounts, finds it through the `account_by_number` index, changes its e-mail address with
a checked read-change-write, watches what changed, reads untyped, and reads customer `C1`,
which [step 4](schemas.md#first-data) wrote under version 1 of the schema. Reads go over the
native protocol; the change stream's batches are HTTP requests, so `watch` uses a second
`Db` over HTTP.

=== "Rust"

    <!-- test: typed-rust/main.rs -->
    ```rust
    use bank_app::*;
    use oliviadb::native::{Native, TlsOptions};

    fn main() -> oliviadb::Result<()> {
        let env = |k: &str| std::env::var(k).unwrap();
        let (key, ca) = (env("OLIVIADB_KEY"), env("OLIVIADB_CA_FILE"));
        let tls = TlsOptions { ca_file: Some(ca.clone().into()), server_name: None };
        let addr = format!("{}:{}", env("OLIVIADB_NATIVE_HOST"), env("OLIVIADB_NATIVE_PORT"));
        let db = Db::new(Native::connect_tls(&addr, &tls, "token", &key)?);
        let http = Db::new(oliviadb::Client::builder([env("OLIVIADB_URL")]).api_key(&key).ca_file(&ca)?.build()?);

        // Where the accounts' change stream is now: the watch below starts there.
        let since = http.watch(Customer::any().accounts()).send()?.position;

        // New nodes are typed, keys included.
        db.insert(Customer::all(), NewCustomer { id: "TR1".into(), name: "Grace Hopper".into(), branch: "B1".into(), email: "".into() }).send()?;
        let eur = Customer::key("TR1").account("TR1-EUR");
        let opened = NewAccount { number: "TR1-EUR".into(), currency: "EUR".into(), balance: "100.00".parse()?, status: AccountStatus::Open };
        db.insert(Customer::key("TR1").accounts(), opened).send()?;

        // One transaction: the entry and the balance, all or none.
        db.txn(|t| {
            let entry = NewEntry { posted: "2026-12-01T10:00:00Z".parse()?, seq: 1, amount: "-12.50".parse()?, memo: "coffee beans".into() };
            t.insert(eur.entries(), entry)?;
            t.update(eur.clone(), AccountPatch::new().add_balance("-12.50".parse()?))
        })?;

        // The customer and everything under it, as models.
        let c = db.get(Customer::key("TR1")).tree().send()?;
        let a = &c.accounts[0];
        println!("{} {} {} {}", c.name, a.number, a.balance, a.entries[0].memo);
        assert_eq!(a.balance, "87.50".parse()?);

        // Two customers in one transaction (the profile's `txn scope cross`): a transfer.
        db.insert(Customer::all(), NewCustomer { id: "TR2".into(), name: "Alan Turing".into(), branch: "B1".into(), email: "".into() }).send()?;
        let other = Customer::key("TR2").account("TR2-EUR");
        let empty = NewAccount { number: "TR2-EUR".into(), currency: "EUR".into(), balance: "0.00".parse()?, status: AccountStatus::Open };
        db.insert(Customer::key("TR2").accounts(), empty).send()?;
        db.txn(|t| {
            t.update(eur.clone(), AccountPatch::new().add_balance("-7.50".parse()?))?;
            t.update(other.clone(), AccountPatch::new().add_balance("7.50".parse()?))
        })?;
        assert_eq!((db.get(eur.clone()).send()?.balance, db.get(other.clone()).send()?.balance), ("80.00".parse()?, "7.50".parse()?));

        // A listing, page by page.
        let mut page = db.list(Customer::key("TR1").accounts()).limit(50).send()?;
        loop {
            for a in &page.nodes {
                println!("account {} {:?}", a.number, a.status);
            }
            let Some(next) = page.next else { break };
            page = db.list(Customer::key("TR1").accounts()).after(Cursor::next(&next)).limit(50).send()?;
        }

        // The unique index: the customer of an account number, or none.
        let owner = db.lookup(Index::account_by_number("TR1-EUR")).send()?;
        assert_eq!(owner.and_then(|h| h.root).map(|c| c.id), Some("TR1".to_string()));

        // Read, change, write back on the condition that nobody wrote in between (retried if so).
        db.txn(|t| t.update_checked(Customer::key("TR1"), |c| c.email = "grace@example.com".into()))?;

        // What changed under the accounts since `since`, each change as a model.
        for ch in http.watch(Customer::any().accounts()).from(&since).send()?.changes {
            match ch.after {
                Some(AccountChange::Account(a)) => println!("{:?} account {} {}", ch.op, a.number, a.balance),
                Some(AccountChange::Entry(e)) => println!("{:?} entry {} {}", ch.op, e.posted, e.amount),
                None => println!("{:?} {}", ch.op, ch.path),
            }
        }

        // Untyped access, for tools: any path, fields as JSON.
        let n = db.get_untyped(Path::root("Customer").key(["TR1"])).send()?;
        println!("{} {}", n.path, n.fields["email"]);

        // C1 was written under version 1, before `email` existed: read by field number.
        let c1 = db.get(Customer::key("C1")).tree().send()?;
        assert_eq!((c1.email.as_str(), c1.accounts[0].balance), ("", "100.00".parse()?));

        // Errors carry the server's status: inserting TR1 again is a conflict.
        let again = NewCustomer { id: "TR1".into(), name: "Grace Hopper".into(), branch: "B1".into(), email: "".into() };
        match db.insert(Customer::all(), again).send() {
            Err(e) if e.status() == Some(409) => println!("TR1 exists"),
            other => panic!("{other:?}"),
        }
        Ok(())
    }
    ```

    `cargo run`.

=== "Java"

    <!-- test: typed-java/Main.java -->
    ```java
    import com.oliviadb.client.NativeClient;
    import com.oliviadb.client.OliviaDbClient;
    import com.oliviadb.client.OliviaDbException;
    import com.oliviadb.client.dsl.Path;
    import com.oliviadb.gen.bank.app.*;
    import java.math.BigDecimal;
    import java.net.URI;
    import java.time.Instant;

    public class Main {
        static void check(boolean ok, String what) {
            if (!ok) throw new IllegalStateException(what);
        }

        public static void main(String[] args) {
            var env = System.getenv();
            String key = env.get("OLIVIADB_KEY");
            var tls = new NativeClient.TlsOptions().caFile(java.nio.file.Path.of(env.get("OLIVIADB_CA_FILE")));
            try (NativeClient nat = NativeClient.connectTls(env.get("OLIVIADB_NATIVE_HOST"),
                    Integer.parseInt(env.get("OLIVIADB_NATIVE_PORT")), tls, "token", key)) {
                var db = new BankDb(nat);
                var http = new BankHttpDb(OliviaDbClient.builder(URI.create(env.get("OLIVIADB_URL"))).apiKey(key).build());

                // Where the accounts' change stream is now: the watch below starts there.
                String since = http.watch(Customer.any().accounts()).send().position();

                // New nodes are typed, keys included.
                db.insert(Customer.all(), new Customer.New("TJ1", "Grace Hopper", "B1", ""));
                var eur = Customer.key("TJ1").account("TJ1-EUR");
                db.insert(Customer.key("TJ1").accounts(),
                        new Account.New("TJ1-EUR", "EUR", new BigDecimal("100.00"), AccountStatus.OPEN));

                // One transaction: the entry and the balance, all or none.
                db.txn(t -> {
                    t.insert(eur.entries(), new Entry.New(Instant.parse("2026-12-01T10:00:00Z"), 1, new BigDecimal("-12.50"), "coffee beans"));
                    t.update(eur, a -> a.addBalance(new BigDecimal("-12.50")));
                });

                // The customer and everything under it, as models.
                Customer c = db.get(Customer.key("TJ1")).tree().send();
                Account a = c.accounts().get(0);
                System.out.println(c.name() + " " + a.number() + " " + a.balance() + " " + a.entries().get(0).memo());
                check(a.balance().equals(new BigDecimal("87.50")), "balance " + a.balance());

                // Two customers in one transaction (the profile's `txn scope cross`): a transfer.
                db.insert(Customer.all(), new Customer.New("TJ2", "Alan Turing", "B1", ""));
                var other = Customer.key("TJ2").account("TJ2-EUR");
                db.insert(Customer.key("TJ2").accounts(),
                        new Account.New("TJ2-EUR", "EUR", new BigDecimal("0.00"), AccountStatus.OPEN));
                db.txn(t -> {
                    t.update(eur, x -> x.addBalance(new BigDecimal("-7.50")));
                    t.update(other, x -> x.addBalance(new BigDecimal("7.50")));
                });
                check(db.get(eur).send().balance().equals(new BigDecimal("80.00"))
                        && db.get(other).send().balance().equals(new BigDecimal("7.50")), "transfer");

                // A listing, page by page.
                var page = db.list(Customer.key("TJ1").accounts()).limit(50).send();
                while (true) {
                    for (Account x : page.nodes()) System.out.println("account " + x.number() + " " + x.status());
                    if (page.next() == null) break;
                    page = db.list(Customer.key("TJ1").accounts()).afterNext(page.next()).limit(50).send();
                }

                // The unique index: the customer of an account number, or none.
                var owner = db.lookup(Index.accountByNumber("TJ1-EUR")).send();
                check(owner.map(h -> h.root().id()).orElse("").equals("TJ1"), "owner");

                // Read, change, write back on the condition that nobody wrote in between (retried if so).
                db.txn(t -> t.updateChecked(Customer.key("TJ1"), x -> new Customer(
                        x.id(), x.name(), x.branch(), "grace@example.com", x.cards(), x.accounts(), x.path())));

                // What changed under the accounts since `since`, each change as a model.
                for (var ch : http.watch(Customer.any().accounts()).from(since).send().changes()) {
                    if (ch.after() instanceof Account x) System.out.println(ch.op() + " account " + x.number() + " " + x.balance());
                    else if (ch.after() instanceof Entry e) System.out.println(ch.op() + " entry " + e.posted() + " " + e.amount());
                }

                // Untyped access, for tools: any path, fields as JSON.
                var n = db.getUntyped(Path.root("Customer").key("TJ1")).send();
                System.out.println(n.path() + " " + n.fields().path("email").asText());

                // C1 was written under version 1, before `email` existed: read by field number.
                Customer c1 = db.get(Customer.key("C1")).tree().send();
                check(c1.email().isEmpty() && c1.accounts().get(0).balance().equals(new BigDecimal("100.00")), "C1");

                // Errors carry the server's status: inserting TJ1 again is a conflict.
                try {
                    db.insert(Customer.all(), new Customer.New("TJ1", "Grace Hopper", "B1", ""));
                    check(false, "a second TJ1");
                } catch (OliviaDbException e) {
                    check(e.status() == 409, "status " + e.status());
                    System.out.println("TJ1 exists");
                }
            }
        }
    }
    ```

    Compile the generated sources and `Main.java` with the client on the class path (`$CLASSPATH`:
    the client and its dependencies) into `classes`, then run `Main`. The HTTP client (the `Db`
    the watch uses) trusts the server through Java's trust store, made from the certificate of
    [step 1](run.md) as in [step 5](applications.md#install-the-client); the native connection
    takes the CA file itself:

    <!-- test: typed-java/run.sh -->
    ```sh
    keytool -importcert -noprompt -alias oliviadb -file server.pem -keystore oliviadb.jks -storepass changeit
    java -Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit -cp "classes:$CLASSPATH" Main
    ```

=== "TypeScript / JavaScript"

    <!-- test: typed-js/main.ts -->
    ```ts
    import { Customer, Db, Decimal, Index, Instant, Path } from "./bank_app.ts";
    import { OliviaDbClient, OliviaDbError } from "@olivia-db/client";
    import { NativeClient } from "@olivia-db/client/native";

    const env = process.env;
    const key = env.OLIVIADB_KEY!;
    const native = await NativeClient.connectTls(env.OLIVIADB_NATIVE_HOST!, Number(env.OLIVIADB_NATIVE_PORT), "token", key, {
      caFile: env.OLIVIADB_CA_FILE,
    });
    const db = new Db(native);
    const http = new Db(new OliviaDbClient({ baseUrl: env.OLIVIADB_URL!, apiKey: key }));
    try {
      // Where the accounts' change stream is now: the watch below starts there.
      const since = (await http.watch(Customer.any().accounts())).position;

      // New nodes are typed, keys included.
      await db.insert(Customer.all(), { id: "TS1", name: "Grace Hopper", branch: "B1", email: "" });
      const eur = Customer.key("TS1").account("TS1-EUR");
      await db.insert(Customer.key("TS1").accounts(), {
        number: "TS1-EUR", currency: "EUR", balance: Decimal.parse("100.00"), status: "open",
      });

      // One transaction: the entry and the balance, all or none.
      await db.txn((t) => {
        t.insert(eur.entries(), {
          posted: Instant.parse("2026-12-01T10:00:00Z"), seq: 1, amount: Decimal.parse("-12.50"), memo: "coffee beans",
        });
        t.update(eur, { add: { balance: Decimal.parse("-12.50") } });
      });

      // The customer and everything under it, as models.
      const c = await db.get(Customer.key("TS1"), { tree: true });
      const a = (c.accounts ?? [])[0];
      console.log(c.name, a.number, a.balance.toString(), (a.entries ?? [])[0].memo);
      if (a.balance.toString() !== "87.50") throw new Error(`balance ${a.balance.toString()}`);

      // Two customers in one transaction (the profile's `txn scope cross`): a transfer.
      await db.insert(Customer.all(), { id: "TS2", name: "Alan Turing", branch: "B1", email: "" });
      const other = Customer.key("TS2").account("TS2-EUR");
      await db.insert(Customer.key("TS2").accounts(), {
        number: "TS2-EUR", currency: "EUR", balance: Decimal.parse("0.00"), status: "open",
      });
      await db.txn((t) => {
        t.update(eur, { add: { balance: Decimal.parse("-7.50") } });
        t.update(other, { add: { balance: Decimal.parse("7.50") } });
      });
      const [from, to] = [await db.get(eur), await db.get(other)];
      if (from.balance.toString() !== "80.00" || to.balance.toString() !== "7.50") throw new Error("transfer");

      // A listing, page by page.
      let page = await db.list(Customer.key("TS1").accounts(), { limit: 50 });
      for (;;) {
        for (const x of page.nodes) console.log("account", x.number, x.status);
        if (page.next === undefined) break;
        page = await db.list(Customer.key("TS1").accounts(), { after: { next: page.next }, limit: 50 });
      }

      // The unique index: the customer of an account number, or undefined.
      const owner = await db.lookup(Index.accountByNumber("TS1-EUR"));
      if (owner?.root?.id !== "TS1") throw new Error("owner");

      // Read, change, write back on the condition that nobody wrote in between (retried if so).
      await db.txn(async (t) => {
        await t.updateChecked(Customer.key("TS1"), (x) => {
          x.email = "grace@example.com";
        });
      });

      // What changed under the accounts since `since`, each change as a model.
      for (const ch of (await http.watch(Customer.any().accounts(), { from: since })).changes) {
        const x = ch.after;
        if (x?.type === "Account") console.log(ch.op, "account", x.node.number, x.node.balance.toString());
        else if (x?.type === "Entry") console.log(ch.op, "entry", x.node.posted.toString(), x.node.amount.toString());
      }

      // Untyped access, for tools: any path, fields as JSON.
      const n = await db.getUntyped(Path.root("Customer").key("TS1"));
      console.log(n.path, n.fields.email);

      // C1 was written under version 1, before `email` existed: read by field number.
      const c1 = await db.get(Customer.key("C1"), { tree: true });
      if (c1.email !== "" || (c1.accounts ?? [])[0].balance.toString() !== "100.00") throw new Error("C1");

      // Errors carry the server's status: inserting TS1 again is a conflict.
      try {
        await db.insert(Customer.all(), { id: "TS1", name: "Grace Hopper", branch: "B1", email: "" });
        throw new Error("a second TS1");
      } catch (e) {
        if (!(e instanceof OliviaDbError) || e.status !== 409) throw e;
        console.log("TS1 exists");
      }
    } finally {
      native.close();
    }
    ```

    `node main.ts` (or compile it with `tsc` first).

=== "Python"

    <!-- test: typed-python/main.py -->
    ```python
    import dataclasses
    import datetime
    import os
    from decimal import Decimal

    from bank_app import Account, AccountStatus, Customer, Db, Entry, Index, Path
    from oliviadb import OliviaDbClient, OliviaDbError
    from oliviadb.native import NativeClient

    env = os.environ
    key = env["OLIVIADB_KEY"]
    with NativeClient.connect_tls(env["OLIVIADB_NATIVE_HOST"], int(env["OLIVIADB_NATIVE_PORT"]), "token", key,
                                  ca_file=env["OLIVIADB_CA_FILE"]) as native:
        db = Db(native)
        http = Db(OliviaDbClient(env["OLIVIADB_URL"], api_key=key))

        # Where the accounts' change stream is now: the watch below starts there.
        since = http.watch(Customer.any().accounts()).position

        # New nodes are typed, keys included.
        db.insert(Customer.all(), Customer.New(id="TP1", name="Grace Hopper", branch="B1", email=""))
        eur = Customer.key("TP1").account("TP1-EUR")
        db.insert(Customer.key("TP1").accounts(),
                  Account.New(number="TP1-EUR", currency="EUR", balance=Decimal("100.00"), status=AccountStatus.OPEN))

        # One transaction: the entry and the balance, all or none.
        with db.txn() as t:
            posted = datetime.datetime(2026, 12, 1, 10, tzinfo=datetime.timezone.utc)
            t.insert(eur.entries(), Entry.New(posted=posted, seq=1, amount=Decimal("-12.50"), memo="coffee beans"))
            t.update(eur, Account.Patch(add_balance=Decimal("-12.50")))

        # The customer and everything under it, as models.
        c = db.get(Customer.key("TP1"), tree=True)
        a = c.accounts[0]
        print(c.name, a.number, a.balance, a.entries[0].memo)
        assert a.balance == Decimal("87.50"), a.balance

        # Two customers in one transaction (the profile's `txn scope cross`): a transfer.
        db.insert(Customer.all(), Customer.New(id="TP2", name="Alan Turing", branch="B1", email=""))
        other = Customer.key("TP2").account("TP2-EUR")
        db.insert(Customer.key("TP2").accounts(),
                  Account.New(number="TP2-EUR", currency="EUR", balance=Decimal("0.00"), status=AccountStatus.OPEN))
        with db.txn() as t:
            t.update(eur, Account.Patch(add_balance=Decimal("-7.50")))
            t.update(other, Account.Patch(add_balance=Decimal("7.50")))
        assert (db.get(eur).balance, db.get(other).balance) == (Decimal("80.00"), Decimal("7.50"))

        # A listing, page by page.
        page = db.list(Customer.key("TP1").accounts(), limit=50)
        while True:
            for x in page.nodes:
                print("account", x.number, x.status.name)
            if page.next is None:
                break
            page = db.list(Customer.key("TP1").accounts(), after=page.next, limit=50)

        # The unique index: the customer of an account number, or None.
        owner = db.lookup(Index.account_by_number("TP1-EUR"))
        assert owner is not None and owner.root is not None and owner.root.id == "TP1"

        # Read, change, write back on the condition that nobody wrote in between (retried if so).
        db.run_txn(lambda t: t.update_checked(Customer.key("TP1"), lambda x: dataclasses.replace(x, email="grace@example.com")))

        # What changed under the accounts since `since`, each change as a model.
        for ch in http.watch(Customer.any().accounts(), from_=since).changes:
            if isinstance(ch.after, Account):
                print(ch.op, "account", ch.after.number, ch.after.balance)
            elif isinstance(ch.after, Entry):
                print(ch.op, "entry", ch.after.posted, ch.after.amount)

        # Untyped access, for tools: any path, fields as JSON.
        n = db.get_untyped(Path.root("Customer").key("TP1"))
        print(n.path, n.fields["email"])

        # C1 was written under version 1, before `email` existed: read by field number.
        c1 = db.get(Customer.key("C1"), tree=True)
        assert c1.email == "" and c1.accounts[0].balance == Decimal("100.00")

        # Errors carry the server's status: inserting TP1 again is a conflict.
        try:
            db.insert(Customer.all(), Customer.New(id="TP1", name="Grace Hopper", branch="B1", email=""))
            raise AssertionError("a second TP1")
        except OliviaDbError as e:
            assert e.status == 409, e.status
            print("TP1 exists")
    ```

    `python3 main.py`.

## Reading, writing, transactions

* **Reads** take typed paths: `get(path)` (a node; with `tree` its subtree; with `as_of` at a
  version), `list(collection)` (a page; `after`, `to`, `prefix`, `limit`; give a page's `next`
  back as `after` for the next one), `lookup(Index.name(parts))` (a `unique` index gives the
  record's root or none, another index every hit: pages of the server are followed with `next` until there is none, so 150 hits are 150, not the first 100; Rust 0.5.4. Where a client's `lookup` still returns only the first page, use its page call (`after`, `limit`) and give `next` back), `search` where the profile grants it.
* **Several pages and `as_of`.** `list_all`/`listAll`/`pages`/`iter`, `Page.following`/`next`/
  `continue_after`, `count`, `sum`, `min`, `max` and `Lookup::count` read every page after the
  first at the first page's version, so the pages are one snapshot. A profile that does not
  say `as_of allowed` (the default `consistency strong`) answers that with `403 ... does not
  allow reads as of a time`: from 0.5.5 every client then reads the page again without `as_of`
  and the following pages are not pinned either, so the walk sees the data as they change (an
  `as_of` you give yourself is never dropped; the Java client does this already). To
  ask for it from the start and save the refused request, pass `snapshot: false` (`snapshot=False`
  in Python, `listAll` and `pages` in TypeScript; Rust: `list(..).pages()`, which never pins; Java: `list(..).pages()`, which does not pin). Test a paging loop with a fixture of more than
  one page on a profile without `as_of allowed`: with one page it passes, and fails in production
  once the collection grows. A tree read cut at 1000 nodes continues with `list(path, after=cut.next,
  as_of=version)`: give the `as_of` only to a profile that allows it, else leave it out.
* **Cut trees.** A tree read stops at 1000 nodes, and `each(n)` keeps `n` children of every
  listing; the listings either cut are named with the position to go on from. Java:
  `Children.page(account.entries())` (a `Page` whose `next()` goes to `afterNext`). Rust:
  `get(..).tree().send_cuts()` gives the model, the version and the `Cut`s (listing path and
  `next`), `Raw::children_page` a listing as a `Page`; continue with
  `list(..).after(Cursor::next(&cut.next))`. TypeScript: `db.getCuts(path, { tree: true })` and
  `list(path, { after: { next: cut.next }, asOf: version })`. Python: `db.get_cuts(path)` and
  `db.list(path, after=cut.next, as_of=version)`. A `next` that is the empty text is a listing the
  limit stopped before its first child: it is listed from its start, and the clients send no
  `after` for it.
* **Java specifics.** The decoder reads through typed accessors: a value that is missing or of
  another type is a `DecodeException` that names the node and the field (`Account/A-1.next_seq:
  ...`), never a bare `NullPointerException`. A model read without `tree()` has an empty list for
  each kind of children (never `null`); `isTree()` and `Children.isRead(list)` (or `children.isRead()`; the component is a `Children<T>`, with `next()` and `page()` too) tell whether it was
  read with its subtree, and the model's equality does not depend on it. A listing that
  `each(n)` cut is `Children.page(account.entries())`, a `Page` whose `next()` goes to
  `afterNext`. `lookup` of a `unique` index gives `Optional<LookupHit<R>>`: the path of the node the
  index found (which entry, for an index on a child type), its record's path and the root. A
  `ref` field is the target's key (`Ref.to(Customer.key("C1"))`, text `C1`, not `Customer/C1`; Rust, TypeScript and Python build one the same way from a typed node path, and `key_parts()` (`keyParts` in TypeScript and Java) gives its decoded key parts, so a key with a space, `,` or `/` needs no encoding by the caller; in Rust, TypeScript and Python `ref.key()` gives the target's typed key where the type has no parent and no twins (Rust `let k: MerchantKey = txn.merchant.key()?; db.get(k)`, TypeScript `const k: MerchantKey = txn.merchant.key(); await db.get(k)`, Python `k: MerchantKey = txn.merchant.key(); db.get(k)`; in TypeScript and Python `MerchantKey` is the typed path `Merchant.key("M1")`, and `key()` of a reference to a type with a parent or twins raises, in Python mypy refuses it); Java cannot derive the path class from `Ref<T>`, so there the typed key of a reference is `Merchant.of(ref)`, and `Ref` has no `Default`, so a model cannot hold an empty reference); `Ref.to(path)` writes every level of the path, which is right for a reference that starts at the root (`ref Merchant`) and wrong for a relative one (`ref ../Account` stores only the account's own key, `A1`, and the server refuses `C1/A1`); for each reference field of a type the generated code has, whose levels have unique keys, the generated model has a constructor of exactly the levels the field stores: Python `Card.account_ref("A1")` (a static method, typed `Ref[Account]`), TypeScript `Card.accountRef("A1")`, Rust `Card::account_ref("A1")`, Java `Card.accountRef("A1")`; an absolute reference to a child type takes the key parts of each level in order (a part name two levels share gets the type's name in front); API 2 code has none yet);
  `db.get(Customer.of(account.customer()))` follows it where the profile grants the read. A
  profile's `list ... limit N` is the default of that listing and `limit(n)` above it throws before
  sending. In Java every model keeps the path the answer named for it (`path()`, and `node()` for
  the typed path), so a child read in a tree can be addressed without its parent
  (`db.delete(entry.node())`). The path does not affect `equals` or `hashCode`. Use the
  constructor without a path for a local value; `node()` then throws `IllegalStateException`.
  Generated packages are JSpecify `@NullMarked` (the Java client supplies the dependency);
  components marked `@Nullable` can be absent, such as a case field that a profile doesn't
  always show. Check such accessors for null. A field hidden entirely by the profile has no
  accessor. A masked value that is shown is a string. No reference is `null`: an optional
  `ref` that is not set reads as `null` (Jackson modules included), never as `Ref("")`, and a
  required `ref` is never `""` (the server refuses it, so a client must not write one). A
  `""` from older data is still read, and `isNone()` (deprecated) still reports it. `ref.keyParts()`
  gives the target's key parts decoded, to compare with the target's own key; the typed key of a
  reference is `Merchant.of(ref)`, a path `get` takes.
  Fields are described once with typed descriptors
  (`ModelType.of(..).field(1, "balance", FieldType.decimal(18, 2))`) and an enum's stored codes
  are in the enum (`OPEN("open", "O")`). Generated classes call `ModelType.requireRuntime` when they load: code generated by one
  release and run with a client of another interface fails there, with both releases in the
  message.
* **Continue a cut tree listing**: a `get …/**` grant also permits listing the descendants it
  shows, without a separate `list` grant. In Java, use `Children.page(customer.notes())` and pass
  its cursor and version to `db.list(customer.node().notes()).afterNext(page.next()).asOf(page.version()).send()`
  when `page.next()` is non-null and the profile grants `as_of`.
* **Variant hierarchies in Java.** A `variant on k { .. }` field is one sealed interface of case
  records (`Kind.Card`, `Kind.Cash`) when the profile's reads and writes show the same fields of
  every case: the same records are read, inserted and updated. When they differ (a case has a
  field the profile masks or leaves out of reads, or one it cannot write) the generator makes a
  second sealed interface, `KindNew`, for what `New` and `Patch` send, and does not merge the two.
  This is by design, not a missing feature. A read record lacks the masked or left-out fields, so
  a single record type for both would either have components that are `null` after a read and
  required in a write, or accept a record read from the server as an insert and fail only when
  the server refuses it; with two interfaces the compiler refuses `Patch.setKind(readCase)`, and a
  case of the read hierarchy cannot be written back by mistake. Convert explicitly:
  `new KindNew.Card(..)` from the fields of the read case. Reads of either shape decode from the same stored
  bytes; the choice of hierarchy is made per profile when the code is generated.
* **Writes**: `insert(collection, new node)`, `update(path, patch)` (a patch sets fields and
  adds to numbers: `add` changes a value relative to the stored one, in the transaction, without
  a read first), `delete(path)` where granted. In Java, name a new node's fields with
  `Account.newNode("A-3").currency("EUR").build()` rather than positional arguments.
  Pass the key parts in schema order and choose each variant case explicitly. `build()` throws
  `IllegalStateException("missing required fields balance, status")` for every required field
  that was not set: no builder field has an initial value, and the builder never fills one with its type's default (`""`, `0`, the epoch,
  the first enum member, which is often a real state such as `open`), as the other languages do
  not compile an insert that leaves one out. An `optional` field not set is absent, and the
  component of `New` that holds it is `@Nullable`. The positional `New` constructor takes every
  field.
* **Models in a web handler.** A Python model is a frozen dataclass and a TypeScript model a plain
  object with `bigint` and `Decimal` fields, which a JSON encoder does not know. FastAPI (and
  anything that calls `json.dumps`) needs nothing more than the helper: `json.dumps(model,
  default=oliviadb.dsl.json_default)`; FastAPI's `jsonable_encoder` and response models read a
  dataclass as it is. In TypeScript use `JSON.stringify(model, jsonReplacer)` or `stringify(model)`
  (`bigint` is a number up to 2^53 and a string above it, as the HTTP API writes 64-bit integers).
* **Upsert: `put`** (Rust, TypeScript, Python, Java): `db.put(Shelf::all(), new_shelf).send()?` (TypeScript
  `await db.put(Shelf.all(), {..})`, Python `db.put(Shelf.all(), Shelf.New(..))`) updates the node
  named by the key in the new node when it exists and inserts it when it does not, in one transaction
  (`POST /v1/txn`, op `put`); the result's `op()` (`op`) says `insert` or `update`, and `t.put(..)` in a
  transaction leaves each one's answer in `ops`. It is generated only where the profile grants
  `insert` and an `update` that may change every field of the new node (an update of a node that
  exists sends them all), on a keyed type with unique keys; otherwise it does not compile (in Python it
  is absent). As with every write, one that was sent and got no answer is never sent again by the
  client (`OutcomeUnknown`): read the node, then decide. A put of a node that exists writes the whole
  node, so an optional field given as `None` (`null`, or `undefined` or left out in TypeScript) is
  **cleared**, as an insert leaves it absent; the clients send it as `null`. In Java `db.put(path, coll, node)` takes a
  collection that implements `CanPut` (generated on the same condition, so a `put` the profile does not
  grant does not compile); `written.op()` says `insert` or `update`.
* **`txn`** collects operations and sends them as one transaction, all or none, over any
  records the profile may write: one customer under `txn scope aggregate` (the default),
  several under `txn scope cross` (a transfer between two customers, below). **`update_checked`** (`updateChecked`) reads
  a node, lets your function change the model, and writes back the fields it changed on the
  condition that the node is unchanged since the read; when another writer came first the server
  answers 412 and the transaction runs again, at most three times. In Python, `with db.txn()`
  runs once; `db.run_txn(f)` retries.
  The function may change only what an update can write: an optional field set to nothing is cleared;
  a change to a key, a path, a child listing or a masked field is refused with an error instead of being
  dropped (Rust: `Model::fixed`, generated; TypeScript: the model's ungranted properties are `readonly`),
  and, in Rust, a field the profile's patch does not grant, or a value that breaks a field's limit, is
  refused before anything is sent.
  For Java, `t.check(account, w -> w.status(LedgerStatus.OPEN))` checks the value the
  transaction sees, without a prior read. A failed field check is not retried. A numeric add
  result can also be the key of a later insert (the generated `NewFields` supplies just the
  non-key fields):

  ```java
  var done = db.txnValue(t -> {
      t.check(account, w -> w.status(LedgerStatus.OPEN));
      var seq = t.updateAs(account, p -> p.addNextSeq(1), Ledger.Added.NEXT_SEQ);
      t.insert(account.entries(), seq, new Entry.NewFields("posted"));
      return seq;
  });
  long allocated = done.value().value();
  ```

  Generate these APIs with `oliviadb codegen --lang java`, and pass `--profile NAME` to
  limit them to that profile. A check or binding can only name a field the profile reads
  unmasked; a binding also needs permission to update that field. Use the bound key only in
  the transaction that allocated it, on a collection with a single matching numeric key.

  The Rust, TypeScript and Python code has the same operations. Each takes the model's fields
  the profile reads unmasked:

  | | Rust | TypeScript | Python |
  | --- | --- | --- | --- |
  | Check | `t.check(path, \|w\| w.status(S::Open))`, `w.balance_cmp(Cmp::Ge, v)` | `t.check(path, { balance: { ge: v } })` | `t.check(path, {"balance": Cmp(ge=v)})` |
  | Bind an `add` | `let b = t.update_as(path, patch, "s", "next_seq")?` | `const b = t.updateAs(path, patch, "s", "nextSeq")` | `b = t.update_as(path, patch, "s", "next_seq")` |
  | Use it as a key | `t.insert_bound(coll, &b, new)?` | `t.insertBound(coll, b, new)` | `t.insert_bound(coll, b, new)` |
  | Read it | `written.value(&b)` | `b.valueIn(written)` | `b.value_in(written)` |

  A failed check is a 412 that names the `field`; the retrying `txn` forms run the function again
  only on a 412 of `unchanged_since` or `update_checked`, never on a failed check.
* **Paths and limits.** A model read from the server carries its `path`, and `node()`
  (`Account.node(m)` in TypeScript) gives the typed path of that node, so a child read in a
  tree can be updated or deleted without rebuilding its key. `node()` refuses a model whose `path` is not the one the server named when it read the node, at every level of the path and for every type (so one whose `path` was changed to another parent is refused): in Python the path of a read model is a `ServerPath` that `dataclasses.replace` of other fields keeps; in TypeScript the model object is remembered, so a copy (`{ ...model }`), a model built by the program and one made from JSON are refused too (`RequestRefusedError`; read the node again). `node()` also refuses a model whose key field was changed, so that `path` names another key. It does not notice a `path` that the program itself took from another record with the same last key (Python, Java and Rust; TypeScript refuses it; 0.7.0 refuses it in every language). A unique `lookup` gives the hit
  (`path`, `record`, `root`), as a `lookup` on an index that is not unique does. A listing
  without `limit` asks for the profile's `list ... limit N`; a `limit` above it is refused by the
  client before anything is sent (`Error::Config` in Rust, `RequestRefusedError` in TypeScript
  and Python).
* **Transaction functions may run again.** `txn`, `run_txn` and their async forms run the
  function again after a 412 of `unchanged_since` or `update_checked`, so side effects (mail,
  files, metrics) belong after the call returns. The run's number is `t.attempt` (`attempt()` in
  Rust and Java, `Txn.attempt` in Python, `t.attempt` in TypeScript), and the number of reruns is
  a setting of the call (`txn_with(retries, f)`, `txnValue(f, retries)`, `retries=`,
  `{ retries }`; `0`: one run). `t.get` is a plain read of the newest version, not part of the
  transaction: only `unchanged_since` or `update_checked` make the commit depend on it. The
  `with db.txn()` form of Python runs its block once and never retries.
* **Async transactions.** A function given to a sync API must be a plain function: Python refuses
  one that returns a coroutine (`lambda t: post(t)` with an `async def`) with `TypeError`
  instead of committing no operations, and a blocking `t.get` on the event loop's own thread
  raises instead of deadlocking (`await t.get_async(p)`). Java's `txnValueAsync` runs the
  function on a thread pool of the library (or the `Executor` given), never on the JVM's common
  pool. Rust's `List::stream_async()` is a stream (`next().await`), not a blocking iterator.
* **Committed, results omitted.** When a native answer to a transaction has `results_omitted` the
  write is applied: Java's `txn` returns normally and `Bound.value()` throws
  `OutcomeUnknownException` (never retried); do not send the transaction again, read the data.
* **A path names its type.** A typed path built from text (`Path.from_text`, `Path.fromText`,
  `Path.of`) must name the type it is used as, level by level (`Customer/C1/Account/A1`); a path
  taken from a request body that names another type or level is refused by the client before
  anything is sent. A write (update, delete) cannot address an ordered child by position
  (`Twin::At`, `Twin.at`, `{ at: n }`, `Twin(at=n)`): it is whichever child is n-th when the write
  arrives, so two concurrent "delete the first note" delete two notes. Read the child and give
  its ordinal. A listing's `where` encodes a timestamp and a decimal as `check` and writes do
  (Python: `...000000Z`, no exponent; a naive `datetime` is refused).
* **Watch** (`watch` grants): `watch(path)` gives a batch of changes after `from` (`now` by
  default, `start`, or a position a batch gave) with the position after them, over HTTP; over
  the native protocol the changes stream as they come (`stream()`, `watchStream`,
  `watch_stream`). In Java the two are different classes, so the wrong one does not compile:
  `watch(..).send()` is a method of `BankHttpDb`, `watch(..).stream()` of `BankNativeDb` (both
  generated when the profile grants a watch); `BankDb` takes either transport and has no watch. Each change has its operation, path and the node before and after as models
  of the types under the watched path. A position as `from` is **exclusive**: the stream starts after
  the change at that position (a change's own `position` is where to resume after it), so a consumer
  that stores the position of the last change it handled and resumes from it sees each change once
  and never the last one again (spec `native-protocol.md` 4, "Starting a change stream"; test
  `from_a_position_starts_after_the_change_at_that_position`, `oliviadb-server/tests/native_credit.rs`).
* **Untyped access** stays for tools and dynamic paths: `get_untyped`, `list_untyped`
  (`getUntyped`, `listUntyped`) on a `Path`, with the fields as JSON.

## Concurrency and lifecycle

A `Db` is made once, over one shared client, and used by every thread or request handler at the
same time: requests of different threads run at once and each gets its own answer. A
transaction is not an object you keep or share: `txn` collects one on the calling thread, from
one call of your function (or one `with` block in Python), and sends it as one request when the
function returns, retrying the function on a 412. There is no transaction bound to a thread
and nothing to commit or roll back by hand.

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| the `Db` | `Send + Sync`: one per process, `Arc<Db>` or `&Db` in threads | thread-safe: one per process (a singleton bean) | one per process, any number of requests in flight | thread-safe: one per process |
| a transaction (`txn`) | `&mut Txn` inside the closure only | `Txn` inside the function only | the callback's argument, inside the callback only | inside the `with db.txn()` block or the `run_txn` function only |
| a watch stream | `Send`, read by one thread; dropped: cancelled | one thread reads it; `close()` | one consumer; stopping the iteration cancels it | one thread reads it; `close()` |
| the connection under it | `Native` or `Client`: share one, close the native one at shutdown | `NativeClient` or `OliviaDbClient`: share one, close the native one at shutdown | `NativeClient` or `OliviaDbClient`: share one, `close()` the native one at shutdown | `NativeClient` or `OliviaDbClient`: share one, close the native one at shutdown |

Reconnecting, several connections, keep-alive and async code are the client's business:
[concurrency and lifecycle of the clients](sdks.md#concurrency-and-lifecycle).

## Patches, async code and tracing

Three things the clients share, in the shape each language has. They are switches of the
client you opt into: nothing here changes a program that does not use them, except the first
point for Python callers that passed `None`.

**Leaving a field out of a patch (Python).** A generated `Patch` field defaults to
`UNSET` (`from oliviadb.dsl import UNSET`; the name is not exported by the `oliviadb` package), not `None`: a field you do not give is not sent, and
`None` is refused with a `ValueError` that names the field, because a field cannot be set to
null. A `Patch` with nothing given is refused too. Callers that passed `None` meaning "not
given" must stop passing it.

**Async code.** The blocking clients block the calling thread, and async programs do not call
them directly. What an async program uses depends on the transport: over the **native protocol**
the async clients are multiplexed on the event loop and hold **no thread per call** (Rust
`AsyncNative`, Python `AsyncNativeClient`, Java `sendAsync()`, TypeScript's promises: next
paragraph); over **HTTP** the adapter below runs each request on a worker thread, so the event
loop is never blocked. Do not wrap the typed clients in `spawn_blocking`, `asyncio.to_thread` or
`Schedulers.boundedElastic()` yourself.

| | Python | Rust (feature `async`) | TypeScript | Java |
| --- | --- | --- | --- | --- |
| the async `Db` | `oliviadb.aio.AsyncDb(db)`: `await adb.get(p)` | `AsyncDb::native(conn)`: `adb.db().get(p).send_async().await` (over HTTP: `adb.run(\|db\| db.get(p).send()).await`) | the client is promise based already | `sendAsync()` on a request, `txnAsync` |
| a listing as a stream | `async for n in adb.list_all(coll)` | `adb.list(coll)`, a `futures_core::Stream` | `for await (const n of db.listAll(coll))`, pages: `db.pages(coll)` | `list(coll).all()`, `.stream()` |
| changes as a stream | `async for c in adb.watch_stream(path)` | `adb.changes(path, from)` | `for await (const c of db.changes(path))`, over either protocol | `publisher()` |
| a transaction | `async with adb.txn() as t` | `adb.run(\|db\| db.txn(..))` | `await db.txn(t => ..)` | `txnAsync` |

Dropping or cancelling an awaited write does not undo it: a write that was sent may have been
applied, so read before you send it again (the same rule as a lost connection).

**Async and the typed builders (no thread per call).** Over the async native clients
(Rust `native::AsyncNative` through `AsyncDb::native`, Python `AsyncNativeClient` through
`AsyncDb.native`) every typed call is a future or a coroutine on the event loop and holds **no
thread**: in Rust each builder has a `send_async()` beside `send()` (`get`, `list`, `insert`, `put`,
`delete`, `lookup`, `search`, `get_many`, `insert_many`, `update`, `txn_async`,
`Watch::stream_async`); in Python `AsyncDb`'s methods are the same typed methods. The blocking and
the async call are one body (Rust: the request is built and decoded by the same `async fn`, which
the blocking `send` polls on the calling thread; Python: the typed methods are generators of
requests, answered by a blocking connection or awaited on the async client), so they cannot differ
in what they send. A dropped future or cancelled task cancels the request on the server (CANCEL).
Inside `txn_async` / `async with adb.txn()` read with `t.get_async(..)`. Over HTTP or the blocking
native client the transport is blocking: Rust's `send_async` refuses (an `Error::Config` naming the
way out) and `AsyncDb::run` holds one thread of tokio's blocking pool per call; Python's `AsyncDb`
runs each call on a thread of the default executor (`min(32, cpu + 4)`). Tests: 1000 concurrent
typed calls on a live server, on two Rust worker threads with the blocking pool occupied
(`tests/generated/async_load.rs`), and on an executor that refuses every job in Python
(`tests/test_aio_load.py`). TypeScript's builders are `async` and need no thread. In Java the native client's `sendAsync()` and `txnAsync` hold no thread either (2,000 requests in flight on one connection leave the thread count unchanged), so a reactive caller needs no `boundedElastic` wrapper around them.

**Tracing.** Every client can send a W3C `traceparent` (Trace Context, section 3.2) per request,
so that the server's spans are children of the caller's span, and tells a hook of each call when
it ends, for logs and metrics. The header is asked of a function for each request (the current
span's context of your tracer; nothing returned sends none), over HTTP as the header and over the
native protocol as the request's `traceparent` parameter. One call is one event, however often
the client tried again inside it; a hook that throws cannot fail a request.

| | Rust | Java | TypeScript | Python |
| --- | --- | --- | --- | --- |
| a `traceparent` per request | `Client::builder(..).traceparent_with(\|\| ..)`; `Native::observe(..)` | `OliviaDbClient.builder(..).traceparent(supplier)`; `NativeClient.traceparent(supplier)` | `new OliviaDbClient({ traceparent: () => .. })`; `native.observe({ traceparent })` | `traceparent=lambda: ..`; `NativeClient.observe(traceparent=..)` |
| a hook per call | `.on_request(\|e\| ..)`, again for several; `Native::add_listener` (`RequestEvent`) | `Db.observe(RequestObserver)`, `Db.addObserver(..)` for several | `onRequest: (e) => ..` or an array of hooks (`RequestEvent`) | `on_request=`, `add_listener(fn)` for several (`RequestEvent`) |
| a path without keys | `e.path_template()`, `trace::path_template(path)` | the observer gets no path | `e.pathTemplate`, `pathTemplate(path)` | `e.path_template`, `path_template(path)` |
| a fresh one | `new_traceparent(sampled)` | `OliviaDbClient.newTraceparent(sampled)` | `newTraceparent(sampled)` | `new_traceparent(sampled)` |
| retry and reconnect hooks | `Client::builder(..).on_retry(f)` (`RetryEvent`), `Native::on_reconnect(f)`, `AsyncNative::on_reconnect(f)` (`ReconnectEvent`); the async client also has `observe` / `add_listener` | `Builder.onRetry(hook)` (`RetryEvent`), `NativePool.onReconnect(hook)` (`ReconnectEvent`); the Spring Boot starter counts `oliviadb.client.retries` and `oliviadb.client.reconnects` with Micrometer, and `OliviaDbClientCustomizer` beans add hooks | `onRetry` option (`RetryEvent`), `ReconnectingNativeClient.onReconnected(hook)` | `on_retry=`, `add_retry_listener(fn)` (`RetryEvent`); `add_reconnect_listener(fn)` on the reconnecting clients (`ReconnectEvent`) |
| the current OpenTelemetry span as `traceparent` | feature `opentelemetry`: `Traceparent::from_fn(trace::otel_traceparent)` | module `oliviadb-otel`: `builder.traceparent(OtelTraceparent.current())` | `traceparent: otelTraceparent(await import("@opentelemetry/api"))` | `traceparent=otel_traceparent` |
| `tracing` / logging | feature `tracing`: `trace::tracing_hook()`, `tracing_retry_hook()`, `tracing_reconnect_hook()` (events on target `oliviadb`, path as a template) | not yet | not yet | `logging.getLogger("oliviadb")` |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add tracing to my service: give the OliviaDB client a
    traceparent from the current OpenTelemetry span and log the status and duration of every
    call, then show that a slow request appears under my span.
    ```

## Wildcards: patterns

A watch names the nodes it follows by a path with `*` for the key of one or more levels
(`watch Customer/*/Account/*/Posting`). The generated code has a **pattern** type for every node
type, for that and nothing else: `Customer.any()` is every customer, `Customer.any().accounts()`
every account list, `.any()` on a list is any one account, so
`Customer.any().accounts().any().postings()` is the postings of every account of every customer.
Under a concrete parent a list has `any()` too (`Customer.key("C1").accounts().any()`; Rust:
`Customer::key("C1").accounts().any()`).

A pattern is not a node path: it has none of the get, update and delete members, so
`db.delete(Customer.any())` does not compile (Python: `TypeError` at run time, `mypy` refuses it),
and only `watch`, `watchStream` and `changes` take it. The key `"*"` is never a wildcard: a typed
path with `"*"` as a key part names the node whose key is the text `*` (`%2A`), and a watch of such
a path is refused with an error that points to patterns, because no grant names it and the server
would accept it and deliver nothing.

## Compile-time split of watch and stream

In Java the change stream and the batch of changes are different classes
(`BankHttpDb.watch(..).send()`, `BankNativeDb.watch(..).stream()`), so the wrong one does not
compile. Rust and TypeScript keep one `Db` over both transports: `watch` over the native protocol
and `watchStream` (`stream`) over HTTP fail with an error that names the other call. A split like
Java's is not made there because it changes the type of `Db`: Rust would need a transport
parameter on `Db`, `Txn` and every request type, and TypeScript the same on its classes, which
breaks every program and every generated file of the 0.x line at once. The same is true of
Python, where `mypy` could check it. TypeScript's `db.changes(..)` and Rust's `AsyncDb::changes`
take either transport, so a program that only wants the changes needs no choice. Open for the next
breaking release.

## Where a change stream starts

A change stream that a program opens waits for the server to say where it starts, so a write
made after the call returns is on the stream. From 0.6.0 the native protocol's HELLO offers
`change_started=1` and the server answers a `STARTED` frame (the HTTP event stream: a
`started` event; [network API](network-api.md)); the client returns after it and shows what
the server fixed:

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| typed stream | `db.watch(..).stream()`: `start_position()`, `start_confirmed()` | `NativeDb.watch(..).stream()`: `startPosition()`, `startConfirmed()` | `db.watchStarted(paths)`: `start`, `startConfirmed` | `db.watch_started(*paths)`: `start_position`, `start_confirmed` |
| untyped | `Native::changes`, `Client::change_stream_started` | `NativeClient.changes`, `OliviaDbClient.changeStream` | `NativeClient.changesStarted`, `OliviaDbClient.changeStream` | `NativeClient.changes`, `OliviaDbClient.change_stream` |

Against a server older than 0.6 (or one that sends no acknowledgement; the client waits 3 s for
the event stream's `started`) the start is unconfirmed: the position is empty (`None`, `null`),
`start_confirmed` is false and the behaviour is as before.

## Newest first, from a key, counts per value, bulk inserts

A listing of a typed client takes the parameters of [queries](queries.md): reverse key order,
an inclusive `from` key, an inclusive `to` key, and counts (with exact sums) per value of one to four
fields in one read, the pages merged.

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| reverse key order | `List::desc()` | `ListReq.descending()` | `order: "desc"` | `order="desc"` |
| the low end of the listing (where an ascending one starts and a descending one stops) | `List::from_key(..)` | `ListReq.from(parts)` | `from` | `from_=` |
| the high end (where an ascending one stops and a descending one starts) | `List::to(..)` | `ListReq.to(parts)` | `to` | `to=` |
| continue | `next` | `Page.cursor()`, `ListReq.after(Cursor)` | `cursor` | `next` |
| per value of fields | `group_by(&[..])`, `group_sum(&[..], field)` | not in 0.6.0 | not in 0.6.0 | `db.group_by(..)`, `sum=` |

**`from` is the low end, in either order.** `from` is the first key a listing can return in ascending
order, and the key where a descending listing stops ("the parts below which a descending listing stops": the
native protocol, `from` of a listing, and [queries](queries.md)). It does not say where a descending
listing starts: Java `from("k250").descending().limit(3)` lists the three highest keys of the listing, not
the three at `k250`. To start a descending listing at a key K, give `to(K)`.

A bulk load in Rust is `Db::insert_all(c, items)`: `insert_many` in chunks of 16 records, what a
transaction may write when the profile names no `max`, so a load into a default profile is
not refused with 413; a profile with a larger `max` takes `.chunk(n)`.

## After a schema change

Every stored node keeps the layout it was written with. Code generated from the schema the
server serves reads a node written under an older version **by field number**: a field the
older version did not have reads as its default (`""` for C1's `email` above), a field the code
does not have is ignored, a renamed field is read under its new name. The client learns an older
layout's fields from the native protocol's type descriptors, or over HTTP from `GET
/v1/layouts/{id}`, once per layout. Writes always use the generated (deployed) version: an
update of an older node writes it back in the new layout.

For Java, widening an enum leaves its existing names and stored codes intact. Older generated
Java code still reads nodes holding those members. A newly added member has no Java constant in
that code: a read (including a page or tree that contains the node) throws
`SchemaMismatchException` (not a `DecodeException`) that names the node (`nodePath()`), the
field, the member and the layout, like the other clients. To use the new member safely in a
rolling deployment, regenerate and deploy the readers before writers start using it.

An incompatible layout change (another type, length or scale under the same field number) is
refused by `oliviadb schema plan`. If the client nonetheless meets such a layout, it fails with
`SchemaMismatch` naming the field and both types; it never guesses.
Regenerate after every deployed change, and keep the code of a version until every service
reading with it is deployed with the new one: code a version behind reads newer nodes too (it
ignores the fields it does not know).

An enum that gained a member (`schema plan`: `enum widened`, with a warning naming the new
members) is read the same way: code generated before the change reads every node whose value is
a member it has, whichever layout the node was written with, and a listing of such nodes. A node
that holds a new member fails with `SchemaMismatch` naming the node, the field, the member and the layout;
no client decodes it to a guess. So deploy the regenerated services that read the type before
anything writes the new member.

## Version 2 writes and reads (Rust and Python)

These features need a server of 0.6.0 or later and a profile that grants them. They are in the Rust
and Python clients.

* **Reading as of a time.** `as_of` takes a version or an instant. Python: a `datetime` with a time
  zone (a naive one is a `ValueError` before any request). Rust: `.as_of_time(SystemTime)`. The client
  sends RFC 3339 in UTC; the server answers with the newest state at that time, also for a time after
  the last commit. The profile must say `as_of allowed`; without it the answer is 403 as for a version.
  A time before the data kept is 410 (`GoneError`); a time the server cannot answer yet is 412 `not-yet-visible`.
* **Idempotency keys.** Python `db.txn(idempotency_key="pay-42")` (also `run_txn`, `AsyncDb`), Rust
  `db.txn_keyed("pay-42", |t| ..)` (`txn_async_keyed`). The key is 1 to 255 characters and the profile
  must say `idempotency keep <duration>`. A repeat of the same request inside that time answers the
  stored result with `Written.replayed` true (Rust `Some(true)`) and writes nothing; the same key with
  another request is 409 `idempotency-conflict`. A request that got no answer is sent again under its
  key; without a key a write is never sent again (`OutcomeUnknown`). "The same request" means the same
  operations with the same values (the server compares a hash of them): a repeat must be what the first
  attempt sent, so a value that differs between attempts, such as a client-side timestamp in the body,
  makes the repeat a different request and answers 409 `idempotency-conflict` instead of the stored result.
  Build the body once for a business operation and send that same body on every retry of it; where the
  time is the server's, let the server assign it (`auto commit_time` is not available from typed code yet,
  OliviaDB/oliviadb#560).
* **Typed refusals.** Python: `OliviaDbError` has subclasses by status and type (`ConditionFailedError`,
  `StaleRecordError`, `DuplicateKeyError`, `UniqueViolationError`, `ReferencedError`,
  `IdempotencyConflictError`, `NotYetVisibleError`, `GoneError`; `IntegrityError` is the base of the ones
  about the data), each also the class its status gave before, so old `except` clauses go on working.
  Rust: `Error::refusal()` gives a `#[non_exhaustive]` `Refusal` enum. Members: `op_index` (the place of
  the operation in the transaction), `path`, `reason`, `phase`, `condition_name`, `condition_index`,
  `since`, `scope`, `index`, `existing`. A transaction function is not run again after a
  `condition-failed` (`db.txn`, `run_txn`): the condition would fail again.
* **Conditions stated in the write.** An update or delete says what must hold in the same transaction,
  with no read before it: `where` (the node as it is), `after` (as the update leaves it, up to 16 named
  conditions), `if_version` (a lost update; `aggregate` also a change below the node), and for an update
  `returning` (the values after it, in `Written.values`). A condition may compare a field with another
  field (`fld`, `neg`, `plus`, `minus`, `coalesce`). The refusal is a 412 that names the operation and the
  condition. Python: keyword arguments of `update` and `delete`. Rust: `dsl::Guards`, given to `Db::update(..)`
  as `.guards(..)` of the `Update` builder (`Db::update(..)` returns a `#[must_use]` `Update` that sends at
  `.send()`), to `Db::update_guarded` and `Txn::update_guarded` in one call, and to a delete as
  `Delete::guards`.
  A server lists `txn.conditions` and `txn.returning` in `GET /v1/capabilities`.

```python
w = db.update(account, Account.Patch(add_balance=Decimal("-25.00")),
              where=[Named("open", {"status": "open"})],
              after=[Named("funds", {"balance": Cmp(ge=neg(coalesce(fld("overdraft"), Decimal("0.00"))))})],
              returning=["balance"])
```

```rust
let g = Guards::new()
    .where_named("open", Where::default().with("status", Cmp::Eq, &"open".to_string()))
    .returning(["balance"]);
let w = db.update_guarded(account, debit, g)?;
```

Two helpers of version 2 code that a program meets when it handles keys and references itself:
`Ref.codecOf<T>()` of `@olivia-db/client/v2` is the reference codec typed to its target,
`Codec<Ref<T>>` (`Ref.codec` is unchanged), and `oliviadb::v2::keytext` of the Rust client is key
text: each part percent-encoded once (the unreserved characters of RFC 3986, with `~` also
encoded), parts joined by `,` and levels by `/`, and a parser that refuses text that does not
round-trip ([upgrade to 0.6](migration-0.6.md) shows an example).

## Typed find (version 2 code)

`oliviadb codegen --api 2` writes a `find` for each index the profile may use, so a program asks a node
type by the value of its fields and gets the generated model back, with no index name in the code. The
server chooses the index (`GET /v1/find/{type}`, see [queries](queries.md)) and refuses a question no
synchronous index serves (422 `no-index`); a find never scans.

A find is written for an index that is ordered, synchronous (not `async`), not partial, has no expression
part, whose parts are text or integer fields (or key parts) the profile shows, and for which the profile
has `lookup <index> -> <aggregate>`; with `--admin` every such index of the schema. A grant `get X/{id}/**` shows the
fields of `X` and of every type below it, as `get X/{id}` does, so it gives the same finds. Two indexes with the
same parts give one find. The name is the node type and the fields: for `index card_by_pan on
Customer/Card(pan)` it is `find_card_by_pan(pan)` in Rust and Python, `findCardByPan(pan)` in
TypeScript and a static `findCardByPan(pan)` in the generated Java class. Each returns a `Find` of the
SDK (`oliviadb::v2::Find`, `oliviadb.v2.Find`, `Find` of `@olivia-db/client/v2`,
`com.oliviadb.client.v2.Find`).

The generator runs in CI as part of the group `guide-codegen`, on a schema with an index and a profile
that may look it up:

<!-- test: guide-codegen/crm.olv -->
```text
schema crm version 1

aggregate Customer {
  key id: string(12)
  1 email: string(60)
  2 name: string(40)
}

index customer_by_email on Customer(email)

profile app for service "app" {
  get Customer/{id}
  list Customer limit 100
  insert Customer
  lookup customer_by_email -> Customer
}
```

<!-- test: guide-codegen/20-api2.sh -->
```sh
oliviadb codegen crm.olv --lang java --profile app --api 2 --out v2 >/dev/null
# The find for the index, named after the node type and the field, returns a Find of the SDK.
grep -q 'public static Find<Customer> findCustomerByEmail(String email)' v2/com/oliviadb/gen/crm/app/v2/CrmAppV2.java
# Version 1 code has none.
oliviadb codegen crm.olv --lang java --profile app --out v1 >/dev/null
! grep -rq 'findCustomerByEmail' v1
```

A `Find` has no transport. Send `type_path`, `by` and `key` with the native client's `find` (or
`GET /v1/find/{type}?by=...&key=...`) and give the JSON answer to `answer`. Each hit has the `path` of
the indexed node, the `path` of its `record`, and `root`: the root of the record as the profile's `get`
shows it, as the generated read type (`None`, `undefined` or `null` where the profile has no `get` of the
root). The node an index on a child type leads to is named by `path`; the answer does not carry its fields.
`next` of the answer is the `after` of the next page. A key part or field of another type, or a field the
profile does not show, gets no find: ask with the lookup of the index.

## Errors

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| the server refused (403 not granted, 404, 409 exists, 412 changed since) | `Error::Api`, `e.status()` | `OliviaDbException`, `e.status()` | `OliviaDbError`, `e.status` | `OliviaDbError`, `e.status` |
| a field's type conflicts with the generated code | `Error::SchemaMismatch` | `SchemaMismatchException` | `SchemaMismatchError` | `SchemaMismatchError` |
| the answer lacks a field the model requires (code generated without the caller's profile) | `Error::Decode` | `DecodeException` | `DecodeError` | `DecodeError` |

A certificate the client does not trust is not an unknown outcome: Java throws an
`UnavailableException`, TypeScript an `UnavailableError` and Python an error that says
the request did not reach the server, and none of them is retryable. Fix the trust
(`ca`, `--cacert`, the trust store) rather than the request.

An operation the profile does not grant is not a run-time error: it does not exist on the path
(Rust, Java, TypeScript compile errors; mypy in Python). The server checks the profile again on
every call, so code generated without `--profile` gets 403 for what the caller's profile does
not grant.

## Constraints of the schema in the code

The schema's types limit what a write may hold: `string(20)` is at most 20 bytes of UTF-8
(bytes, not characters: `é` is two), `decimal(18,2)` at most 18 digits and 2 fraction digits,
the integer types their range, `bytes(4)` exactly 4 bytes. The server refuses a write that
breaks them (422 `invalid-request`, and inside a transaction the whole transaction fails).
The generated clients check the same before the request is sent and raise the **same error**
(`InvalidRequestException`, `InvalidRequestError`: status 422, `detail` as the server words it,
`field` the field's name), so a test or a web layer sees one kind of failure, and nothing is
sent:

| | Check before sending | Metadata of the generated types |
|---|---|---|
| Java | `New` values and `Patch` sets (an `add` is a delta, checked by the server on the result) | `--validation`: Jakarta Bean Validation annotations on the components of `New` (`@Size(max = 20)`, `@Digits(integer = 16, fraction = 2)`, `@Min`/`@Max` of the small integer types, `@NotNull` of the required fields), so Spring's `@Valid` works on a request that carries them. Add `jakarta.validation:jakarta.validation-api` to the project |
| Python | `encode_fields` of inserts and patch sets (`dsl.check_limit`) | each field of the generated tables has `limit="string(20)"`, and the `New` class annotates its fields with `typing.Annotated` metadata of `oliviadb.constraints` (`Annotated[str, MaxLen(20)]`, `Digits(18, 2)`, `Ge`/`Le` of an integer's range): pydantic enforces `MaxLen`, `Ge`, `Le` when `annotated-types` is installed |
| TypeScript | `encodeFields` (`checkLimit`) | each field description has `limit: "string(20)"`, and `New<Type>Schema` is the JSON Schema (draft 2020-12) of the new node's JSON form (`maxLength`, `pattern` of a decimal's fraction digits, `minimum`/`maximum`, `x-oliviadb-limit` with the exact limit). An optional field also accepts `null`; a 64-bit integer (and a `uint32`) is a decimal string or a number within 2^53 (no bound is written as a number a JavaScript number would round), so the schema accepts the values the server accepts; the string form has the type's bounds (a 64-bit integer past its largest value, with leading zeros, or a uint32 past its range is refused). A `decimal(p,s)` is a string of at most `p-s` integer digits and `s` fraction digits; a variant is the enum's members and a `oneOf` of its cases, each with its own fields. Properties are the wire names of the fields (snake case), as the network API takes them, and a variant's case fields stand beside the others; `new<Type>Json(node)` turns the generated interface's value (camel case, a variant's case nested) into exactly that form, so it validates against the schema (`stringify` of the interface does not: it writes the interface's shape) |
| Rust | `New` values and `Patch` sets (`NewNode::validate()`, `oliviadb::dsl::check_limits`); a required field is a non-`Option` type, so it cannot be missing | each `New*` and `*Patch` lists its limits (`limits()`); derive-style validator integrations are open |

`@Size(max = 20)` counts characters, the server bytes: a string that breaks the annotation
breaks the server's limit too, but not the other way round, so the annotation is the cheap first
test and the client's own check, which counts bytes, the exact one. The same holds for `maxLength`
of the generated JSON Schema: it is a lower bound, a string it accepts may still exceed the
byte limit (`x-oliviadb-limit` names the exact one). A JSON Schema for a request
DTO is written the same way: `maxLength` for `string(n)` (characters; use the byte limit with
a `pattern` or the client check when text may be non-ASCII), `multipleOf` and `maximum` for
decimals, `minimum` and `maximum` for integers; the limits are in `oliviadb schema json FILE`
(the types in descriptor form, `string(20)`).

```sh
oliviadb codegen ledger.olv --lang java --profile teller --out src/main/java --validation
```

## By hand or with your coding agent

By hand: generate the code into your project, commit it or generate it in the build, and
regenerate when the schema changes. With the OliviaDB skills installed
([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)):

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, generate the typed TypeScript client of profile app
    from bank.olv and write a function that posts an entry to an account and changes its
    balance in one transaction, with a test against a local server.
    ```

The whole interface, per language: the [specification](https://github.com/OliviaDB/oliviadb-spec)
(`sdk-dsl.md`); the requests underneath: [network API](network-api.md#native-aggregates).
