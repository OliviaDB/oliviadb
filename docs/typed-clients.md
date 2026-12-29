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

!!! note "These examples use API 1"
    In Python, TypeScript and Rust, API 1 (`codegen` without `--api 2`) is deprecated since 0.7.1 and
    keeps working through 0.7; `codegen` says so when it writes it. For new code use
    [your classes as the model](sdk2/index.md) or
    [`--api 2`](#generated-types-in-api-2-read-draft-patch-key). In Java the generated API 1 classes
    are what [Spring Data repositories and `AggregateTemplate`](spring.md) take.

## Generate the code

A schema written without field numbers needs its [lock file](schemas.md#field-numbers) beside it
(`oliviadb schema lock FILE`); generation refuses to guess a number.

`oliviadb codegen FILE --lang L --profile NAME --out DIR` writes the code of one profile, the
one your application holds a key of; without `--profile` it writes the whole schema, for
services that read under several profiles. (`oliviadb schema client` is the same command and
requires `--profile`.) Generate from the schema the server serves, and
again whenever it changes.

What compiles follows the code you import, not the key you connect with: the code of the whole
schema offers every operation, and a `Db` given a key of `support` still takes the paths of the
module generated for `app`. The server checks every request against the key's profile and answers
403 for what it does not grant. For checks at compile time, import in each program the code of the
profiles whose keys it holds.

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
This is API 1, deprecated since 0.7.1 and kept working through 0.7, so that an application can upgrade
first and move later; `codegen` prints one line naming the masked fields of a profile. **API 2 (`--api 2`) types them as
`Masked`**, whatever the field's own type: it prints and serialises to JSON as the text the server
sent (Python: `str(m)`, `json.dumps(x, default=Masked.to_json)`), `display()` gives the text for a
screen, it compares only with another `Masked`, and it is not a value of the field's type, so it
goes into no draft, patch, condition or index lookup. A field that a profile does not show at all is
absent from its read type.

**A masked field is not written back.** A profile that may also update such a field gets a 422 with
`reason: "masked-value"` and `field` when it sends the mask back as the value, and when a `put` of
the whole node leaves a masked field that has a value out (in every language; the message names the
field and says what to do). Change the other fields with `update` and a patch of those fields only,
or with `update_checked` (`updateChecked`), which writes what your function changed; `put` is for a
profile that reads the masked fields plain. To delete a masked field, clear it in a patch.

In Rust, `use bank::prelude::*;` brings the generated types, `Db` and the value types and nothing of the runtime's internals, so an application's own `Page` or `Raw` does not collide; `use bank::*;` still works as before.
In TypeScript (API 1), import runtime types (`Db`, `Decimal`, `Instant`, `PlainDate`, `Ref`, errors) from `@olivia-db/client/dsl`; the generated module's `export * from "@olivia-db/client/dsl"` stays for 0.7 compatibility and is marked `@deprecated` and `@internal`.
In Java (API 1), `*Db.LAYOUTS` is marked `@Deprecated(since = "0.7.1")` as an internal constant for the Spring Boot starter's startup schema check; application code should read layouts through `OliviaDbClient.catalog()` (`GET /v1/data/catalog`) or use the typed `Db` methods instead.

### One program, several profiles

A program that holds two keys, say one that writes and one that reads for reports, generates one
unit for both: give `--profile` once per profile. Each profile has its own module with its paths,
`Db` and grants; a type that the profiles read alike is one type, so a function that takes a
`Customer` serves both.

```text
oliviadb codegen bank.olv --lang rust|java|ts|python --profile app --profile report --out gen
```

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| shared types | `bank::Customer` | `com.oliviadb.gen.bank.Customer` | `shared.ts` | `bank.shared` |
| one profile | `bank::app` | `com.oliviadb.gen.bank.app` | `app.ts` | `bank.app` |
| a node's path | `app::CustomerPath::key("42")` | `CustomerPath.key("42")` | `app.CustomerPath.key("42")` | the same |
| path of a node read | `app::CustomerPath::node(&c)` | `CustomerPath.node(c)` | `app.CustomerPath.node(c)` | the same |

The path constructors are on the path types (`CustomerPath`), not on the models, also for a type
that is not shared. What a profile may write does not decide the sharing of the read model: a
reading and a writing profile share `Customer`. Where a profile sees fewer fields or masked values,
the types are different on purpose, and nothing converts one into the other; the generator prints a
line for each type it does not share, with the first difference. The patch type is shared when the
profiles may change the same fields, else it is the module's: `CustomerPatch` (in Java and Python;
a shared one stays `Customer.Patch` in Java). The condition type is `CustomerCondition`. A reference
is `Ref<T>` without a typed key, also when its target is shared:
`CustomerPath.of(ref)` of the module gives the typed path. In Java the search and change unions of a
unit are not `sealed`, so a `switch` over them needs a `default`.
`--profile` given once generates what it did before. Several profiles are for the version 1 facade:
`--api 2`, `--spring` and `--lang openapi` refuse them, and so does `--package` with `--lang ts`.

### Variants under a profile

A profile that shows every field of every case (no `except`, no mask, the same in `get` and
`list`) has one set of case types, as the code of the whole schema. Where a read leaves a case
field out or masks it, inserts get case types of their own (`CustomerKindNew`), case fields of
the read types may be absent, and `codegen` says why:

```
Customer: reads and inserts have different case types: the field `reg_no` of the case `company` of `kind` differs: not every read shows it: show it in every get and list of the type
```

### Names that collide

A field keeps its name in the language's case; a word of the language gets a trailing `_`
(`class_`), and so does a generated member whose name a field has (`add_list_`, the add member of
a patch, beside a field `add_list`). Some schemas give two members one name, and `codegen`
refuses them and writes nothing:

```
codegen: Client: the field notes and the list of the child type Note (plural `Notes`) would both be `notes` in the Java code; give the list another name with --plural Note=WORD, or rename the field (`renamed from`)
```

The same is said of two child types with one plural, of two fields such as `key` and `key_` or
`ab_c` and `abC`, of enum members that differ in case only, and of a type named like a class
generated for another one (`ClientPath`, the enum `ClientKind` of a field `kind`).

Also refused:

* two child types where the list of one has the name of the other (`Entry` and `Entries`): the path
  class would have two methods `entries`. Give the list another name (`--plural Entry=WORD`) or
  rename a type. Java overloads the two and is still generated, with a warning; 0.8.0 will refuse
  it there too;
* a child type named `FromText`, whose step would be the path class's own `from_text`;
* two node types whose derived names are one (`New` and `Patch` beside `Patch` can give two
  `NewPatch`);
* a node type whose class would hide a name of the language or of the runtime that the code uses
  (`String` in Rust and Java, `Record` in TypeScript, `None` in Python).

Each is refused only for a language whose code would not work. In Python a class named `Any`, `Set`,
`Ref` or `Decimal` loads but does not pass `mypy --strict`; it is generated as before.
`oliviadb schema check` warns of a field named like the list of a child type and of the two child
types above.

**Names and text.** Enum values, labels and names of any characters are written in the language's own
escape form in literals and comments, and a field named in non-ASCII letters only (`é`) has that
identifier. Refused, with the schema line: an aggregate or child type name with other characters than
letters, digits and `_` (TypeScript and Java also take `$`); for Java, TypeScript and Rust a field or key
part with no letter or digit; for TypeScript a schema or profile name with a backslash.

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
  `as_of` you give yourself is never dropped; the Java client does this already).
  **What was read says so**: a page has `one_state` (`oneState` in TypeScript and Java), false once a page was
  read without the version of the first, and the finished iteration has the same property (Python and TypeScript:
  the object `list_all`/`listAll`/`pages` return; Rust: `ListIter::one_state()`; Java: `list(..).walk().oneState()`).
  **To demand one state** pass `snapshot="required"` (Python), `snapshot: "required"` (TypeScript),
  `.snapshot(Snapshot::Required)` (Rust) or `.snapshot(Snapshot.REQUIRED)` (Java) to a listing, an iteration,
  `count`, `sum`, `min`, `max` or `group_by`: such a profile is then refused with the server's 403 as soon as a
  second page is needed, instead of being read as the data change (OliviaDB/oliviadb#324). A total returns a plain
  value and no sign, so give the option wherever a total over several pages must be right. To
  ask for the changing data from the start and save the refused request, pass `snapshot: false` (`snapshot=False`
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
  message. Generated API 2 (`--api 2`) Java and TypeScript code check the installed library when
  loaded too, failing with one message that names both versions and the command to update or
  regenerate instead of a raw `NoSuchMethodError`, `NoClassDefFoundError` or ESM `SyntaxError` (the
  TypeScript check does no file access and works in both CommonJS and ES modules, and the Java check
  uses direct class literals without `Class.forName` reflection).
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
* **Twins.** A node of a child without a unique key keeps one identity, whatever is inserted or deleted beside it: `twin_id()` of a node read or of the insert's answer (Java `twinId()`, TypeScript `Note.twinId(x)`). The path step takes it (`customer.note(&id)`), and so does an insert's position (Rust `Position::before_twin(&id)`, Java `Position.before(id)`, Python `("before", id)`, TypeScript `{ before: id }`).
* **Absent or present in a condition.** A `check` and a listing's `where` can ask that an optional field has no value or has one: Rust `w.phone_is_none()` / `w.phone_is_some()`, Java `w.phoneIsNull()` / `w.phoneIsNotNull()`, TypeScript `{ phone: null }` / `{ phone: { ne: null } }`, Python `{"phone": None}` / `{"phone": PRESENT}` (`from oliviadb.dsl import PRESENT`). A required field has neither.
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
  answers 412 and the transaction runs again, at most three times. Before the k-th further run the
  SDK waits a random time of 1 ms to min(20 * 2^(k-1), 200) ms, so that writers of one record do
  not push each other out. In Python, `with db.txn()` runs once; `db.run_txn(f)` retries.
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
  only on a 412 for a version the run read itself, never on a failed check.
* **Paths and limits.** A model read from the server carries its `path`, and `node()`
  (`Account.node(m)` in TypeScript) gives the typed path of that node, so a child read in a
  tree can be updated or deleted without rebuilding its key. `node()` refuses a model whose `path` is not the one that very model was read with, at every level of the path and for every type, so a model built by the program or carrying another record's path is not written to that record ([Upgrading to 0.7.0](upgrade-0.7.md)). In Python `dataclasses.replace` of other fields keeps the path the model was read with; in Java and TypeScript only the decoded object is accepted (a copy is refused); in Rust `..model` copies work, and a refused handle returns `Error::Config` from every request (`try_node()` says it at once). Read the node again, or name it by its key or its parent's handle. A unique `lookup` gives the hit
  (`path`, `record`, `root`), as a `lookup` on an index that is not unique does. A listing
  without `limit` asks for the profile's `list ... limit N`; a `limit` above it is refused by the
  client before anything is sent (`Error::Config` in Rust, `RequestRefusedError` in TypeScript
  and Python).
* **Transaction functions may run again.** `txn`, `run_txn` and their async forms run the
  function again after a 412 for a version the run read itself (`t.read`, `t.update_checked`, or
  `t.get` with the version given to `unchanged_since`), so side effects (mail,
  files, metrics) belong after the call returns. A stale version the caller gave, or one read
  outside `t`, is refused at once and the function is not run again (changed in 0.7,
  [Upgrading](upgrade-0.7.md)). The run's number is `t.attempt` (`attempt()` in
  Rust and Java, `Txn.attempt` in Python, `t.attempt` in TypeScript), and the number of reruns is
  a setting of the call (`txn_with(retries, f)`, `txnValue(f, retries)`, `retries=`,
  `{ retries }`; `0`: one run). `t.get` is a plain read of the newest version, not part of the
  transaction: only `unchanged_since` or `update_checked` make the commit depend on it. In API 2 the unchecked read is
  `t.peek`. The
  `with db.txn()` form of Python runs its block once and never retries.
* **Read inside the transaction (0.7).** `t.read(node)` is the unchecked read (`t.get`; API 2: `t.peek`) whose node is part of the
  transaction: the commit holds the condition that it is unchanged since the read, so another
  writer's change of that node refuses the commit and the function runs again (spec
  [`sdk-dsl.md`](spec/sdk-dsl.md) 3). What is under the node is not covered:
  [`unchanged_since_aggregate`](#guarding-the-children-too) covers it.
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
* **Watch** (`watch` grants): the changes under a path as a stream, the same over HTTP and the
  native protocol ([Change streams](#change-streams)); over HTTP `watch(path)` also gives one batch
  of changes after `from` (`now` by default, `start`, or a position a batch gave) with the position
  after them. Each change has its operation, path and the node before and after as models of the
  types under the watched path. A position as `from` is **exclusive**: the stream starts after the
  change at that position (a change's own `position` is where to resume after it), so a consumer that
  stores the position of the last change it handled and resumes from it sees each change once and
  never the last one again (spec `native-protocol.md` 4, "Starting a change stream"; test
  `from_a_position_starts_after_the_change_at_that_position`, `oliviadb-server/tests/native_credit.rs`).
* **Untyped access** stays for tools and dynamic paths: `get_untyped`, `list_untyped`
  (`getUntyped`, `listUntyped`) on a `Path`, with the fields as JSON. They are methods of API 1's `Db`
  ([API 1 and API 2](#api-1-and-api-2)).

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

### Tokens that expire { #tokens-that-expire }

A server with a `jwt` block takes OAuth access tokens, and these usually live minutes. The clients
take the token as a string:

* **An HTTP client with a token** keeps that string. Replace the client (and the `Db` over it)
  before the token expires; after that every call is refused with 401 `token expired`.
* **A reconnecting native client** takes a function that makes a connection, so the function can
  fetch a new token each time. The server ends the use of a connection when its token expires: the
  call that meets this is refused with 401 and was not run, and the next call connects with a new
  token. Make that call once more. In Java the same is `NativePool.of(supplier, n)`, in Rust
  `Native::reconnecting(f)`, in TypeScript `ReconnectingNativeClient`.

```python
from oliviadb import OliviaDbError
from oliviadb.native import NativeClient, ReconnectingNativeClient

def connect():
    # fetch_token(): your identity provider's grant, for example OAuth client credentials
    return NativeClient.connect_tls(HOST, PORT, "bearer", fetch_token(), ca_file="ca.pem")

client = ReconnectingNativeClient(connect)  # one per process; Db(client) lives across tokens

def call(f):
    try:
        return f()
    except OliviaDbError as e:
        if e.status != 401:
            raise
        return f()  # refused before anything was done, so safe for a write too

shelves = call(lambda: client.get("Shelf"))
```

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
| changes as a stream | `async for c in adb.watch_stream(path)` | `adb.changes(path, from)` | `for await (const c of db.changes(path))` | `publisher()` (not resumed) |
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

## Change streams

One stream, the same in the four libraries and on both transports (spec [`sdk-dsl.md`](spec/sdk-dsl.md) 8):

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| typed stream | `db.watch(..).from(p).stream()` | `db.watch(..).from(p).stream()` | `db.watchStream(paths, {from})` | `db.watch_stream(*paths, from_=p)` |
| version 2 handle | `db.changes(..).stream()` | `db.changes(..).stream()` | `await db.changes(paths, {from})` | `db.changes(*paths, from_=p)` |
| position | `position()` | `position()` | `position` | `position` |
| history gone | `Error::position_expired()` | `PositionExpiredException` | `PositionExpired` | `PositionExpired` |

The reader's pace is the only flow control: at most `buffer` changes (256 by default) are held that
have not been taken, and none is dropped. Over the native protocol this is credit on the stream;
over HTTP it is a paged pull of `GET /v1/changes`, for which the server holds nothing. The stream
resumes by itself from its position after `stream-paused` (nothing taken for `credit_timeout_ms`), a
lost connection and a busy or stopping server. A position older than the changes the server keeps is
410 `gone` with `reason` `position-expired`: read the data again and open a new stream. Against a
server older than 0.6 (no credit) a native stream holds a bounded queue and fails with
`change-buffer-full` when it is full. The raw streams of the protocol clients are credit-controlled
and not resumed.

`tools/compat_change_streams.py` reads 600 changes, with a pause, through the released 0.6.5 libraries
against a server of this release and through this release's libraries against a 0.6.5 server: every
reader gets all of them in order. It also runs a typed program of each released library, with the code
the 0.6.5 `codegen` wrote (insert, get, update, transaction, list, delete, watch), against both servers.

## Batch of changes and stream

In Java the batch of changes is over HTTP only (`BankHttpDb.watch(..).send()`), so it does not
compile over a native connection. Rust and TypeScript keep one `Db` over both transports: `watch`
over the native protocol fails with an error that names the stream. A split like Java's is not made
there because it changes the type of `Db`.

## Where a change stream starts

A change stream that a program opens waits for the server to say where it starts, so a write
made after the call returns is on the stream. From 0.6.0 the native protocol's HELLO offers
`change_started=1` and the server answers a `STARTED` frame (the HTTP event stream: a
`started` event; [network API](network-api.md)); the client returns after it and shows what
the server fixed:

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| typed stream | `db.watch(..).stream()`: `start_position()`, `start_confirmed()` | `watch(..).stream()`: `startPosition()`, `startConfirmed()` | `db.watchStarted(paths)`: `start`, `startConfirmed` | `db.watch_started(*paths)`: `start_position`, `start_confirmed` |
| untyped | `Native::changes`, `Client::change_stream_started` | `NativeClient.changes`, `OliviaDbClient.changeStream` | `NativeClient.changesStarted`, `OliviaDbClient.changeStream` | `NativeClient.changes`, `OliviaDbClient.change_stream` |

The typed stream over HTTP starts where the first `GET /v1/changes` answers, against every server.
Over the native protocol and the HTTP event stream, against a server older than 0.6 (or one that
sends no acknowledgement; the client waits 3 s for the event stream's `started`) the start is
unconfirmed: the position is empty (`None`, `null`),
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
| per value of fields (Java and TypeScript from 0.7.0) | `group_by(&[..])`, `group_sum(&[..], field)` | `groupBy(..)`, `groupSum(field, ..)` | `db.groupBy(listing, keys, { sum })` | `db.group_by(..)`, `sum=` |

**`from` is the low end, in either order.** `from` is the first key a listing can return in ascending
order, and the key where a descending listing stops ("the parts below which a descending listing stops": the
native protocol, `from` of a listing, and [queries](queries.md)). It does not say where a descending
listing starts: Java `from("k250").descending().limit(3)` lists the three highest keys of the listing, not
the three at `k250`. To start a descending listing at a key K, give `to(K)`.

A bulk load in Rust is `Db::insert_all(c, items)`: `insert_many` in chunks of 16 records, within what a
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

## Version 2 writes and reads { #version-2-writes-and-reads-rust-and-python }

These features need a server of 0.6.0 or later and a profile that grants them. Rust and Python have had
them since 0.6; a point that names Java or TypeScript, or says all four clients, holds there too
(from 0.7.0).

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
* **A typed path from its text (0.7).** A refusal gives paths as text (`existing` of a 409), and so does a
  lookup hit (`path`). `XPath.from_text(text)` (Rust, Python) and `XPath.fromText(text)` (Java, TypeScript) of
  the generated code turn it into the typed path; text of another type is refused.
* **Keys on one-node writes (0.7).** An insert, put, update or delete of one node takes a key too:
  Python `db.delete(p, idempotency_key="del-42")`, TypeScript `db.delete(p, { idempotencyKey: "del-42" })`,
  Java `db.idempotent("del-42").delete(p)`, Rust `db.delete(p).idempotency_key("del-42")`. The rules are
  those of a transaction: the profile must keep keys, a repeat answers the stored result with `replayed`
  true, and the client sends a write that got no answer again under its key. Over HTTP the key travels in
  the header `Idempotency-Key`, so it is printable ASCII there.
* **What became of a key (0.7).** `txn_result(key)` (TypeScript `txnResult`, Java `txnResult`) asks
  for the stored result of the request sent under the key, without sending it: the result of a
  committed one, nothing when none has committed, and 409 `in-progress` (retryable) while it runs.
  Use it after `OutcomeUnknown` when the body can no longer be built the same way. The server must
  be 0.7 (capability `txn.idempotency-lookup`): an older one is refused as not supported
  (`NotSupportedError`, `NotSupportedException`, `Error::NotSupported`). `replayed` can be true
  after one call of your code, when the client sent the keyed request again; the result is then
  that of your own write. The call is on the client and on the handles of API 1 and API 2.
* **Through the handle of API 2, in all four clients (from 0.7.0).**
  Reading as of a version or a moment: `getAsOf` (Java `V2Db`, TypeScript `Db2`), `get_as_of` (Rust, Python).
  A key made from the operation that owns it: `Idempotency.key(scope, value)` (Java), `idempotencyKey(scope, value)`
  (TypeScript), `IdempotencyKey::new(scope, value)` (Rust), `v2.idempotency_key(scope, value)` (Python); the
  clients write the same text for the same scope and value. A keyed request whose outcome is unknown (504
  `outcome-unknown`, or a lost connection) is sent again under its key, up to three more times; if those
  retries give up after subsequent refusals (such as `503`) or transport failures, the call still ends as
  outcome unknown with the last refusal in the error text. A refused
  condition can be compared with the one you gave: `failed(condition)` on the 412 error.
* **Reads beyond a node, from 0.7.0, in all four clients.** `get_many`/`getMany` (several nodes in one snapshot,
  each with its own refusal), `lookup` (every hit of an index's key; the key values are given as text and encoded
  by the client), `search` (ranked words over an aggregate) and `vector_search`/`vectorSearch` (nearest to a text,
  or to a vector in Rust, Java, TypeScript and Python). Each takes the generated read of the node it answers.
  The change stream is on this handle too: see "Watching in API 2" below.
* **An empty page is not the end.** With a filter `limit` is the most matches of a page, and the server examines at
  most 1000 nodes for one, so a page can hold fewer, even none, and still have a `next`: the listing ends when `next` is absent (`null`, `None`, `undefined`), not at the first empty
  page. `listAll`, `pages`, `iter` and `all` follow it for you.
* **`string(n chars)`.** A client checks such a limit in Unicode scalar values before it sends (Java and TypeScript
  count code points, not UTF-16 units), and `string(n)` in UTF-8 bytes.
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
  A server lists `txn.conditions`, `txn.returning` and `keys.auto` in `GET /v1/capabilities`.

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
text: each part percent-encoded once (`A-Z a-z 0-9 - . _ :` stay as they are, as the server writes
them), parts joined by `,` and levels by `/`, and a parser that refuses text that does not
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
  email: string(60)
  name: string(40)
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
oliviadb schema lock crm.olv   # the field numbers: commit crm.lock with the schema
oliviadb codegen crm.olv --lang java --profile app --api 2 --out v2 >/dev/null
# The find for the index, named after the node type and the field, returns a Find of the SDK.
grep -q 'public static Find<Customer> findCustomerByEmail(String email)' v2/com/oliviadb/gen/crm/app/v2/CrmAppV2.java
# Version 1 code has none.
oliviadb codegen crm.olv --lang java --profile app --out v1 >/dev/null
! grep -rq 'findCustomerByEmail' v1
```

In Python, `oliviadb.v2.Db(client)` (TypeScript: `Db2` of `@olivia-db/client/v2`, with generated `XKey.at(...)` for the keys) (an HTTP or a native client) sends a `Find` (`db.find(f)`, one page with
`next`) and every other version 2 request: `db.get(Account, CustomerKey(id="C1"), AccountKey(number="A1"))`,
`db.insert(draft, *keys)`, `db.update(patch, *keys, where=..., if_version=..., returning=Account)`,
`db.delete(*keys)` and `db.transaction(build, idempotency_key=...)`. A node is named by the generated keys of its
levels, root first (each generated key has `TPATH`, its node type). Every write is one operation of `POST /v1/txn`,
so conditions, `returning` and the idempotency key are the same alone and in a transaction; `returning=Account`
(a generated read class) gives the node back as that type, and in a transaction `t.update(...)` gives a handle
that `written.get(handle)` reads after the commit. Java (`V2Db`, generated keys implement `NodeKey`) and Rust (`oliviadb::v2::db::Db`, generated keys implement `NodeKey`)
have the same handle with `Guards` for the conditions. To send a find yourself, send `type_path`, `by` and `key` with the native client's `find` (or
`GET /v1/find/{type}?by=...&key=...`) and give the JSON answer to `answer`.

Each hit has the `path` of
the indexed node, the `path` of its `record`, and `root`: the root of the record as the profile's `get`
shows it, as the generated read type (`None`, `undefined` or `null` where the profile has no `get` of the
root). The node an index on a child type leads to is named by `path`; the answer does not carry its fields.
`next` of the answer is the `after` of the next page. A key part or field of another type, or a field the
profile does not show, gets no find: ask with the lookup of the index.

A generated patch has an `add` member for each integer or decimal field (`add_balance` in Python and Rust, `addBalance` in TypeScript and Java): the amount is added to the stored value by the server, so a balance changes with no read (an update may be only an add).

A generated `XCond` (`AccountCond`) is a condition on a node type for `where` and `after`: the fields the read shows, each a value or a comparison (`Cmp`: `eq`, `ne`, `gt`, `ge`, `lt`, `le`); the language's helper (`v2.cond`, `Condition.of`, `Condition::of`, or `toCond` in TypeScript) makes the `Condition`, with a name a refusal reports as `condition_name`.

`--api 2` with `--spring` is refused (version 2 code has no Spring repositories yet).

## Generated types in API 2: Read, Draft, Patch, Key

`oliviadb codegen --api 2` writes four kinds of type for a node type `Account`, each for one job, so none of them
has to carry what another needs:

| Type | For | Holds |
|---|---|---|
| `Account` (Read) | what a read returns | the `key` and the fields the profile shows (a masked field is `Masked`, a hidden one is absent) |
| `AccountDraft` | an insert | the fields the profile may set, with no key and no address |
| `AccountPatch` | an update | one cell per field the profile may change (`Set`, `Clear` or `Keep`), and `add` for numeric fields |
| `AccountKey` | naming a node | the key parts of one level; a node is named by the keys of its levels, root first |

Why they are separate: what a read shows depends on the profile (masked and hidden fields), what an insert may set
depends on the insert grant, and what an update may change on the update grant. A single class would have to make
every field optional or carry the union of the three. The address of a node is not a field of any of them: a
`path` in a model would be copied into an insert or an update and name the wrong node, which is why API 2 has no
`New`, `NewFields` or `newNode` and no `path` member. This is the shape Prisma gives (`Model`, `CreateInput`,
`UpdateInput`, `WhereUniqueInput`).

An application that wants **one class of its own per node type** (one `Account` used for reads, inserts and
updates) writes its class and lets the SDK map it: that is the code-first model, not generated code
(OliviaDB/oliviadb#626).

### Writes of API 2 through the handle

The handle of API 2 (`Db`, `V2Db`, `Db2`) sends every write as an operation of `POST /v1/txn`: `insert`, `update`,
`put` (update the node when it exists, insert it when not; the answer's `op` says which) and `delete`, each with
the conditions of `native-protocol.md` 4.11 and the optional `returning`. A type whose last key part is
`auto per_parent` is inserted with `insert_auto` (`insertAuto`): it takes the generated key's type (`AccountKey.TYPE`
in Java and Rust, `AccountKey` the class in Python, `AccountKey` the object in TypeScript) and the keys of the levels
above, and the server's answer names the new node's path. With a read class as `returning`, the typed read takes its
key from that path, so an auto-key insert answers the new node with its key. For which network API operations
each language's v2 handle exposes today, see [Network API by language](network-api-by-language.md).

**A write compiles only for what the profile grants** (`spec/sdk-dsl.md` 3; all four languages). The generated keys carry the grants: a Rust write takes the node's keys as a tuple,
root first, `db.delete((&customer, &account), &Guards::default())`, and the last key is the node written. Under a
profile without the grant the compiler says `the profile grants no delete of `AccountKey`'s node type`; without an
`insert` or `update` grant there is no `AccountDraft` or `AccountPatch` either. In TypeScript the levels `at()`
gives are branded, and `tsc` says `Property '[canDelete]' is missing in type 'AccountKeyAt'`. Keys kept in a variable are declared as a tuple,
`const keys = [CustomerKey.at(..), AccountKey.at(..)] as const`, so that the last key keeps its type.
In Python `mypy` says that the argument `AccountKey` is not the expected `*tuple[..., CanDelete]`. In Java the
keys of a write are given as `Keys.of(customer, account)` (`insert`, `put`, `update`, `delete`) and `javac` reports
that `AccountKey` does not fit `CanDelete`. Code of the whole schema
(`--admin`) has every grant. The server decides every write as before: the types only tell you earlier.

### What a write did, and the key of the node

In API 2 a result of a write, and a change record, say what happened to the node: `INSERTED`,
`UPDATED`, `DELETED`, `CHECKED`, `READ`, `MOVED` or `COPIED` (a change's replace is `UPDATED`; a
word of a newer server is kept as "other"). They also give the node's key as the generated key class,
with the part the server assigned. In a transaction, the step's number finds its result later.

| | Python | TypeScript | Java | Rust |
|---|---|---|---|---|
| What happened | `result.outcome()` | `result.outcome` | `result.outcome()` | `result.outcome()` |
| The node's key | `result.node_key(Note.Key)` | `written.nodeKey(step, NoteKey)`, `change.nodeKey(NoteKey)` | `result.nodeKey(Note.Key.TYPE, Note.Key::fromWire)` | `result.node_key(NoteKey::TYPE, NoteKey::from_wire)` |
| The last step's number | `txn.last_step()` | `txn.lastStep()` | `txn.lastStep()` | `txn.last_step()?` |

### Transactions that read in API 2

The transaction of the handle reads as well as writes. `run_txn` (TypeScript and Java `runTxn`) runs your
function, sends what it collected as one `POST /v1/txn`, and runs it again after a 412 for a version the run
read itself, at most three times; `transaction` runs it once. So the function must not do anything that cannot
be repeated; `t.attempt` says which run it is.

The read that the commit does not check is called `peek` here and `get` in the transaction of API 1. API 2's
transaction has no `get`: a program moved from API 1 does not compile (Python: `AttributeError`) until it says
which of `peek` and `read` it means.

| Inside the function | What it does |
|---|---|
| `peek` | reads a node with its version; the commit does not depend on it |
| `read` | the same, and the commit fails if the node changed since; what is under it is not covered |
| `unchanged_since` | the commit fails if the node changed since a version |
| `unchanged_since_aggregate` | the commit fails if the node or anything under it changed since a version |
| `update_checked` | gives the node to your function and writes the patch it returns, only if the node is unchanged |
| `check` | the commit fails when a field differs from a condition; not run again |
| `update_as`, then `insert_bound` | the new value of an added field is the key of a new node, without a read |

TypeScript and Java write these `unchangedSince`, `unchangedSinceAggregate`, `updateChecked`, `updateAs`,
`insertBound`. A version you
read before the function, or outside its transaction, is as stale in every run, so its refusal is returned at
once.

### Guarding the children too

`read` and `unchanged_since` guard one node. A decision taken from what is **under** it, such as "this customer has
fewer than five open orders", needs `unchanged_since_aggregate`: without it two transactions that each add an order
both commit, because neither changed the customer node. With it the second is refused (412), and the function runs
again when it read the version itself. The server refuses this guard under a profile with `rows` rules in the
aggregate and above 100,000 nodes.

=== "Rust"

    ```rust
    db.run_txn(|t| {
        let seen = t.peek(Customer::from_wire, &[&customer])?;
        t.unchanged_since_aggregate(&[&customer], seen.version)?;
        // read the orders, decide, insert
        Ok(())
    })?;
    ```

=== "Python"

    ```python
    def add_order(t):
        seen = t.peek(Customer, customer)
        t.unchanged_since_aggregate(customer, version=seen.version)
        # read the orders, decide, insert

    db.run_txn(add_order)
    ```

=== "TypeScript"

    ```typescript
    await db.runTxn(async (t) => {
      const seen = await t.peek(Customer, customer);
      t.unchangedSinceAggregate([customer], seen.version);
      // read the orders, decide, insert
    });
    ```

=== "Java"

    ```java
    db.runTxn(t -> {
        var seen = t.peek(Customer::fromWire, customer);
        t.unchangedSinceAggregate(seen.version(), customer);
        // read the orders, decide, insert
    });
    ```

### The version of a read in API 2

`get_versioned` (TypeScript and Java `getVersioned`) reads a node as `get` does and also gives the version of the
answer. Give it to `if_version` of a write: the write is refused (412) when the node changed since. The `version` of a
listing page and of a `get_many` answer can be given to `if_version` too.

=== "Rust"

    ```rust
    let read = db.get_versioned(Account::from_wire, &[&customer, &account])?;   // read.model, read.version
    let guard = Guards { if_version: Some(read.version), ..Default::default() };
    db.update(&patch, (&customer, &account), &guard)?;
    ```

=== "Python"

    ```python
    read = db.get_versioned(Account, customer, account)          # read.model, read.version
    db.update(patch, customer, account, if_version=read.version)
    ```

=== "TypeScript"

    ```typescript
    const read = await db.getVersioned(Account, ...keys);       // read.model, read.version
    await db.update(patch, AccountPatch, keys, { ifVersion: read.version });
    ```

=== "Java"

    ```java
    var read = db.getVersioned(Account::fromWire, customer, account);   // read.model(), read.version()
    db.update(patch, List.of(customer, account), Guards.none().ifVersion(read.version()));
    ```

### Totals of a listing in API 2

`count`, `sum`, `min`, `max`, `avg` and `group_by` take a listing of a type (roots or children; the listing of an index
has no totals). Fields are named by generated handles (`OrderFields.amount`), one for each field the read shows as it is
stored. `from`, `to`, `where` and `as_of` of the listing hold; a listing with `limit`, `after` or `descending` is
refused, because a total is of the whole listing.

=== "Rust"

    ```rust
    let orders = list_customer_orders(&customer);
    let n = db.count(&orders)?;
    let total = db.sum(&orders, OrderFields::amount())?;            // Option<Decimal>
    let average = db.avg(&orders, OrderFields::amount(), 2, Rounding::HalfEven)?;
    let per_month = db.group_by_sum(&orders, &[&month(OrderFields::placed())], OrderFields::amount())?;
    ```

=== "Python"

    ```python
    orders = list_customer_orders(customer)
    n = db.count(orders)
    total = db.sum(orders, OrderFields.amount)                      # Decimal | None
    average = db.avg(orders, OrderFields.amount, 2, "half-even")
    per_month = db.group_by(orders, v2.month(OrderFields.placed), sum=OrderFields.amount)
    ```

=== "TypeScript"

    ```typescript
    const orders = listCustomerOrders(customer);
    const n = await db.count(orders);                               // bigint
    const total = await db.sum(orders, OrderFields.amount);         // Decimal | undefined
    const average = await db.avg(orders, OrderFields.amount, 2, "half-even");
    const perMonth = await db.groupBy(orders, [month(OrderFields.placed)], { sum: OrderFields.amount });
    ```

=== "Java"

    ```java
    var orders = listCustomerOrders(customer);
    long n = db.count(orders);
    var total = db.sum(orders, OrderFields.amount());               // Optional<BigDecimal>
    var average = db.avg(orders, OrderFields.amount(), 2, RoundingMode.HALF_EVEN);
    var perMonth = db.groupBy(orders, List.of(GroupField.month(OrderFields.placed())), OrderFields.amount());
    ```

One server answer covers at most 1000 examined nodes, fewer where the grant has a smaller `limit`. A total over more is
folded from pages, one request each, all read at the version of the first: exact sums, and groups merged by their key.
A profile without `as_of allowed` cannot read later pages at that version, so such a total is refused with the server's
403; `.snapshot("any")` on the listing (Rust `Snapshot::Any`, Java `Snapshot.ANY`) reads it over the data as they change
instead, and the result may then match no state the data were in.

### A whole program in API 2

One program per language does what the sections above describe, on a small ledger: typed
writes, a transaction that reads and is sent once under an idempotency key, `txn_result`, a write
guarded by the version of a read, a page with its totals and the records it refers to, a node with
what is under it, and a watch.

<!-- test: api2/orders.olv -->
```text
schema ledger version 1

aggregate Customer {
  key id: string(12)
  name: string(40)
}

aggregate Account {
  key id: string(12)
  owner: ref Customer
  balance: decimal(18,2)

  child Txn [seq: int64 auto per_parent] unique {
    amount: decimal(18,2)
  }
}

profile app for service "app" {
  consistency strong, as_of allowed
  get    Customer/{id}
  get    Account/{id}/**
  list   Account limit 100
  list   Account/{id}/Txn
  insert Customer
  insert Account
  insert Account/{id}/Txn
  update Account/{id} fields(balance)
  idempotency keep 1d
  watch  Account/**
}
```

Generate with `oliviadb codegen orders.olv --lang LANG --profile app --api 2 --out DIR`
(`oliviadb schema lock orders.olv` first). Each program prints the same lines:

<!-- test: api2/main.out -->
```text
sent before: true | never sent: none
A1 70.00, A2 6.00
2 76.00
Grace Hopper
70.00 -30.00 true
txn 1 -30.00
```

=== "Rust"

    <!-- test: api2-rust/gen.sh -->
    ```sh
    oliviadb schema lock orders.olv
    oliviadb codegen orders.olv --lang rust --profile app --api 2 --out ledger >/dev/null
    ```

    <!-- test: api2-rust/main.rs -->
    ```rust
    use ledger_app_v2::*;
    use oliviadb::v2::db::{Db, Guards};
    use oliviadb::v2::{Change, Ref};

    fn main() -> Result<(), Box<dyn std::error::Error>> {
        let env = std::env::var;
        let db = Db::new(oliviadb::Client::builder([env("OLIVIADB_URL")?]).api_key(&env("OLIVIADB_KEY")?).ca_file(env("OLIVIADB_CA_FILE")?)?.build()?);
        let amount = |text: &str| text.parse::<Decimal>().unwrap();

        let c1 = CustomerKey { id: "C1".into() };
        db.insert(&CustomerDraft { name: "Grace Hopper".into() }, (&c1,))?;
        let a1 = AccountKey { id: "A1".into() };
        let a2 = AccountKey { id: "A2".into() };
        let owner = || Ref::<Customer>::to((&c1,)).expect("a key"); // a Ref<Customer> from a CustomerKey
        db.insert(&AccountDraft { owner: owner(), balance: amount("100.00") }, (&a1,))?;
        db.insert(&AccountDraft { owner: owner(), balance: amount("5.00") }, (&a2,))?;

        // A transaction that reads: run again if the account changed under it; sent once under the key.
        db.run_txn(|t| {
            t.idempotency_key("debit-1")?;
            let account = t.read(Account::from_wire, &[&a1])?.model;
            t.insert_auto(&TxnDraft { amount: amount("-30.00") }, &TxnKey::TYPE, &[&a1])?;
            let balance = account.balance.try_add(&amount("-30.00")).expect("in range");
            t.update(&AccountPatch { balance: Change::Set(balance), add_balance: None }, (&a1,), &Guards::default())
        })?;
        let never = db.txn_result("debit-2")?.map_or("none".to_string(), |w| format!("{w:?}"));
        println!("sent before: {} | never sent: {never}", db.txn_result("debit-1")?.is_some());

        // The version of a read guards a later write.
        let read = db.get_versioned(Account::from_wire, &[&a2])?;
        let add = AccountPatch { balance: Change::Keep, add_balance: Some(amount("1.00")) };
        db.update(&add, (&a2,), &Guards { if_version: Some(read.version), ..Default::default() })?;

        // One page, the totals, and the records the page refers to.
        let page = db.list(&list_accounts().limit(50))?;
        let lines: Vec<String> = page.items.iter().map(|a| format!("{} {}", a.key.id, a.balance)).collect();
        println!("{}", lines.join(", "));
        let total = db.sum(&list_accounts(), AccountFields::balance())?.expect("two accounts");
        println!("{} {total}", db.count(&list_accounts())?);
        let owners = db.include(&page, AccountInclude::owner())?;
        println!("{}", owners.get(&page.items[0].owner).expect("C1").name);

        // A node with what is under it, from one state.
        let tree = db.get_tree(AccountSubtree::from_wire, &[&a1], Some(20))?;
        println!("{} {} {}", tree.value.node.balance, tree.value.txns[0].amount, tree.complete());

        // Watch from the start of the change stream.
        let mut changes = db.changes(watch_accounts(None)).from("start").stream()?;
        while let Some(change) = changes.next() {
            if let Some(AccountChange::Txn(txn)) = change?.after {
                println!("txn {} {}", txn.key.seq, txn.amount);
                break;
            }
        }
        Ok(())
    }
    ```

=== "Java"

    <!-- test: api2-java/gen.sh -->
    ```sh
    oliviadb schema lock orders.olv
    oliviadb codegen orders.olv --lang java --profile app --api 2 --out src >/dev/null
    ```

    <!-- test: api2-java/Main.java -->
    ```java
    import static com.oliviadb.gen.ledger.app.v2.LedgerAppV2.*;

    import com.oliviadb.client.OliviaDbClient;
    import com.oliviadb.client.dsl.V2Db;
    import com.oliviadb.client.v2.Change;
    import com.oliviadb.client.v2.Guards;
    import com.oliviadb.client.v2.Keys;
    import com.oliviadb.client.v2.Ref;

    import java.math.BigDecimal;
    import java.net.URI;
    import java.util.List;
    import java.util.Optional;
    import java.util.stream.Collectors;

    public class Main {
        public static void main(String[] args) {
            var env = System.getenv();
            var db = new V2Db(OliviaDbClient.builder(URI.create(env.get("OLIVIADB_URL"))).apiKey(env.get("OLIVIADB_KEY")).build());

            var c1 = new CustomerKey("C1");
            db.insert(new CustomerDraft("Grace Hopper"), Keys.of(c1));
            var a1 = new AccountKey("A1");
            var a2 = new AccountKey("A2");
            db.insert(new AccountDraft(new Ref<>("C1"), new BigDecimal("100.00")), Keys.of(a1));
            db.insert(new AccountDraft(new Ref<>("C1"), new BigDecimal("5.00")), Keys.of(a2));

            // A transaction that reads: run again if the account changed under it; sent once under the key.
            db.runTxn(t -> {
                t.idempotencyKey("debit-1");
                var account = t.read(Account::fromWire, a1).model();
                var amount = new BigDecimal("-30.00");
                t.insertAuto(new TxnDraft(amount), TxnKey.TYPE, List.of(a1));
                var patch = AccountPatch.keepAll().withBalance(Change.set(account.balance().add(amount)));
                t.update(patch, Keys.of(a1), Guards.none());
            });
            System.out.println("sent before: " + db.txnResult("debit-1").isPresent()
                    + " | never sent: " + db.txnResult("debit-2").map(Object::toString).orElse("none"));

            // The version of a read guards a later write.
            var read = db.getVersioned(Account::fromWire, a2);
            var add = AccountPatch.keepAll().withAddBalance(Optional.of(new BigDecimal("1.00")));
            db.update(add, Keys.of(a2), Guards.none().ifVersion(read.version()));

            // One page, the totals, and the records the page refers to.
            var page = db.list(listAccounts().limit(50));
            System.out.println(page.items().stream().map(a -> a.key().id() + " " + a.balance()).collect(Collectors.joining(", ")));
            System.out.println(db.count(listAccounts()) + " " + db.sum(listAccounts(), AccountFields.balance()).orElseThrow());
            var owners = db.include(page, AccountInclude.OWNER);
            System.out.println(owners.get(page.items().get(0).owner()).orElseThrow().name());

            // A node with what is under it, from one state.
            var tree = db.getTree(AccountSubtree::fromWire, 20, a1);
            System.out.println(tree.value().node().balance() + " " + tree.value().txns().get(0).amount() + " " + tree.complete());

            // Watch from the start of the change stream.
            try (var changes = db.changes(watchAccounts()).from("start").stream()) {
                for (var change : changes) {
                    if (change.after() instanceof AccountChange.OfTxn txn) {
                        System.out.println("txn " + txn.node().key().seq() + " " + txn.node().amount());
                        break;
                    }
                }
            }
        }
    }
    ```

    <!-- test: api2-java/run.sh -->
    ```sh
    keytool -importcert -noprompt -alias oliviadb -file server.pem -keystore oliviadb.jks -storepass changeit
    java -Djavax.net.ssl.trustStore=oliviadb.jks -Djavax.net.ssl.trustStorePassword=changeit -cp "classes:$CLASSPATH" Main
    ```

=== "TypeScript / JavaScript"

    <!-- test: api2-js/gen.sh -->
    ```sh
    oliviadb schema lock orders.olv
    oliviadb codegen orders.olv --lang ts --profile app --api 2 --out . >/dev/null
    ```

    <!-- test: api2-js/main.ts -->
    ```typescript
    import { OliviaDbClient } from "@olivia-db/client";
    import { Change, Db2, Decimal, Ref, type Txn2 } from "@olivia-db/client/v2";
    import {
      Account, AccountDraft, AccountFields, AccountInclude, AccountKey, AccountPatch, AccountSubtree,
      type Customer, CustomerDraft, CustomerKey, TxnDraft, TxnKey, listAccounts, watchAccounts,
    } from "./ledger_app_v2.ts";

    const db = new Db2(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: process.env.OLIVIADB_KEY! }));
    const amount = (text: string) => Decimal.parse(text);

    const c1 = CustomerKey.at({ id: "C1" });
    await db.insert({ name: "Grace Hopper" }, CustomerDraft.toFields, [c1]);
    const a1 = AccountKey.at({ id: "A1" });
    const a2 = AccountKey.at({ id: "A2" });
    await db.insert({ owner: new Ref<Customer>("C1"), balance: amount("100.00") }, AccountDraft.toFields, [a1]);
    await db.insert({ owner: new Ref<Customer>("C1"), balance: amount("5.00") }, AccountDraft.toFields, [a2]);

    // A transaction that reads: run again if the account changed under it; sent once under the key.
    async function debit(t: Txn2): Promise<void> {
      const account = (await t.read(Account, a1)).model;
      t.insertAuto({ amount: amount("-30.00") }, TxnDraft.toFields, TxnKey, [a1]);
      t.update({ balance: Change.set(account.balance.add(amount("-30.00"))) }, AccountPatch, [a1]);
    }

    await db.runTxn(debit, { idempotencyKey: "debit-1" });
    const sent = (await db.txnResult("debit-1")) !== null;
    console.log(`sent before: ${sent} | never sent: ${(await db.txnResult("debit-2")) ?? "none"}`);

    // The version of a read guards a later write.
    const read = await db.getVersioned(Account, a2);
    await db.update({ addBalance: amount("1.00") }, AccountPatch, [a2], { ifVersion: read.version });

    // One page, the totals, and the records the page refers to.
    const page = await db.list(listAccounts().limit(50));
    console.log(page.items.map((a) => `${a.key.id} ${a.balance}`).join(", "));
    console.log(String(await db.count(listAccounts())), String(await db.sum(listAccounts(), AccountFields.balance)));
    const owners = await db.include(page, AccountInclude.owner);
    console.log(owners.get(page.items[0]!.owner)?.name);

    // A node with what is under it, from one state.
    const tree = await db.getTree(AccountSubtree, [a1], { each: 20 });
    console.log(String(tree.value.node.balance), String(tree.value.txns[0]!.amount), tree.complete);

    // Watch from the start of the change stream.
    for await (const change of await db.changes(watchAccounts(), { from: "start" })) {
      if (change.after?.type === "Txn") {
        console.log("txn", String(change.after.node.key.seq), String(change.after.node.amount));
        break;
      }
    }
    ```

=== "Python"

    <!-- test: api2-python/gen.sh -->
    ```sh
    oliviadb schema lock orders.olv
    oliviadb codegen orders.olv --lang python --profile app --api 2 --out . >/dev/null
    ```

    <!-- test: api2-python/main.py -->
    ```python
    import os
    from decimal import Decimal

    from ledger_app_v2 import (
        Account, AccountDraft, AccountFields, AccountInclude, AccountKey, AccountPatch, AccountSubtree, Customer,
        CustomerDraft, CustomerKey, Txn, TxnDraft, TxnKey, list_accounts, watch_accounts,
    )
    from oliviadb import OliviaDbClient, v2

    env = os.environ
    db = v2.Db(OliviaDbClient(env["OLIVIADB_URL"], api_key=env["OLIVIADB_KEY"]))

    c1 = CustomerKey(id="C1")
    db.insert(CustomerDraft(name="Grace Hopper"), c1)
    a1, a2 = AccountKey(id="A1"), AccountKey(id="A2")
    db.insert(AccountDraft(owner=v2.Ref("C1"), balance=Decimal("100.00")), a1)
    db.insert(AccountDraft(owner=v2.Ref("C1"), balance=Decimal("5.00")), a2)


    # A transaction that reads: run again if the account changed under it; sent once under the key.
    def debit(t: v2.Txn) -> None:
        account = t.read(Account, a1).model
        amount = Decimal("-30.00")
        t.insert_auto(TxnDraft(amount=amount), TxnKey, a1)
        t.update(AccountPatch(balance=v2.Set(account.balance + amount)), a1)


    db.run_txn(debit, idempotency_key="debit-1")
    print(f"sent before: {str(db.txn_result('debit-1') is not None).lower()} | never sent: {db.txn_result('debit-2') or 'none'}")

    # The version of a read guards a later write.
    read = db.get_versioned(Account, a2)
    db.update(AccountPatch(add_balance=Decimal("1.00")), a2, if_version=read.version)

    # One page, the totals, and the records the page refers to.
    page = db.list(list_accounts().limit(50))
    print(", ".join(f"{a.key.id} {a.balance}" for a in page.items))
    print(db.count(list_accounts()), db.sum(list_accounts(), AccountFields.balance))
    owners = db.include(page, AccountInclude.owner)
    print(owners.get(page.items[0].owner).name)

    # A node with what is under it, from one state.
    tree = db.get_tree(AccountSubtree, a1, each=20)
    print(tree.value.node.balance, tree.value.txns[0].amount, str(tree.complete).lower())

    # Watch from the start of the change stream.
    with db.changes(watch_accounts(), from_="start") as changes:
        for n, change in enumerate(changes):
            if isinstance(change.after, Txn):
                print("txn", change.after.key.seq, change.after.amount)
                break
    ```

### API 1 and API 2

New code uses [your classes as the model](sdk2/index.md) or `--api 2`. API 1 (`codegen` without
`--api 2`, and `Db` of the runtimes) is deprecated since 0.7.1 in Python, TypeScript and Rust and keeps
working through 0.7. In Java it is not: with Spring Data repositories, `AggregateTemplate` and
`@Transactional` use the generated `*Db` classes.

API 2 has chunked inserts (`insert_many`, `insertMany`), asynchronous handles (`AsyncV2Db`,
`oliviadb.v2.AsyncDb`, `oliviadb::v2::AsyncDb`; the TypeScript handle is asynchronous) and counts
(`count(listing)`). It has no typed form of an **untyped read or listing by path**. For that:

* Java, Python, TypeScript: the client's raw route, for example
  `client.request("GET", "/v1/aggregates/Customer/C1")` (Java passes a third argument, `null`).
* Rust: `get_untyped` and `list_untyped` of `dsl::Db`; allow the `deprecated` lint where you call them.

### Include: the records a page refers to

A page's `ref` fields hold references. `include` reads the records they name in one request for each 100
of them, instead of a `get` per item. The generator writes one include for every `ref` field a listing shows
whose target the profile may `get`; here `Account.owner` refers to a `Customer`:

=== "Rust"

    ```rust
    let page = db.list(&list_accounts().limit(50))?;
    let owners = db.include(&page, AccountInclude::owner())?;
    for account in &page.items {
        let owner = account.owner.as_ref().and_then(|r| owners.get(r)); // None: unset, or in owners.failed
    }
    ```

=== "Python"

    ```python
    page = db.list(list_accounts().limit(50))
    owners = db.include(page, AccountInclude.owner)
    for account in page.items:
        owner = owners.get(account.owner)    # None: unset, or in owners.failed
    ```

=== "TypeScript"

    ```typescript
    const page = await db.list(listAccounts().limit(50));
    const owners = await db.include(page, AccountInclude.owner);
    for (const account of page.items) {
      const owner = owners.get(account.owner); // undefined: unset, or in owners.failed
    }
    ```

=== "Java"

    ```java
    var page = db.list(listAccounts().limit(50));
    var owners = db.include(page, AccountInclude.OWNER);
    for (var account : page.items()) {
        var owner = owners.get(account.owner()); // empty: unset, or in owners.failed()
    }
    ```

`targets` holds the records by the reference's text, `failed` the error each unreadable target's own read
would raise (not found, forbidden). When the profile says `as_of allowed`, the targets are read at the page's
version and `one_state` is the page's; otherwise they are read as they are then and `one_state` is false.
There is no include for a reference by an index, a relative reference (`../`), a key part, a field of a
variant's case, or the hits of an index listing.

### Watching in API 2

For every `watch` grant the generator writes a function that names what to watch; `changes` of the handle
takes it. A key left out is any node of that level. A change's `before` and `after` are read types: one of
`AccountChange` for what is watched under an account. Start, position, resumption and the other rules are
those of the change stream (above).

=== "Rust"

    ```rust
    let mut changes = db.changes(watch_accounts(None)).from("start").stream()?;
    while let Some(change) = changes.next() {
        match change?.after {
            Some(AccountChange::Account(account)) => println!("account {}", account.key.id),
            Some(AccountChange::Txn(txn)) => println!("txn {}", txn.key.seq),
            None => {} // a delete
        }
    }
    ```

=== "Python"

    ```python
    with db.changes(watch_accounts(), from_="start") as changes:
        for change in changes:
            if isinstance(change.after, Account):
                print("account", change.after.key.id)
    ```

=== "TypeScript"

    ```typescript
    for await (const change of await db.changes(watchAccounts(), { from: "start" })) {
      if (change.after?.type === "Account") console.log("account", change.after.node.key.id);
    }
    ```

=== "Java"

    ```java
    try (var changes = db.changes(watchAccounts()).from("start").stream()) {
        for (var change : changes) {
            if (change.after() instanceof AccountChange.OfAccount account) {
                System.out.println("account " + account.node().key().id());
            }
        }
    }
    ```

### Listings of API 2

API 2 has one listing verb. The generator writes one function for each `list`, `range` and `lookup` grant (a
lookup of an index that is not unique), and the function gives a `Listing`; the handle reads it. For a grant
`list Customer/{id}/Account`:

=== "Rust"

    ```rust
    let accounts = list_customer_accounts(&CustomerKey { id: "C1".into() }).limit(50);
    let page = db.list(&accounts)?;          // page.items, page.cursor, page.has_more(), page.one_state
    let next = db.next(&page)?;              // None after the last page
    for account in db.all(&accounts) {
        let account = account?;
    }
    ```

=== "Python"

    ```python
    accounts = list_customer_accounts(CustomerKey(id="C1")).limit(50)
    page = db.list(accounts)                 # page.items, page.cursor, page.has_more, page.one_state
    following = db.next(page)                # None after the last page
    for account in db.all(accounts):
        ...
    ```

=== "TypeScript"

    ```typescript
    const accounts = listCustomerAccounts({ id: "C1" }).limit(50);
    const page = await db.list(accounts);    // page.items, page.cursor, page.hasMore, page.oneState
    const following = await db.next(page);   // undefined after the last page
    for await (const account of db.all(accounts)) {
    }
    ```

=== "Java"

    ```java
    var accounts = listCustomerAccounts(new CustomerKey("C1")).limit(50);
    var page = db.list(accounts);            // page.items(), page.cursor(), page.hasMore(), page.oneState()
    var following = db.next(page);           // empty after the last page
    for (var account : db.all(accounts)) {
    }
    ```

The options are `from` and `to` (both inclusive, the leading parts of the key; Python `from_`), `after(cursor)`,
`limit(n)`, `descending()`, `where(..)`, `as_of` and `snapshot("required")`, spelled for each language (see
`spec/sdk-dsl.md` 3.2). A cursor is opaque text that belongs to its listing (path or index, `from`, `to`, order and
condition): store it and give it to `after`; another listing, and a text that was cut or changed,
refuse it before anything is sent. It carries a checksum and no signature, and it can be read. A
cursor that a 0.7.0 client gave out still goes on; a 0.7.0 client does not read a newer one. The totals of a listing are described above.

### A node with what is under it in API 2

A profile that grants `get Customer/{id}/**` gets a `CustomerSubtree` type: `node` and one list per child type.
`get_tree` reads it from one state; `each` keeps the first children of every listing, and `rest` turns what was
left out into an ordinary listing:

=== "Rust"

    ```rust
    let c1 = CustomerKey { id: "C1".into() };
    let tree = db.get_tree(CustomerSubtree::from_wire, &[&c1], Some(20))?;
    let first = &tree.value.orders;                          // tree.value.node, tree.version
    if let Some(more) = tree.rest(list_customer_orders(&c1)) {
        for order in db.all(&more) {
            let order = order?;
        }
    }
    ```

=== "Java"

    ```java
    var c1 = new CustomerKey("C1");
    var tree = db.getTree(CustomerSubtree::fromWire, 20, c1);
    var first = tree.value().orders();                       // tree.value().node(), tree.version()
    tree.rest(listCustomerOrders(c1)).ifPresent(more -> db.all(more).forEach(order -> {}));
    ```

=== "TypeScript"

    ```typescript
    const c1 = { id: "C1" };
    const tree = await db.getTree(CustomerSubtree, [CustomerKey.at(c1)], { each: 20 });
    const first = tree.value.orders;                         // tree.value.node, tree.version
    const more = tree.rest(listCustomerOrders(c1));
    if (more) {
      for await (const order of db.all(more)) {
      }
    }
    ```

=== "Python"

    ```python
    c1 = CustomerKey(id="C1")
    tree = db.get_tree(CustomerSubtree, c1, each=20)
    first = tree.value.orders                                # tree.value.node, tree.version
    more = tree.rest(list_customer_orders(c1))
    if more is not None:
        for order in db.all(more):
            pass
    ```

`tree.cuts` names every listing that was cut and `tree.complete` is true when none was. A read at a version or a
moment takes `as_of` (Rust `get_tree_as_of`, Java `getTreeAsOf`).

## Errors

A refusal is an error of the language's own kind, the same inside and outside a transaction. In
Rust it is `Error::Api`: `e.kind()` gives the `ErrorKind`, `e.refusal()` the `Refusal` with its
members. The other three have a class per answer; a subclass is also its parent's (a
`DuplicateKeyError` is a `ConflictError`). There is no Go client.

| answer | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| 404 no such node | `Refusal::NotFound` | `NotFoundException` | `NotFoundError` | `NotFoundError` |
| 409 the node exists | `Refusal::Exists` | `DuplicateKeyException` | `DuplicateKeyError` | `DuplicateKeyError` |
| 409 unique index | `Refusal::Unique` | `UniqueViolationException` | `UniqueViolationError` | `UniqueViolationError` |
| 409 a reference blocks the delete | `Refusal::Referenced` | `ReferencedException` | `ReferencedError` | `ReferencedError` |
| 409 idempotency key used for another request | `Refusal::IdempotencyConflict` | `IdempotencyConflictException` | `IdempotencyConflictError` | `IdempotencyConflictError` |
| 409 other | `ErrorKind::Conflict` | `ConflictException` | `ConflictError` | `ConflictError` |
| 412 a condition did not hold | `Refusal::Condition` | `ConditionFailedException` | `ConditionFailedError` | `ConditionFailedError` |
| 412 changed since the version read | `Refusal::Stale` | `StaleRecordException` | `StaleRecordError` | `StaleRecordError` |
| 412 a `check` did not hold | `Refusal::CheckFailed` | `PreconditionFailedException` | `PreconditionFailedError` | `PreconditionFailedError` |
| 412 the version asked for is not visible yet | `Refusal::NotYetVisible` | `NotYetVisibleException` | `NotYetVisibleError` | `NotYetVisibleError` |
| 410 older than the history kept | `Refusal::Gone` | `GoneException`, `PositionExpiredException` | `GoneError`, `PositionExpired` | `GoneError`, `PositionExpired` |
| 401 not authenticated | `ErrorKind::Unauthenticated` | `AuthenticationException` | `AuthenticationError` | `AuthenticationError` |
| 403 no grant | `Refusal::Forbidden` | `ForbiddenException` | `ForbiddenError` | `ForbiddenError` |
| 400, 422 not valid | `ErrorKind::InvalidRequest` | `InvalidRequestException` | `InvalidRequestError` | `InvalidRequestError` |
| 413 too large | `ErrorKind::TooLarge` | `TooLargeException` | `TooLargeError` | `TooLargeError` |
| 429 rate limit | `ErrorKind::Unavailable` | `RateLimitedException` (not an `UnavailableException`) | `RateLimitedError` (an `UnavailableError`) | `RateLimitedError` (an `UnavailableError`) |
| 503, or the request never left: not done | `ErrorKind::Unavailable`, `Error::Connect` | `UnavailableException` | `UnavailableError` | `UnavailableError` |
| 504, or the connection lost after a write was sent | `ErrorKind::OutcomeUnknown`, `Error::Io` | `OutcomeUnknownException` | `OutcomeUnknownError` | `OutcomeUnknownError` |

The members come typed, each empty when the answer has none: the index, the node that holds the
key (`existing`), the grant, the limit, the field, the operation's place in the transaction
(`op_index`, `opIndex`), the node written (`path`), the condition's name and the server's `reason`.
A 409 lists every `exists` and unique-index conflict of the transaction, at most 32 (`conflicts`).
In a Spring application the Java starter turns them into Spring's `DataAccessException`s
([the table](spring.md#transactions)).

Errors the SDK raises itself:

| | Rust | Java | TypeScript | Python |
|---|---|---|---|---|
| a field's type conflicts with the generated code | `Error::SchemaMismatch` | `SchemaMismatchException` | `SchemaMismatchError` | `SchemaMismatchError` |
| the answer lacks a field the model requires (code generated without the caller's profile) | `Error::Decode` | `DecodeException` | `DecodeError` | `DecodeError` |

A request on a client that was closed for good is `ConnectionClosedException` (Java) or
`ConnectionClosedError` (TypeScript, Python), a kind of unavailable that is not retryable: a
retry loop stops, and the program makes a new client.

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
(bytes, not characters: `é` is two), `string(20 chars)` at most 20 characters (Unicode scalar values), `decimal(18,2)` at most 18 digits and 2 fraction digits,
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
