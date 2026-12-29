<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: from the generated client to your own classes

The model is for applications that own their data. The generated client (`oliviadb codegen`, both
`--api` versions) keeps working, on the same server and the same `OliviaDbClient`; API 1 is marked
deprecated in 0.7.1 and nothing is removed. Move one aggregate at a time.

## Steps

1. Write the annotated classes of one aggregate, with the **same names, keys, field numbers and
   types** as the deployed schema. `EntityDb.open` tells you where they differ. Declare only what you
   use.
2. Do not deploy a schema emitted from a partial model: the schema file stays the source until the
   classes say everything it says.
3. Replace the calls, a use case at a time.

| Generated client | Model |
|---|---|
| `db.get(Customer.key("c1")).send()` | `repo.get(db.ref(Customer.class, "c1"))` |
| a tree read | `repo.get(address, Customer_.ORDERS)` |
| `db.insert(Customer.all(), new Customer.New(..))` | `db.insert(new Customer(..))` |
| an insert under a parent | `db.insertUnder(address, new Order(..))` |
| an update that adds to a field | `tx.increment(address, Customer_.OWED, x)` |
| read, change, write back | `Customer c = repo.get(..)`, change it, `db.save(c)` |
| a transaction | `db.runTxn(..)`, [read first](transactions.md) |
| `db.list(..)` | `repo.list(parent)` |
| a lookup by index | `repo.findBy(Customer_.EMAIL, x)` |

Counts, sums, search, change streams and agent memory stay on the generated client or the client's
own methods, beside the model, on the same connection ([typed clients](../../typed-clients.md),
[queries](../../queries.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, move <use case> from our generated OliviaDB client to annotated
    model classes. Keep the schema as it is, declare only what this use case needs, run the existing tests
    before and after, and show me both results.
    ```
