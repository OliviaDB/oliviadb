<!-- SPDX-License-Identifier: Apache-2.0 -->
# Code-first schemas

!!! tip "New in 0.7.1"
    This page describes schemas written from classes. To read and write objects of those classes too, without generated code, see [your classes are the model](sdk2/index.md).

What it does: you describe your records as classes in your own language, mark the keys, fields and
children, and the client writes the [`.olv` schema](schema-language.md) from them, the way
Hibernate's `ddl-auto` writes tables. The `.olv` file stays the source of truth: it is what you
check, plan, review and deploy, and `oliviadb codegen` turns it back into classes. The four
languages emit the same text for the same model, with one difference in enums (below).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/code-first.svg"

<figcaption>Classes are emitted as one .olv file; production deploys the planned file, a development server may deploy compatible changes itself</figcaption>
</figure>

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, describe our Customer, Account and Txn records as classes in
    this project with the OliviaDB code-first annotations, emit schema/bank.olv, run
    oliviadb schema check and oliviadb schema plan against the deployed schema, and tell me which
    changes are breaking. Do not switch on the development auto-deploy.
    ```

## The basics

A code-first schema has four parts, whatever the language:

1. **A class per record type.** The root of an aggregate is marked as an aggregate, every other
   type as a child of the class that encloses it.
2. **Key parts and fields.** A key part is marked as a key; a field has its name and
   type; its [number](schemas.md#field-numbers) is kept in the lock file.
3. **Indexes and profiles**, where you want them in code (both are optional; you may keep
   profiles in a `.olv` file of their own).
4. **An emit step** that writes the text: a method, a command, or a build goal.

Nothing is guessed that the schema language needs spelled out. The size of a text (`string(80)`),
a decimal's precision and scale (`decimal(18,2)`) and `bytes(16)` are written
by you. Type inference is per language: Java infers `boolean`, fixed-width integers, `double`,
`LocalDate` (`date`) and `Instant` (`timestamp`; `OffsetDateTime` and `LocalDateTime` need an
explicit `type`); Rust infers `bool`, integer types and `f64` (dates and timestamps need an
explicit `ty`); Python infers `bool`, `int` (`int64`, including on keys unless `type` is given),
`float` (`float64`), `datetime.date` (`date`), `datetime.datetime` (`timestamp`) and bare `str`
(`text`, not `string(n)`). TypeScript always takes an explicit type builder (`t.*`).

This is the schema every example below describes (the file is checked by the documentation's
tests):

<!-- test: schema-code-first/01-bank.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  name: string(80) pii(name) "Full name"
  email: string(120)
  joined: date
  child Account [number: string(20)] unique {
    currency: string(3)
    balance: decimal(18,2)
    status: enum { open = "O", closed = "C" }
    child Txn [posted: timestamp desc, seq: int32] duplicate {
      amount: decimal(18,2)
    }
  }
  child Note ordered {
    text: text
  }
}

index customer_by_email on Customer(email) unique

profile app for service "bank-app" {
  consistency strong
  txn scope cross max 4 records
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
  lookup customer_by_email -> Customer
}
```

The text is in the layout of `oliviadb schema fmt`, so a regenerated file differs from the
committed one only where the model changed. **Twins** (several children of one parent with the
same key) are a keyed child that is not `unique`; `duplicate` says so.

## In your language

Each language has the same four marks. The models below produce exactly the file above; each
client's tests compare the emitted text with it, check it with `oliviadb schema check`, run
`oliviadb codegen` on it and compare the classes it generates with the classes you wrote.

=== "Java"

    Annotations in `com.oliviadb.client.schema` (client `oliviadb-client`, since 0.5.0). Records or
    classes; the order of the components is the order in the file.

    ```java
    @Aggregate
    @Index(name = "customer_by_email", fields = "email", unique = true)
    record Customer(
        @Key(type = "string(12)") String id,
        @Field(type = "string(80)", pii = true, piiClass = "name", label = "Full name") String name,
        @Field(type = "string(120)") String email,
        @Field LocalDate joined) {}

    @Child(parent = Customer.class, unique = true)
    record Account(@Key(type = "string(20)") String number, /* ... */) {}

    String olv = SchemaEmitter.emit("bank", 1, Customer.class, Account.class, Txn.class, Note.class);
    ```

=== "Rust"

    `#[derive(oliviadb::Node)]` with `#[olv(...)]` attributes (crate `oliviadb`, feature `derive`,
    on by default); a `Schema` builder lists the types.

    ```rust
    #[derive(oliviadb::Node)]
    #[olv(aggregate)]
    struct Customer {
        #[olv(key, ty = "string(12)")]
        id: String,
        #[olv(field, ty = "string(80)", pii = "name", label = "Full name")]
        name: String,
        // ...
    }

    #[derive(oliviadb::Node)]
    #[olv(child, parent = Customer, unique)]
    struct Account { /* ... */ }

    let text = Schema::new("bank", 1).node::<Customer>().node::<Account>().olv()?;
    ```

=== "TypeScript"

    A schema builder (`@olivia-db/client/schema`): decorators are not used, so the file runs as it
    is on Node.js 22.18 or later.

    ```ts
    import { aggregate, child, f, k, schema, t } from "@olivia-db/client/schema";

    const Account = child("Account", {
      key: [k("number", t.string(20))], unique: true,
      fields: { currency: f(t.string(3)), balance: f(t.decimal(18, 2)) },
    });
    const Customer = aggregate("Customer", {
      key: [k("id", t.string(12))],
      fields: { name: f(t.string(80), { pii: "name", label: "Full name" }) },
      children: [Account],
    });
    export default schema("bank", 1, { aggregates: [Customer] });
    ```

=== "Python"

    Dataclasses with metadata (`oliviadb.schema`, client `oliviadb`, since 0.5.0).

    ```python
    from dataclasses import dataclass
    from oliviadb import schema as olv

    @olv.aggregate()
    @dataclass
    class Customer:
        id: str = olv.key("string(12)")
        name: str = olv.field("string(80)", pii="name", label="Full name")

    @olv.child(Customer, unique=True)
    @dataclass
    class Account:
        number: str = olv.key("string(20)")

    SCHEMA = olv.Schema("bank", 1, Customer, Account)
    ```

| Mark | Java | Rust | TypeScript | Python |
|---|---|---|---|---|
| aggregate | `@Aggregate` | `#[olv(aggregate)]` | `aggregate(name, {...})` | `@olv.aggregate()` |
| child, twins | `@Child(parent=..., unique / duplicate / ordered)` | `#[olv(child, parent = T, unique)]` | `child(name, {unique, duplicate, ordered})` | `@olv.child(Parent, unique=True)` |
| key part | `@Key(type, desc)` | `#[olv(key, ty, desc)]` | `k(name, type, {desc})` | `olv.key(type, desc=)` |
| field | `@Field(type, pii, label, description, optional)` | `#[olv(field, ty, pii, label, optional)]` | `f(type, {pii, label, optional})` | `olv.field(type, pii=, label=, optional=)` |
| renamed field | `@Field(renamedFrom = "old")` | `#[olv(field, renamed_from = "old")]` | `{renamedFrom: "old"}` | `renamed_from="old"` |
| index | `@Index(name, fields, unique, async)` | `Index::new::<T>(name, &[..])` | `{name, on, fields}` | `olv.Index(name, cls, [..])` |
| profile | `@Profile(name, service, settings, grants)` | `Profile::new(name).line(..)` | `{name, service, grants}` | `olv.Profile(name, grants=[..])` |

**Field numbers** are not written in the classes. The emitted `.olv` has none either; `oliviadb
schema lock schema.olv` keeps them in `schema.lock`, which you commit with the emitted file
([field numbers](schemas.md#field-numbers)). Classes that do write a number (`number = 1`,
`field = 1`, `f(1, ...)`) work as before. A removed field of a type that also gains one is named
on the type (`removed`).

## Emit it, plan it

Each language has a command that writes the file and can show the plan against the deployed
schema; the plan is `oliviadb schema plan`, so it needs the `oliviadb` command on the path
(or `OLIVIADB_CLI`).

| Language | Emit | Emit and plan |
|---|---|---|
| Java (Maven) | `mvn oliviadb:schema -Doliviadb.schemaName=bank -Doliviadb.schemaVersion=1` (the goal `schema` of `oliviadb-maven-plugin`; `classes` in its configuration) | add `-Doliviadb.deployed=schema/deployed.olv`; a breaking change fails the build |
| Rust (cargo) | a small binary calling `oliviadb::schema::cli::run(&schema, &args)`: `cargo run --bin olv -- emit --out schema.olv` | add `--plan schema/deployed.olv`; or `oliviadb::schema::build::emit` in a `build.rs` whose build-dependencies hold the crate with the types |
| TypeScript (npm) | `"schema": "oliviadb-schema schema.ts --out schema.olv"` in `package.json`, `npm run schema`; the project needs `"type": "module"` in its `package.json` (the client is an ES module package, as is the schema file) | add `--plan schema/deployed.olv` |
| Python | `python -m oliviadb.schema app.models --out schema.olv`, or the entry point `oliviadb-schema` | add `--plan schema/deployed.olv` |

The Java goal reads compiled classes: on a project that was not compiled it stops with a message
that names the class, and `mvn compile oliviadb:schema` works (inside a build the goal is bound
to `process-classes`, after compilation).

**Enums.** A Python enum has values, and the emitted type lists them (`open = "O"`). A
Java enum has only its constants, so a Java field of an enum type with no `type` in `@Field` is
emitted with each constant name as its stored text (`enum { open = "open", closed = "closed" }`).
To store other texts, as the example above does, give the type: `@Field(type = "enum { open = \"O\", closed = \"C\" }")`.

The exit code follows the CLI table: 0 accepted, 2 wrong usage, 3 a breaking change or invalid schema refused, 1 the tool failed. Keep
the deployed file under version control (it is what the next plan compares against) and raise
the schema's version with every change you deploy.

<!-- test: schema-code-first/02-two-key-lines.bad.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  key id: string(12)
  name: string(80)
}
```

A model that is not a schema is refused by `oliviadb schema check`, not by the emit step, with
the error naming the line and column:

<!-- test: schema-code-first/02-two-key-lines.bad.err -->
```text
a second key line (write the parts in one: key a: T, b: U)
```

## Deploy

**Production** goes through the steps you review: emit, `oliviadb schema check`,
`oliviadb schema plan NEW --against DEPLOYED`, then name the file in the server's configuration
and restart ([deploy a schema](schemas.md#check-it-and-deploy-it)). A server refuses to start
with a schema that cannot replace the deployed one.

**Development only: auto-deploy on startup.** A developer's loop may skip the review. Each
client has an explicit, off-by-default deploy that writes the emitted file to the file a
development server names as its `schema`, and only if the plan accepts the change:

| Language | Call | Switch |
|---|---|---|
| Java | `SchemaTools.deployDev(olv, target, cli)`; Maven: `-Doliviadb.devDeployTarget=... -Doliviadb.devAutoDeploy=true` | `OLIVIADB_DEV_AUTO_DEPLOY=1` (the Maven goal: the property) |
| Rust | `schema.deploy_dev(target)` | `OLIVIADB_DEV_AUTO_DEPLOY=1` |
| TypeScript | `deployDev(schema, target)` from `@olivia-db/client/schema/tools` | `OLIVIADB_DEV_AUTO_DEPLOY=1` |
| Python | `schema.deploy_dev(target)` | `OLIVIADB_DEV_AUTO_DEPLOY=1` |

Without the switch the call raises `DeployRefused` and writes nothing. With it, an incompatible
change (a key part whose type changes, a field number given to another type, a removed
aggregate) raises the same error with the plan's text and leaves the file as it was. The call
only prepares the file: restart the development server to serve it. Never set the switch in an
environment that has real data; the call is not a migration tool.

## Switches

| Switch | Does | Default |
|---|---|---|
| `OLIVIADB_CLI` | the `oliviadb` command the plan runs | `oliviadb` on the path |
| `OLIVIADB_DEV_AUTO_DEPLOY=1` | allows the development-only deploy | off |
| `-Doliviadb.skip=true` (Maven) | the goal does nothing | off |
| `--plan DEPLOYED` | plans the emitted file against a file or store | no plan |
| `--out FILE` | writes the file instead of printing it | prints |

## Limits

* The model describes aggregates, children, keys, fields, indexes and profiles. Variants,
  references written as statements, `listing index` and the options of
  [data protection](schema-language.md#data-protection-history-and-storage) other than `subject`
  and `history` are written in a `.olv` file; a model and a file are two files, not one merged.
* A field's type is never changed by the emit step: changing a model's field from `string(80)`
  to `string(120)` is a widening the plan accepts or refuses as the schema language does
  ([changing a schema](schema-language.md#changing-a-schema)).
* The check of the model happens in `oliviadb schema check`; the emit step reports only what it
  cannot write (a missing type, a child without its parent).

## Optional fields

A field that may have no value is declared `optional`, in every language: the option `optional`
of the mark (`@Field(optional = true)`, `#[olv(field = N, optional)]`, `f(N, type, { optional: true })`,
`olv.field(N, optional=True)`), or the language's own type for "maybe absent", from which the type
of the field is inferred where it can be: `java.util.Optional<T>` (also `OptionalInt`, `OptionalLong`,
`OptionalDouble`), `Option<T>`, `Optional[T]` and `T | None`. TypeScript has no inference and only
the option. The emitted text is `nick: string(20) optional`. A key part cannot be optional and is
refused. Without the declaration the field is emitted as required, and planning it against a schema
that says `optional` is refused as `optional -> required`.
