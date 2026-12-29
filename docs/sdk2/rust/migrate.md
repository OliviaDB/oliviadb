<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: from the generated client to your own structs

The model is for applications that own their data. The generated client (`oliviadb codegen`, both
`--api` versions) keeps working, on the same server and the same `Client`; API 1 is marked deprecated
in 0.7.1 and nothing is removed. Move one aggregate at a time.

## Steps

1. Write the structs of one aggregate, with the **same names, keys and types** as the deployed schema.
   `EntityDb::open` tells you where they differ. Declare only what you use.
2. Do not deploy a schema emitted from a partial model: the schema file stays the source until the
   structs say everything it says.
3. Replace the calls, a use case at a time.

| Generated client | Model |
|---|---|
| `db.get(Customer::key("c1")).send()` | `db.repository::<Customer>().get(&at)` |
| `db.get(..).tree()` | `get_with(&at, &[Customer::ORDERS])` |
| `db.insert(Customer::all(), NewCustomer { .. })` | `db.insert(&Customer { .. })` |
| an insert under a parent | `db.insert_under(&parent, &Order { .. })` |
| an update that adds to a field | `tx.increment(&at, Customer::OWED, x)` |
| `t.update_checked(key, \|c\| ..)` | `let mut c = tx.get(&at)?;` change it, `tx.save(&c)?` |
| `db.txn(\|t\| ..)` | `db.run_txn(\|tx\| ..)`, [read first](transactions.md) |
| `db.list(..)` | `list_of(&parent)` |
| `db.lookup(Index::..)` | `find_by(Customer::EMAIL, x)` |

Counts, sums, search, change streams and agent memory stay on the generated client or the client's own
methods, beside the model ([typed clients](../../typed-clients.md), [queries](../../queries.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, move <use case> from our generated OliviaDB client to model structs.
    Keep the schema as it is, declare only what this use case needs, run the existing tests before and
    after, and show me both results.
    ```
