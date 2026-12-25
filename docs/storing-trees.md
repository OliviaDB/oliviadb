<!-- SPDX-License-Identifier: Apache-2.0 -->
# Storing trees: relational patterns, and when OliviaDB replaces them

A tree in a relational database is a question about where to keep the *shape*: which row is
under which. There are four common answers. This page says what each one costs to read and to
change, where each breaks, how OliviaDB stores the same tree, and when you should stay on the
relational pattern. The costs here are stated as work the database or the application has to do;
measured latencies on a 33,931-node deep tree and a 5,000-comment thread are on the
[tree benchmarks](benchmarks-trees.md) page, and the example at the end runs in CI.

It belongs with [the comparison of kinds of database](compare.md), which has the same task
(one customer, read whole) in four forms and a section on [PostgreSQL with
ltree](compare.md#postgresql-with-ltree).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/storing-trees.svg"

<figcaption>Where each pattern keeps the shape of the tree. In OliviaDB the shape is the key</figcaption>
</figure>

## The four relational patterns

### Adjacency list, read with a recursive query

Each row holds the id of its parent (`parent_id`), and often a `rank` for the order among
siblings. This is the form most applications start with.

* **Write.** Insert a leaf: one row. Move a subtree: change one `parent_id`. Reorder siblings:
  renumber their `rank` values, or leave gaps and renumber when they run out.
* **Read.** One level is a plain query. A whole subtree needs a recursive common table
  expression (`WITH RECURSIVE`, [PostgreSQL: WITH queries](https://www.postgresql.org/docs/current/queries-with.html)):
  the database repeats a step until no new rows come back. Each level does another index lookup
  and adds to a working table; the planner does not know the recursion depth or final row count
  ahead of time, so joins on top of the CTE can pick poor plans. The query also has to guard
  against a loop in the data (a row that is its own ancestor).
* **Typical failures.** CTE performance on deep or wide trees (repeated per-level lookups, poor
  row estimates for outer joins, and working-table spills); a cycle created by a bad move; a rank
  collision when two writers reorder the same siblings; a deep tree that the application reads one
  level per round trip because it never wrote the recursive query.

### Closure table

A second table holds one row for every pair (ancestor, descendant), usually with the distance.
Reading a subtree or the ancestors of a node is then a join on that table, with no recursion.
[SQL Antipatterns](https://pragprog.com/titles/bksap1/sql-antipatterns-volume-1/) (Bill Karwin)
describes the pattern.

* **Write.** Inserting a leaf at depth *d* inserts *d + 1* pair rows. Moving a subtree deletes
  the pairs that link it to its old ancestors and inserts the pairs for the new ones, for every
  node in the subtree.
* **Read.** Subtree, ancestors, depth: a join.
* **Typical failures.** The table grows with the sum of the depths of all nodes, so a deep,
  large tree makes it much larger than the tree. Every write path must maintain it (a trigger or
  the application); one missed path leaves it wrong without an error.

### Nested sets

Each row has a `left` and a `right` number, assigned by walking the tree so that a node's
interval contains the intervals of its descendants. A subtree is a range query on `left`.
Joe Celko's *Trees and Hierarchies in SQL for Smarties* is the usual reference;
[Wikipedia: Nested set model](https://en.wikipedia.org/wiki/Nested_set_model) gives the idea in
a page.

* **Write.** Inserting or moving a node shifts the numbers of every row to its right, which
  means updating a large part of the table inside one transaction.
* **Read.** A subtree, the count of its descendants and its depth need no recursion.
* **Typical failures.** Writes contend: two concurrent inserts renumber the same rows. A
  bulk load needs the numbers computed up front. A bug that renumbers part of the tree
  corrupts intervals silently.

### Materialized path, and `ltree`

Each row stores its path as one value, such as `Food.Dairy.Milk`. A subtree is a prefix match
(an index that supports prefixes makes it cheap). PostgreSQL's
[`ltree`](https://www.postgresql.org/docs/current/ltree.html) is this pattern with a type, operators
and indexes.

* **Write.** Moving a subtree rewrites the path of every row in it. Sibling order is the sort
  order of the labels, so putting a node between two others needs a label that sorts there, or a rank
  column.
* **Read.** Subtree and ancestors are prefix and pattern matches.
* **Typical failures.** Path length and label limits: in `ltree`, labels allow only alphanumeric
  characters, underscores and hyphens, at most 1,000 characters per label and 65,535 labels per
  path (see the `ltree` page); keys that contain the separator or other punctuation must be
  encoded first; a path that duplicates a parent's name goes stale when the parent is renamed.

!!! note "Work versus measured time"
    This page states costs as work (rows read and rewritten), because wall-clock time depends on
    the engine, the indexes and the shape of the tree. For measured latencies and disk sizes of
    all four PostgreSQL patterns beside OliviaDB, see [tree benchmarks](benchmarks-trees.md);
    always measure on your own data.

## How OliviaDB stores a tree

In OliviaDB a tree is an *aggregate*: a root and child types declared in the schema. Each
record's key is its whole path, and records are stored in key order ([How OliviaDB stores
data](concepts.md)).

* **One read for a subtree.** `GET /v1/aggregates/Store/S1/Department/D10?tree=true` answers
  the department and everything under it in one call. Add `depth=N` to stop *N* levels down,
  `ancestors=true` to read the path from root to parent, or `descendants=true` to count the
  nodes below without transferring them. A tree over 1,000 nodes is cut, not refused, and the
  answer says how to continue ([network API](network-api.md#native-aggregates)).
* **Sibling order is in the key.** Children of one type sort by their key (`desc` reverses a
  key part). An `ordered` child with no key keeps explicit sibling order (`first`, `last`,
  `before`, `after`) using ordinals that never renumber neighbouring siblings
  ([ordered siblings](ordered-siblings.md), [schema language](schema-language.md)). For keyed
  children, choose a key whose order is the order you want (`C10`, `C20`, with a gap for the
  next).
* **Logical relationships.** A relationship that is not parent and child (a product in two
  categories) is a `ref` field, checked on write and with an `on delete` rule (`restrict`,
  `cascade` or `keep`; [references](design-pitfalls.md#references)).
* **Secondary indexes commit in the same transaction as the write.** An `index` without `async`
  is written in the same transaction as the record, and a `unique` one refuses a duplicate in
  that transaction. Unlike document stores where secondary indexes lag behind writes, a lookup
  made right after the write's answer sees the new record with no wait. (Only an index
  explicitly declared `async`, a [vector index](vector-search.md), or a read on a replica can
  lag; see [what is searchable when](features.md#what-is-searchable-when).)
* **Moving a subtree.** A record's place is its key, so `{"op": "move", "path": ..., "to": ...}`
  in `POST /v1/txn` rewrites every key in the subtree and updates its synchronous indexes in one
  transaction, up to 10,000 nodes ([moving a subtree](moving-a-subtree.md)). Nothing outside the
  subtree is touched, and there is no cycle to create because a type cannot be its own
  descendant.
* **Fixed depth.** The depth of a tree is the number of nested types you declare (at most 254
  types, [limits](limits.md)). There is no recursive type. A tree of unknown depth is declared as
  the levels you have, as a flat `ordered` list with a `depth` field ([ordered
  siblings](ordered-siblings.md)), or as one type with a `ref` to its parent (an adjacency list
  inside the aggregate, which then has the adjacency list's read cost).

## One deep tree, worked through

A shop catalogue: a store, its departments, their categories, subcategories and products,
five levels. Categories are keyed `C10`, `C20`, so they sort in the order a shopper sees
them. The index finds a product by SKU wherever it sits. The profile lets the shop service
read the tree, insert at every level, delete a subcategory or a product, and look up by SKU.

<!-- test: guide-trees/catalogue.olv -->
```text
schema catalogue version 1

aggregate Store {
  key id: string(8)
  name: string(60)

  child Department [code: string(8)] unique {
    title: string(60)

    child Category [code: string(8)] unique {
      title: string(60)

      child Subcategory [code: string(8)] unique {
        title: string(60)

        child Product [sku: string(12)] unique {
          name:  string(80)
          price: decimal(10,2)
        }
      }
    }
  }
}

index product_by_sku on Store/Department/Category/Subcategory/Product(sku) unique

profile shop for service "shop" {
  get    Store/{id}/**
  insert Store
  insert Store/{id}/Department
  insert Store/{id}/Department/{d}/Category
  insert Store/{id}/Department/{d}/Category/{c}/Subcategory
  insert Store/{id}/Department/{d}/Category/{c}/Subcategory/{s}/Product
  delete Store/{id}/Department/{d}/Category/{c}/Subcategory/{s}
  delete Store/{id}/Department/{d}/Category/{c}/Subcategory/{s}/Product/{p}
  lookup product_by_sku -> Store
  txn scope aggregate
}
```

Start a server with it, with one API key for the principal `shop`:

<!-- test: guide-trees/01-start.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "dir": "data", "schema": "catalogue.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "shop",
               "principal": "shop", "scopes": ["read", "write"]}]}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

Write one store. The categories are written out of order on purpose:

<!-- test: guide-trees/02-load.sh -->
```sh
put() {
  curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
    -H 'content-type: application/json' -X POST "https://localhost:8443/v1/aggregates/$1" -d "$2" > /dev/null
}
put Store/S1 '{"fields": {"name": "Main street"}}'
put Store/S1/Department/D10 '{"fields": {"title": "Food"}}'
put Store/S1/Department/D10/Category/C20 '{"fields": {"title": "Bakery"}}'
put Store/S1/Department/D10/Category/C10 '{"fields": {"title": "Dairy"}}'
put Store/S1/Department/D10/Category/C10/Subcategory/S10 '{"fields": {"title": "Milk"}}'
put Store/S1/Department/D10/Category/C10/Subcategory/S10/Product/P-1001 '{"fields": {"name": "Whole milk 1 l", "price": "1.20"}}'
put Store/S1/Department/D10/Category/C20/Subcategory/S10 '{"fields": {"title": "Bread"}}'
put Store/S1/Department/D10/Category/C20/Subcategory/S10/Product/P-2001 '{"fields": {"name": "Rye loaf", "price": "2.80"}}'
```

Read a department with everything under it: one call. Dairy (`C10`) comes before Bakery
(`C20`) although it was written after it.

<!-- test: guide-trees/03-read.sh -->
```sh
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  "https://localhost:8443/v1/aggregates/Store/S1/Department/D10?tree=true" \
  | python3 -c '
import json, sys
def walk(n):
    print(n["path"], json.dumps(n["fields"], sort_keys=True))
    for kids in n.get("children", {}).values():
        for k in kids:
            walk(k)
walk(json.load(sys.stdin))'
```

<!-- test: guide-trees/03-read.out -->
```text
Store/S1/Department/D10 {"title": "Food"}
Store/S1/Department/D10/Category/C10 {"title": "Dairy"}
Store/S1/Department/D10/Category/C10/Subcategory/S10 {"title": "Milk"}
Store/S1/Department/D10/Category/C10/Subcategory/S10/Product/P-1001 {"name": "Whole milk 1 l", "price": "1.20"}
Store/S1/Department/D10/Category/C20 {"title": "Bakery"}
Store/S1/Department/D10/Category/C20/Subcategory/S10 {"title": "Bread"}
Store/S1/Department/D10/Category/C20/Subcategory/S10/Product/P-2001 {"name": "Rye loaf", "price": "2.80"}
```

Write a product and look it up by SKU at once. The index entry was written in the product's
transaction, so the first lookup finds it:

<!-- test: guide-trees/04-lookup.sh -->
```sh
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  -H 'content-type: application/json' -X POST https://localhost:8443/v1/aggregates/Store/S1/Department/D10/Category/C10/Subcategory/S10/Product/P-1002 \
  -d '{"fields": {"name": "Skimmed milk 1 l", "price": "1.15"}}' > /dev/null
# No waiting: the index entry was written in the transaction that wrote the product.
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  "https://localhost:8443/v1/lookup/product_by_sku?key=P-1002" \
  | python3 -c 'import json, sys; r = json.load(sys.stdin); print([h["path"] for h in r["results"]])'
```

<!-- test: guide-trees/04-lookup.out -->
```text
['Store/S1/Department/D10/Category/C10/Subcategory/S10/Product/P-1002']
```

Move the bread subcategory (and its product) under Dairy with one `move` operation in
`POST /v1/txn`. The whole subtree and its synchronous `product_by_sku` index move in the same
transaction: a reader sees the subtree in one place or in the other, and the unique SKU index
is never seen holding both:

<!-- test: guide-trees/05-move.sh -->
```sh
# Move the Bread subcategory, with its product, from Bakery (C20) to Dairy (C10): one move op
# rewrites the subtree and its synchronous indexes in one transaction.
B=Store/S1/Department/D10/Category
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  -H 'content-type: application/json' -X POST https://localhost:8443/v1/txn \
  -d '{"ops": [
        {"op": "move", "path": "'$B'/C20/Subcategory/S10", "to": "'$B'/C10/Subcategory/S20"}
      ]}' > /dev/null
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  "https://localhost:8443/v1/lookup/product_by_sku?key=P-2001" \
  | python3 -c 'import json, sys; r = json.load(sys.stdin); print([h["path"] for h in r["results"]])'
```

<!-- test: guide-trees/05-move.out -->
```text
['Store/S1/Department/D10/Category/C10/Subcategory/S20/Product/P-2001']
```

The cost of the move is proportional to the subtree alone: the records of the subtree are
rewritten under their new keys (here two nodes: the subcategory and its product), not a number
in every row to its right. One `move` handles up to 10,000 nodes ([moving a
subtree](moving-a-subtree.md)); moving a larger subtree is done in parts, children first.

## When to stay on a relational database

* **The tree is small and rarely reordered**: a menu, a short org chart, a list of tags with
  parents. `parent_id` plus `rank` is enough, and every database has it.
* **The tree is one table among many that you join and aggregate**: reporting across all nodes
  (every category, whatever the department) is what SQL is for. OliviaDB can show an aggregate to
  SQL ([SQL projection](sql.md)), and keeping the catalogue in PostgreSQL with `ltree` beside
  customers in OliviaDB is a sound split ([compare](compare.md#postgresql-with-ltree)).
* **The depth is not known and nodes are all of one kind**: a comment thread of any depth, a file system.
  OliviaDB has no recursive type; an adjacency list or `ltree` fits that shape better than a ladder of
  declared levels.
* **Many parents per node** (a graph, not a tree): see the [comparison](compare.md#how-to-choose-in-short).

OliviaDB is the better fit when the tree *is* the unit you read, change and grant: a customer
with its accounts, an order with its lines, a catalogue read by department. Then the key is the
path, one read returns the subtree, and the index commits with the write.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, look at the tables in my schema that hold a tree
    (parent_id, a closure table, nested-set numbers or an ltree column). For each, say how
    many levels it really has and whether the application reads it whole, and draw the
    aggregate that would replace it. Say where it should stay relational. Do not change code.
    ```
