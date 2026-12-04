<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Typed clients

!!! info "Coming in the next release"
    Typed models and queries in all four languages are designed (`sdk-dsl.md` of the
    [specification](https://github.com/OliviaDB/oliviadb-spec), on its `sdk-dsl` branch until
    it is released) and being implemented. What exists today is below under "Today".

## Today: a generated client per profile

`oliviadb schema client FILE --lang rust|ts --profile NAME --out DIR` writes a client of one
access profile: one method per grant (Rust `get_customer_tree(id)`, TypeScript `getCustomerTree(id)`, `update_customer_account(id, n,
patch)`, ...), one type per node type with exactly the fields that profile shows (masked
fields as strings, fields some grant hides as optional). A call the profile does not grant
has no method, so it does not compile. Rust: a crate on the `oliviadb` crate; TypeScript:
one module on `fetch`, without dependencies.

```sh
oliviadb schema client bank.olv --lang ts --profile app --out bank-client-ts
oliviadb schema client bank.olv --lang rust --profile app --out bank-client-rs
```

(Run in CI on the [Get started schema](schemas.md); naming and typing rules:
[generated clients](network-api.md#generated-clients).)

## Next: typed models and queries

The same idea, in Rust, Java, TypeScript and Python, with one shape across the four:

```sh
oliviadb codegen --lang rust|java|ts|python [--profile NAME] schema.olv
```

* **Models** per node type (`Customer`, `Account`, `Entry`) with the schema's types (exact
  decimals, dates, timestamps, enums, references), keys (`Customer.key("42")`), paths
  (`Customer.key("42").account("1001")`), collections (`.accounts()`), patches (fields to set,
  numbers to add) and new-node types.
* **Operations** take typed paths, never strings: `db.get(path)` with `.tree()` and
  `.as_of(v)`, `db.list(collection)` with `after`, `to`, `prefix`, `limit`, `db.lookup(index
  key)`, `db.search`, `db.insert`, `db.update(path, patch)`, `db.delete`, and `db.txn(...)`
  with `update_checked` (read, change, write back unchanged-since, retried on 412).
* **With `--profile`** the profile is the contract: an operation or patch field it does not
  grant does not compile (Python: checked by mypy). Without it, the whole schema.
* **Zero-copy underneath**: on the native protocol the models are decoded from rows field by
  field; over HTTP from JSON. A node written with a layout the generated code does not know
  fails with `SchemaMismatch`, never decoded by guess.
* **Untyped access** stays, for tools and dynamic schemas: `get_untyped(Path.root("Customer").key("42"))`.

In TypeScript, for instance:

```ts
const c = await db.get(Customer.key("42"), { tree: true });
for (const a of c.accounts ?? []) console.log(a.number, a.balance.toString());
```
