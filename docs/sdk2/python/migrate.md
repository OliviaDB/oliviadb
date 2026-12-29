<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: from the generated client to your own classes

The model is for applications that own their data. The generated client of 0.6 and later
(`oliviadb codegen`, both `--api` versions) keeps working, on the same server and the same
`OliviaDbClient`; API 1 is marked deprecated in 0.7.1 and nothing is removed. Move one aggregate at a
time.

## Steps

1. Write the classes of one aggregate with [the marks](model.md), with the **same names, keys and
   types** as the deployed schema. `EntityDb.open` tells you where they differ. Where the schema is
   owned by someone else, declare only the classes and fields you use.
2. Do not emit and deploy from a partial model: the schema file stays the source until the classes
   say everything it says.
3. Replace the calls, a use case at a time.

| Generated client | Model |
|---|---|
| `db.get(Customer.key("c1"))` | `repo.get(db.ref(Customer, "c1"))` |
| `db.get(.., tree=True)` | `repo.get(address, fetch=lambda c: [c.orders])` |
| `db.insert(Customer.all(), Customer.New(..))` | `db.insert(Customer(..))` |
| `db.insert(Customer.key("c1").orders(), Order.New(..))` | `db.insert_under(address, Order(..))` |
| `t.update(key, Customer.Patch(add_owed=x))` | `tx.increment(address, lambda c: c.owed, x)` |
| read, change, write back | `customer = repo.get(..)`, change it, `db.save(customer)` |
| `db.run_txn(..)` | `db.run_txn(..)`, [read first](transactions.md) |
| `db.list(..)` | `repo.list(parent)` |
| `db.lookup(Index.by_email(x))` | `repo.find_by(lambda c: c.email, x)` |

Counts, sums, grouping, text and vector search, change streams and agent memory are read with the
generated client or the client's own methods, beside the model, on the same connection
([typed clients](../../typed-clients.md), [queries](../../queries.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, move <use case> from our generated OliviaDB client to classes
    of our own. Keep the schema as it is, declare only what this use case needs, run the existing
    tests before and after, and show me both results.
    ```
