<!-- SPDX-License-Identifier: Apache-2.0 -->
# OliviaDB compared with other kinds of database

This page compares OliviaDB with **kinds** of database, not with products: relational,
document, graph, key-value and wide-column, vector stores and agent-memory layers, and
hierarchical databases such as IMS. It is about substance: the data model, how a whole
business object is read, changed and protected, where another kind is the better choice, and
how to use it together with OliviaDB or move from it. It makes no claim about speed; where a
claim here can be checked, the page says where.

## The question in one picture

Take one customer with its accounts, their transactions and its cards. Every kind of database
holds it, in a different shape.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/compare-kinds.svg"

<figcaption>The same customer as rows in tables, as one document, as a graph, and as one OliviaDB tree. Only the tree makes every record an address that holds its parent and children in key order</figcaption>
</figure>

* **Rows in tables.** Each kind of record is a table; the customer is rebuilt by joining on
  foreign keys.
* **A document.** The customer is one nested value, found by its id. What is inside has no
  address of its own.
* **A graph.** Each record is a node and each relationship an edge; you ask by walking edges.
* **An OliviaDB tree.** The customer is an *aggregate*: a root and its children, each child
  type with its own key, stored as one contiguous range of keys in the order you would walk
  the tree ([How OliviaDB stores data](concepts.md)). Every record has a path
  (`Customer/C1/Account/1001`) that you can read, change, grant or mask on its own.

## How to choose, in short

| If your data and your questions are mostly | Look first at |
|---|---|
| Business objects (customer, order, policy) read and changed as a whole, with rules on who sees which field | OliviaDB |
| Many entities related in many ways, queried by relationship | a relational or a graph database |
| Ad hoc reports and analytics across all of your data | a relational database or a warehouse |
| Self-contained values without a fixed shape | a document database |
| A key and a value, at the largest scale you can buy | a key-value or wide-column store |
| Similarity search over embeddings as the main job | a vector store |
| An IMS application you want to keep running off the mainframe | OliviaDB ([DL/I](legacy.md)) |

The rest of the page explains each row.

## Relational databases (tables and SQL)

**How it models a customer.** One table per kind of record, linked by foreign keys. The
customer is the rows that point at it.

**A whole-aggregate read.** Several queries, or a join that repeats the parent's columns on
every row, and code that puts the rows back into a customer. In OliviaDB one call returns the
customer with its subtree ([below](#the-same-task-four-ways)).

**A change inside it.** A transaction over several tables. Which rows belong together is not
written down in the database, so a rule such as "a transaction may change one customer and
nothing else" lives in the application. In OliviaDB the unit of a transaction is the
aggregate unless a profile says `txn scope cross` ([transactions](concepts.md#transactions)).

**An access rule.** Grants on tables and columns, and row-level security policies, in the
databases that have them. OliviaDB's profiles are written against paths of the aggregate (`get
Customer/{id}/**`, `update Customer/{id}/Account/{n} fields(status)`) and cover applications
and AI agents alike ([access profiles](features.md#access-profiles-and-masking)).

**Where it is the better choice.**

* Questions that cross entities: "all accounts in any branch whose balance is under zero",
  joins across aggregates, ad hoc queries nobody planned.
* Reporting and analytics with the tools your analysts already have.
* Data that does not fall into trees: many-to-many relationships everywhere.
* A team and a toolchain that already run it well.

**With OliviaDB, or on the way over.** The [SQL projection](sql.md) serves aggregates as
tables over the PostgreSQL protocol, read only for data described by a schema, so `psql`, JDBC
and BI tools work on OliviaDB data without a copy. [Migrate from a relational
database](guide-relational.md) is a runbook with the order of the steps, a parallel run and
the way back. Joins across aggregates are written in SQL there, or with a `ref` and an index
in the schema.

PostgreSQL has a built-in way to keep a hierarchy in a column; it gets its own section
[below](#postgresql-with-ltree).

## Document databases

**How it models a customer.** One nested value (a document) per customer, usually JSON-like,
found by an id and often without a fixed schema.

**A whole-aggregate read.** One read of the document, which is the same idea as OliviaDB's
tree read. The difference is inside: a document is the unit of storage, so a reader gets all of
it, or asks for some of its fields; what is inside has no address a grant can name.

**A change inside it.** Changing a field inside a document is one write in most document
databases. A change that spans documents depends on the product; where a multi-document
transaction exists, the application has to name the documents. In OliviaDB, children are
records of their own: adding a transaction to an account writes one key and does not
rewrite the customer ([concepts](concepts.md#what-follows-from-the-layout)).

**An access rule.** Usually on the collection, and sometimes on fields; what a rule can say
about a path inside a document differs by product. OliviaDB's profile grants a verb on a path
and can say `fields(...)`, `except`, a row rule and a mask on one field.

**Where it is the better choice.**

* The shape varies from record to record, or you do not know it yet.
* A document is self-contained and rarely related to others: content, catalogue entries,
  event payloads, configuration.
* You want to start storing before you have a schema. OliviaDB wants a schema; that is its
  price for typed columns, grants and the SQL projection.

**With OliviaDB, or on the way over.** A document with arrays of sub-objects usually becomes
an aggregate with a child type per array. Each field of the schema has a declared type
([the schema language](schema-language.md)), so plan the fields you need.

## Graph databases

**How it models a customer.** Nodes and edges. The customer, its accounts and cards are
nodes, "owns" and "holds" are edges, and a query is a pattern walked over them.

**A whole-aggregate read.** A traversal from the customer node, or a query for the
subgraph. OliviaDB has no traversal language; it reads a subtree by its key range, and
follows a reference (`ref`) with a further read.

**A change inside it.** Adding nodes and edges, in a transaction. OliviaDB adds records
under their parent.

**An access rule.** Product specific, often on labels or on the database. OliviaDB's rules
are on paths and fields.

**Where it is the better choice.**

* Highly connected data where the questions are about relationships: paths between
  entities, recommendations, fraud rings, dependency analysis, "who is within three
  steps of this account".
* Relationships that change as often as the entities and are not a tree.
* Data where the same record belongs under several parents.

OliviaDB is a tree with references. A record has one parent. If a question starts with "how
are these two connected", use a graph database.

**With OliviaDB.** Keep the business records in OliviaDB and feed the relationships you need
to walk into a graph database from the [change stream](features.md#stored-data-indexes-and-what-eventually-means)
that follows every commit. Each store keeps what it is good at.

## Key-value and wide-column stores

**How it models a customer.** A key and a value (key-value), or a row key with sets of
columns (wide-column). The application chooses the keys and decides what a "customer" is.

**A whole-aggregate read.** By one key, if the application stored the whole customer under
it; or by several keys, or a prefix scan, if it stored the parts separately. OliviaDB's tree
is the second design with the key scheme done for you: the parts of a customer are keys with
a common prefix, and the server knows the types, the order and the rules.

**A change inside it.** A write of one key or row is atomic in nearly all of them;
anything wider is up to the product and the application. OliviaDB's transactions are
serializable and may cover several records.

**An access rule.** Usually at the level of the store or the key space. OliviaDB checks a
profile on every call.

**Where it is the better choice.**

* Caches, sessions, counters, queues and other values the application treats as opaque.
* Workloads that are a flat set of keys and have no use for structure.
* A store that must spread over many machines today. OliviaDB runs on one node with a standby
  for high availability; the distributed engine is in development
  ([high availability](ha.md), [multi-Raft plan](multi-raft.md)).

**With OliviaDB.** The [Redis facade](facades.md) lets a Redis client read and write
OliviaDB records (not a Redis server: no strings, lists, sets, expiry or pub/sub). Keep a
cache beside OliviaDB when you need those.

## Vector databases and agent-memory layers

**How it models a customer.** It does not. A vector store holds embeddings with metadata and
answers "which items are nearest to this"; an agent-memory layer keeps what an agent was told
and the facts it took from it, so that the next run can recall them.

**What it is good at.** Search by meaning over text and similar items, and context for
language models.

**An access rule.** Usually on the collection or the key. OliviaDB's memory keys carry the
`read` or `write` scope, and a search ranks only the records the caller may read
([agent memory](agent-memory.md)).

**Where it is the better choice.**

* Similarity search is the product: a large corpus of embeddings, several embedding models,
  tuning of the index, specialised filters.
* You want the vector store's own tooling, hosting or index types.

**With OliviaDB.** OliviaDB has two things here, and neither replaces a dedicated store of
a large corpus:

* [Agent memory](agent-memory.md): episodes and facts with two times (when it held, and when
  memory learned it), recall within a token budget, and erasure of one person. It is part of
  every server.
* A [vector index on a text field of an aggregate](vector-search.md), built in the
  background, with the caller's profile applied to the results.

Use a vector store for a corpus whose job is similarity; use OliviaDB when the records that
the vectors describe are the system of record and the rules on them should apply to the
search.

## IMS and other hierarchical databases

**How it models a customer.** As OliviaDB does: a root segment and its dependent segments
in hierarchic sequence, found by calls that carry segment search arguments.

**What differs.** IMS is a mainframe product with the DL/I interface. OliviaDB implements that
model off the mainframe: it reads your DBDs and PSBs and runs programs that call `CBLTDLI`,
`PLITDLI`, `ASMTDLI` or `AIBTDLI` against a store, with the same status codes
([Legacy and DL/I](legacy.md)). The same store is then available over HTTP, the native
protocol, SQL and MCP under profiles ([DL/I is the same model](concepts.md#dli-is-the-same-model)).

**Where it is the better choice.**

* IMS is the better choice when you stay on the mainframe and its operating environment is
  what you need. OliviaDB does not replace the parts of that environment it does not list
  ([what it has and lacks](guide-mainframe.md#what-you-keep-what-changes)).

**With OliviaDB, or on the way over.** [Move an IMS DB application off the
mainframe](guide-mainframe.md) is a runbook with the programs kept unchanged, a parity check
and a cut-over.

## PostgreSQL with ltree

[`ltree`](https://www.postgresql.org/docs/current/ltree.html) is a module supplied with
PostgreSQL for hierarchical paths. It is the materialized-path technique built into the
database, and the nodes stay rows in ordinary tables. The facts below are from the module's
page in the PostgreSQL documentation, linked as "the ltree page".

**What it is.** A column type, `ltree`, that stores a *label path*: labels separated by dots,
such as `Customer.42.Account.1001`. Its page defines the other pieces:

* two query types, `lquery` (a pattern with `*` and quantifiers, like a regular expression)
  and `ltxtquery` (words combined with `&`, `|` and `!`);
* operators: `@>` (is an ancestor of, or equal), `<@` (is a descendant of, or equal), `~`
  (matches an `lquery`), `@` (matches an `ltxtquery`), and `||` to concatenate paths;
* functions such as `subpath`, `subltree`, `nlevel`, `index` and `lca` (longest common
  ancestor);
* indexes: B-tree and hash on the column, and GiST (`gist_ltree_ops`), which also serves
  `@>`, `<@`, `~`, `@` and `?`.

The module is marked "trusted" on its page: a user who may create objects in the database can
install it without being a superuser, and it is part of the modules PostgreSQL supplies.

**Where it is the right choice.**

* You already run PostgreSQL and want the hierarchy inside it, with SQL, joins and
  analytics on the same rows.
* A hosted PostgreSQL that offers it (check your provider's list of extensions).
* Simple trees of one kind of node (catalogues, categories, org charts), changed rarely.

**What it leaves to the application, and how OliviaDB differs.**

| ltree | OliviaDB |
|---|---|
| The path is one column of a row. Nodes of different types live in different tables, or in a JSONB column. Reading a whole customer is several queries or a union, and the application puts the tree together. | The types of the tree are declared in one schema, and one tree read returns the customer with all its descendants. |
| Moving a subtree means rewriting the path of every descendant row. The module's page defines the path functions (`subpath`, `||`) you write that update with, but no operation that moves a subtree. | A record's place is its key. The schema may not move a type under another parent; for data, one `move` operation in `POST /v1/txn` moves a subtree and its synchronous indexes in one transaction, up to 10,000 nodes ([moving a subtree](moving-a-subtree.md), which lists what is refused). |
| Sorting is by path: "Comparison sorts in the order of a tree traversal, with the children of a node sorted by label text" (the ltree page). Putting a node first or between two others needs a rank you keep in another column. | Siblings sort by type, then by key; a key can be declared `desc`; a type declared `ordered` keeps insertion order ([concepts](concepts.md#path-keys-the-tree-is-the-key-order), [schema language](schema-language.md)). |
| A transaction, a lock or a grant is on a table or a row; none is scoped to a subtree. Row-level security is a policy on each table. | The aggregate is the default unit of a transaction, and a profile grants a verb on a path of the tree. |
| A label is made of alphanumeric characters, underscores and hyphens, and "valid alphanumeric character ranges are dependent on the database locale". A label is at most 1000 characters; a path at most 65535 labels (the ltree page). A key with a dot, a space, a slash or other punctuation must be rewritten into a label first; a UUID in its usual form fits. | A key component is a typed value of the key's declared type (`string(12)`, `int32`, `timestamp` and so on), kept as bytes. |

!!! note "What the ltree page leaves unsaid"
    The page describes the path type, its operators, functions and indexes. It lists no
    operation to move a subtree and says nothing about transactions, locks or access rules
    for a subtree. So the table above says that you write these yourself, not that PostgreSQL
    cannot.

**With OliviaDB.** The two combine well. Keep the customer's aggregate in OliviaDB and read
it in SQL, with the PostgreSQL protocol, beside your PostgreSQL tables ([the SQL
projection](sql.md)); or keep a catalogue or category tree in PostgreSQL with `ltree` and the
customers' aggregates in OliviaDB.

## The same task four ways

The task: **read one customer with its accounts and the transactions of each.** The OliviaDB
form and its SQL form run in CI, against a real server (`tools/docs-snippets.py`, group
`guide-compare`), so what you read is what ran. The document and graph forms are
**illustrative pseudo-queries, not executed**: they show the shape of the request in those
kinds of database, not the syntax of one product.

The schema is a small bank: a customer, its accounts, their transactions, and its cards.
It has two profiles: `app` for the application that reads and writes, and `analyst` for
the reporting user of the SQL form.

<!-- test: guide-compare/bank.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(8)
  name: string(20)

  child Account [number: string(8)] unique {
    balance: decimal(12,2)

    child Txn [seq: int32] unique {
      amount: decimal(12,2)
      memo:   string(30)
    }
  }

  child Card [pan: string(16)] unique {
    holder: string(20)
  }
}

profile app for service "shop-app" {
  get    Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  insert Customer/{id}/Card
}

profile analyst for service "reports" {
  list Customer limit 100
  list Customer/{id}/Account
  list Customer/{id}/Account/{n}/Txn
}
```

Start a server with the schema and an SQL listener, and write one customer with two
accounts, three transactions and a card. (Setup is the same as in [the SQL
projection](sql.md#data-described-by-an-oliviadb-schema).)

<!-- test: guide-compare/01-start.sh -->
```sh
printf '%s\n' 'change-me' > reports-password
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "dir": "data", "schema": "bank.olv",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)", "tenant": "shop",
               "principal": "shop-app", "scopes": ["read", "write"]}],
 "sql": {"listen": "127.0.0.1:5433",
         "users": [{"name": "reports", "password": "$(oliviadb-sql-server --scram < reports-password)",
                    "tenant": "shop", "principal": "reports"}]}}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
until pg_isready -q -h 127.0.0.1 -p 5433; do sleep 0.2; done
put() {
  curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
    -H 'content-type: application/json' -X POST "https://localhost:8443/v1/aggregates/$1" -d "$2" > /dev/null
}
put Customer/C1 '{"fields": {"name": "Ada"}}'
put Customer/C1/Account/1001 '{"fields": {"balance": "120.50"}}'
put Customer/C1/Account/2207 '{"fields": {"balance": "9.00"}}'
put Customer/C1/Account/1001/Txn/1 '{"fields": {"amount": "100.00", "memo": "salary"}}'
put Customer/C1/Account/1001/Txn/2 '{"fields": {"amount": "20.50", "memo": "refund"}}'
put Customer/C1/Account/2207/Txn/1 '{"fields": {"amount": "9.00", "memo": "opening"}}'
put Customer/C1/Card/4417000011112222 '{"fields": {"holder": "Ada"}}'
```

### OliviaDB: one call

The customer with everything under it, in one request:

<!-- test: guide-compare/02-read.sh -->
```sh
curl -fsS --cacert server.pem -H "authorization: Token $(cat api-key)" \
  "https://localhost:8443/v1/aggregates/Customer/C1?tree=true" \
  | python3 -c '
import json, sys
def walk(n):
    print(n["path"], json.dumps(n["fields"], sort_keys=True))
    for kids in n.get("children", {}).values():
        for k in kids:
            walk(k)
walk(json.load(sys.stdin))'
```

<!-- test: guide-compare/02-read.out -->
```text
Customer/C1 {"name": "Ada"}
Customer/C1/Account/1001 {"balance": "120.50"}
Customer/C1/Account/1001/Txn/1 {"amount": "100.00", "memo": "salary"}
Customer/C1/Account/1001/Txn/2 {"amount": "20.50", "memo": "refund"}
Customer/C1/Account/2207 {"balance": "9.00"}
Customer/C1/Account/2207/Txn/1 {"amount": "9.00", "memo": "opening"}
Customer/C1/Card/4417000011112222 {"holder": "Ada"}
```

One call. The answer is the tree, nested as it is stored, each node with its path, key,
fields and children; the script above prints the path and fields of each node. A profile that lacks `get
Customer/{id}/**` is refused; a profile with `fields(...)` or a mask returns less.

### OliviaDB: the SQL form

The same data through the SQL projection, for the user `reports`, whose profile lists but
does not read the whole tree:

<!-- test: guide-compare/03-sql.sh -->
```sh
export PGPASSWORD=$(cat reports-password)
psql -X "host=127.0.0.1 port=5433 user=reports dbname=oliviadb" \
  -c 'SELECT c.id, c.name, a.number, a.balance, t.seq, t.amount, t.memo
        FROM customer.customer c
        JOIN customer.account a ON a.customer_id = c.id
        JOIN customer.txn t ON t.customer_id = c.id AND t.account_number = a.number
       WHERE c.id = '"'"'C1'"'"'
       ORDER BY a.number, t.seq'
```

<!-- test: guide-compare/03-sql.out -->
```text
 id | name | number | balance | seq | amount |  memo
----+------+--------+---------+-----+--------+---------
 C1 | Ada  | 1001   |  120.50 |   1 | 100.00 | salary
 C1 | Ada  | 1001   |  120.50 |   2 |  20.50 | refund
 C1 | Ada  | 2207   |    9.00 |   1 |   9.00 | opening
(3 rows)
```

Here the join is yours to write, and one row per transaction repeats the customer and the
account: that is the shape of a join, in OliviaDB as anywhere.

### Tables, the same task (illustrative, not executed)

```sql
-- Illustrative: any relational database.
SELECT c.*, a.*, t.*
  FROM customer c
  JOIN account a ON a.customer_id = c.id
  LEFT JOIN txn t ON t.account_id = a.id
 WHERE c.id = 'C1';
-- The application groups the rows into a customer with accounts and transactions.
```

### A document database, the same task (illustrative, not executed)

```text
# Illustrative pseudo-query: not the syntax of a product.
find customers where _id = "C1"
# The document already holds accounts[] and, in each, txns[]: one read.
# Reading only the transactions of one account means a projection, or a document of its own.
```

### A graph database, the same task (illustrative, not executed)

```text
# Illustrative pseudo-query: not the syntax of a product.
MATCH (c:Customer {id: "C1"})-[:OWNS]->(a:Account)
OPTIONAL MATCH (a)-[:POSTED]->(t:Txn)
RETURN c, a, collect(t)
```

### Which of the four to expect

* The OliviaDB call is one request that returns a tree, and a profile decides what is in it.
* The SQL and graph forms are the right tools when the question is not "this customer" but
  "which customers": reports across all customers, relationships across records.
* A document database gives the same single read when the document is the unit you keep
  your data in. What it does not give is an address for a record inside it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, take the three most frequent reads in src/ that join
    more than two tables. For each, say whether it reads one business object (an aggregate)
    or crosses many (a report), and propose the OliviaDB call or the SQL projection query
    that replaces it. Do not change code.
    ```

## Decision guide

**Choose OliviaDB when**

* the application works in business objects (customer, order, policy) that it reads and
  writes as a whole, and the unit of a transaction is that object;
* you want rules per field and per path, the same for applications and AI agents, enforced
  by the server;
* you keep IMS DL/I programs and want them off the mainframe, unchanged;
* you want one store for the records, the memory of AI agents and a SQL view of both;
* you run containers: one server per volume, a [Helm chart](kubernetes.md) for Kubernetes and
  OpenShift, no operator and no separate cluster to run (a replicated cluster is not part of the
  open edition).

**Choose something else when**

* **whole-aggregate reads and writes** are not what you do: your questions go across the
  records, and join, filter and group them (relational, a warehouse);
* **cross-aggregate analytics** are the main job: use SQL on a copy or on the SQL projection,
  and keep in mind that the projection is a read-only view of aggregates;
* your data is **highly connected** and the questions are about relationships (graph);
* a **single record is a hot spot** that many writers update at once: OliviaDB writers of one
  aggregate take turns ([design pitfalls](design-pitfalls.md#hot-records)); a key-value store
  with counters or a design that spreads the writes fits better;
* you need a store that **already scales across machines** (the distributed engine is in
  development);
* you need a **fixed shape not at all**, and no schema (document).

## FAQ

**Isn't this just a document database?** A document database stores a nested value under one
id. OliviaDB stores each record of the tree under its own key, in key order, next to its
parent. You can read the whole customer, or a single transaction, or a listing of one type,
and grant or mask each by path. A document store has a single unit; OliviaDB has the
aggregate as the unit of a transaction and a record as the unit of an address.

**Isn't hierarchical outdated?** The hierarchical model is old; the problem it fits is not:
business objects with parts. OliviaDB keeps that model and adds what the old products did not
have: a schema language, typed clients, SQL, HTTP, MCP and profiles for AI agents. Where your
data is not a tree, this page lists the kinds that fit better.

**Can I still run SQL and BI?** Yes, for reading. The [SQL projection](sql.md) serves the
aggregates as tables over the PostgreSQL protocol, each user under its profile. For data
described by a schema it is read only.

**What about joins across aggregates?** A `ref` field points at a record of another
aggregate, an index finds records by a field, and SQL joins across aggregates in the
projection. A transaction may write several aggregates when the profile says `txn scope
cross` ([transactions](concepts.md#transactions)). What OliviaDB has no equivalent of is a
query planner for ad hoc multi-way joins as an engine: use the SQL projection or a
relational database for those.

**Does it replace my vector store?** Not for a large corpus whose job is similarity search.
It does hold the vectors of text fields of aggregates and the memory of AI agents
([vector search](vector-search.md), [agent memory](agent-memory.md)); see [vector databases
and agent-memory layers](#vector-databases-and-agent-memory-layers) above.

**Can I use it beside what I have?** Yes. The change stream, the SQL projection, the
[Redis facade](facades.md) and [MCP](mcp.md) are the places where it meets other systems.
