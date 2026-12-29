<!-- SPDX-License-Identifier: Apache-2.0 -->
# Runbook: migrate from a relational database

This runbook takes an application from tables in PostgreSQL, MySQL, Oracle, SQL Server, Db2 or
SQLite to OliviaDB aggregates and gets you back out safely if the move goes badly. Each step
says what it does, why, what to run and what to check. The example is a small shop on SQLite
(any relational database reads the same way through its driver). Every script and command
below runs in CI against a real server and compares OliviaDB's answers with SQL on the source
(`tools/docs-snippets.py`, group `guide-relational`), so what you read is what ran.

**What OliviaDB is, in one paragraph.** An OliviaDB database stores **aggregates**: a
record with a key (a customer), and under it **child** records (its orders, and under each
order its lines) kept in key order next to the parent. A request names a path
(`Customer/1/Order/...`) and gets that record, or the whole tree under it, in one call. A
transaction is all or nothing across the records it names. What each caller may read, write and
see masked is a **profile** in the schema file, enforced by the server. Records that belong to
no parent (products) are aggregates of their own and are pointed at with a `ref`.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/relational-to-aggregate.svg"

<figcaption>Four tables become two aggregates: customer, orders and lines nest; product stays a record of its own, referred to</figcaption>
</figure>

!!! note "These examples use API 1"
    In Python, TypeScript and Rust, API 1 (`codegen` without `--api 2`) is deprecated since 0.7.1;
    `codegen` says so when it writes it. For new code use [your classes as the model](sdk2/index.md)
    or [`--api 2`](typed-clients.md#generated-types-in-api-2-read-draft-patch-key).

## The path at a glance

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/relational-cutover.svg"

<figcaption>The migration in five phases. The source stays the record until phase 4, so every phase before it can be undone by switching one setting back</figcaption>
</figure>

| Step | You do | You have afterwards |
|---|---|---|
| [1](#1-decide-whether-to-migrate) | Decide whether this application should move | a yes or no with reasons |
| [2](#2-take-an-inventory-of-the-source) | List tables, foreign keys, sizes, and the queries the application runs | the foreign-key graph and a query list |
| [3](#3-choose-roots-children-and-references) | Choose roots, children and references; write the `.olv` | a checked schema |
| [4](#4-generate-typed-clients) | Generate typed code for each service | clients that do not compile when a grant is missing |
| [5](#5-start-a-server) | Start a server with the schema and one key per caller | a server that answers `/readyz` |
| [6](#6-move-the-data) | Load the data, then catch up changes | the same data in both |
| [7](#7-prove-the-two-databases-agree) | Compare counts, sums and whole records | a script that says "the same answers" |
| [8](#8-run-old-and-new-in-parallel) | Shadow-read and dual-write | a mismatch log that stays empty |
| [9](#9-switch-reads-then-writes-and-roll-back-if-needed) | Move reads, then writes | OliviaDB is the record; a way back |
| [10](#10-keep-sql-for-reports) | Keep SQL tools working | psql and BI tools on the new data |
| [11](#11-security-profiles) | One profile per caller | least privilege, checked |
| [12](#12-test-your-application) | Tests against a real server | a green suite |
| [13](#13-operate-it) | Backups, evolution, upgrades | the routine |
| [14](#troubleshooting) | When something answers 4xx | a symptom table |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, read our PostgreSQL schema (db/schema.sql) and the queries
    in src/repo/, and write a migration plan with these steps: inventory, aggregate boundaries
    with the reason for each, the .olv file, a loader, a comparison script, a shadow-read
    period, the switch order and the rollback for each phase. Do not change application code
    until I have approved the plan.
    ```

## 1. Decide whether to migrate

What this step does: it stops you from migrating an application that gains nothing. Why first:
a migration is weeks of work and one risky switch.

**It pays off when:**

* the application reads **a customer, an account or an order with everything under it** over
  and over, and today that is a join of several tables or several queries;
* the data has **owners**: every child row belongs to one parent row and is read, changed
  and deleted with it (accounts and their entries, orders and their lines, policies and their
  claims);
* different callers must see **different parts of the same data** (a teller sees a branch, an
  AI agent sees no tax numbers) and you want that enforced by the database, not by each service;
* the application uses **AI agents** that need memory, search by meaning and a tool interface
  (MCP) over the same data;
* you need **history** (reads as of a past version, a change stream, erasure of one person's
  data that also reaches backups) without building it.

**It does not pay off when:**

* the work is **ad-hoc analytics across all rows**, joins on arbitrary columns and `GROUP BY`
  over everything. OliviaDB serves SQL for reading ([step 10](#10-keep-sql-for-reports)), but
  a warehouse or a relational database is the right place for that work: keep it there and feed
  it from the [change stream](network-api.md#change-stream-cdc);
* the data is a **graph of equals** with many-to-many links and no natural owner;
* the application is **already well served** by its database. The measured comparisons against
  PostgreSQL that exist are listed, with their conditions, on the [evidence page](performance.md);
  none is a claim about every workload, so measure your own;
* you need a feature that is not here yet. [Gaps and plans](engineering-notes.md#what-is-open) lists them.
  `oliviadb schema import-ddl` proposes a `.olv` file from SQL DDL
  ([convert the DDL](#convert-the-ddl-to-a-draft)); it is a draft for review, and what it
  refuses is listed.

A common outcome is a **hybrid**: the operational core (customers, accounts, orders) moves, and
reporting stays on the relational database fed by the change stream, or reads the new data
through the SQL projection.

**Check:** you can write down, for your application, which of the first list apply and which of
the second list apply. If the second list wins, stop here.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, read our relational schema (db/schema.sql) and the queries in src/repo/. Say, with the reasons, whether this application should move to OliviaDB: how many of its reads are a parent with its children, which callers need different views of the same data, what is ad-hoc analytics and should stay relational, and which feature we would need and cannot have. Answer yes, no or hybrid, and stop; change no code.
    ```

## 2. Take an inventory of the source

What this step does: it turns the source schema into a list you can reason about. Why: the
foreign keys tell you who owns whom, and the row counts tell you which tables are large.

The source of the example (four tables, a nullable column, a link table):

<!-- test: guide-relational/source.sql -->
```sql
CREATE TABLE product  (sku TEXT PRIMARY KEY, title TEXT NOT NULL, price NUMERIC NOT NULL);
CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT UNIQUE NOT NULL, phone TEXT);
CREATE TABLE orders   (customer_id INTEGER NOT NULL REFERENCES customer(id), no INTEGER NOT NULL,
                       placed TEXT NOT NULL, status TEXT NOT NULL, total NUMERIC NOT NULL,
                       PRIMARY KEY (customer_id, no));
CREATE TABLE order_line (customer_id INTEGER NOT NULL, no INTEGER NOT NULL, line INTEGER NOT NULL,
                       sku TEXT NOT NULL REFERENCES product(sku), quantity INTEGER NOT NULL, price NUMERIC NOT NULL,
                       PRIMARY KEY (customer_id, no, line),
                       FOREIGN KEY (customer_id, no) REFERENCES orders(customer_id, no));
CREATE TABLE wishlist (customer_id INTEGER NOT NULL REFERENCES customer(id), sku TEXT NOT NULL REFERENCES product(sku),
                       added TEXT NOT NULL, PRIMARY KEY (customer_id, sku));
INSERT INTO product VALUES ('TEA-1', 'Green tea', '4.50'), ('MUG-2', 'Blue mug', '9.00');
INSERT INTO customer VALUES (1, 'Ada Lovelace', 'ada@example.org', '+44 20 7946 0000'),
                            (2, 'Alan Turing', 'alan@example.org', NULL);
INSERT INTO orders VALUES (1, 1, '2026-11-02T10:00:00Z', 'S', '18.00'), (1, 2, '2026-11-20T16:30:00Z', 'O', '9.00'),
                          (2, 1, '2026-11-05T08:15:00Z', 'S', '4.50');
INSERT INTO order_line VALUES (1, 1, 1, 'TEA-1', 2, '4.50'), (1, 1, 2, 'MUG-2', 1, '9.00'),
                              (1, 2, 1, 'MUG-2', 1, '9.00'), (2, 1, 1, 'TEA-1', 1, '4.50');
INSERT INTO wishlist VALUES (1, 'MUG-2', '2026-11-01T09:00:00Z');
```

On PostgreSQL, MySQL and the others the foreign-key graph is in `information_schema`
(`table_constraints`, `key_column_usage`, `referential_constraints`); SQLite has
`PRAGMA foreign_key_list`. This script prints, for every table, its row count and the tables
it points at:

<!-- test: guide-relational/inventory.py -->
```python
"""Inventory of the source: each table, its rows, and the tables its foreign keys point at."""

import sqlite3

src = sqlite3.connect("source.db")
for (table,) in src.execute("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").fetchall():
    rows = src.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]
    refs = {}  # parent table -> the columns that point at it
    for _id, _seq, parent, col, _to, *_ in src.execute(f"PRAGMA foreign_key_list({table})"):
        refs.setdefault(parent, []).append(col)
    points = "; ".join(f"{p}({', '.join(c)})" for p, c in sorted(refs.items())) or "none"
    print(f"{table}: {rows} rows, points at: {points}")
```

<!-- test: guide-relational/01-inventory.sh -->
```sh
python3 -c 'import sqlite3; sqlite3.connect("source.db").executescript(open("source.sql").read())'
python3 inventory.py | tee inventory.txt
```

<!-- test: guide-relational/01-inventory.out -->
```text
customer: 2 rows, points at: none
order_line: 4 rows, points at: orders(customer_id, no); product(sku)
orders: 3 rows, points at: customer(customer_id)
product: 2 rows, points at: none
wishlist: 1 rows, points at: customer(customer_id); product(sku)
```

Also write down **the queries the application runs** (from the code, and from the database's
statement statistics: `pg_stat_statements` on PostgreSQL, the performance schema on MySQL).
The queries decide the aggregates more than the tables do: a query that joins `customer`,
`orders` and `order_line` for one customer says that those three belong together.

**Check:** you have a list of tables with their parents, and a list of the ten or twenty
queries that carry the traffic, each with the table it starts from.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, inventory our source database: every table with its row count, its foreign keys and the tables they point at, and the ten to twenty queries that carry the traffic (from the code and from the database's statement statistics), each with the table it starts from. Write it to docs/migration/inventory.md and run a script that prints the foreign-key graph so I can check it against the schema.
    ```

## 3. Choose roots, children and references

What this step does: it decides which table is a root, which are children, and which stay
separate and are referred to. Why it matters: an aggregate is read in one call and is the unit
the profiles grant, so a wrong boundary shows up everywhere afterwards. Walk the foreign keys
and ask, for each table, **whose is this row?**

| The table is... | It becomes | The foreign key to the parent |
|---|---|---|
| owned by one parent row and read with it (orders of a customer, lines of an order, accounts and their entries) | a **`child`** type of the parent | disappears: the position in the tree says it. The child's own key is its key, often with a sort part (`Order [placed: timestamp desc, no: int32]`: newest first) |
| referred to by many and owned by none (products, merchants, currencies) | an **`aggregate`** of its own | the referring column becomes a **`ref Target`** field, checked on write: it must name an existing record |
| a lookup of a few fixed values (a status code) | an **`enum`** | the column becomes an enum field: programs say the name, the stored value is the code |
| a many-to-many link (wishlist) | a **child** of the side that reads it, whose key is a `ref` to the other side (`child Wish [product: ref Product]`) | the pair of keys becomes the child's key: the parent's, and the `ref` as a key part (the other side's key stored once; its target is a root with one string key) |
| a column you search by (`email`) | an **`index`** | `unique` when the column is unique |
| a nullable column | an **`optional`** field | `NULL` is loaded as `null` or left out; `NOT NULL` columns stay required |

Then apply four tests.

1. **Read together?** Rows read with their parent in one request belong under it. Rows read
   alone (a product page) do not.
2. **Changed together?** By default a transaction writes within one aggregate record, so rows
   that must change together in the ordinary case belong to one aggregate. A transaction over
   several records is possible with `txn scope cross` in a profile ([step 11](#11-security-profiles),
   and the [bank tutorial](guide-bank.md#5-one-acid-transfer-between-customers)); it is not a reason
   to merge customers.
3. **Contended?** Rows that many writers change independently (a product's stock) belong to
   aggregates of their own, so writers do not queue on one record. A "hot" parent is the
   usual cost of nesting too much.
4. **Bounded?** Keep an aggregate to what one request reads: thousands of nodes, not millions.
   A long history (entries of an account) is a child with a descending time key, read in pages
   (`range` grants), not a column of an array. See [design pitfalls](design-pitfalls.md).

For the shop: `customer` is the root; `orders` and `order_line` are owned and read with it;
`product` is shared by everything and stays an aggregate of its own; `wishlist` is a link, a
child of the customer that holds a `ref` to the product; `status` has two codes, an enum;
`email` is unique and searched by, an index; `phone` may be NULL, an optional field.

### The schema, every part explained

<!-- test: guide-relational/shop.olv -->
```text
schema shop version 1

aggregate Product {
  key sku: string(16)
  title: string(80)
  price: decimal(12,2)
}

aggregate Customer {
  key id: int32
  name:  string(80)
  email: string(120)
  phone: string(20) optional

  child Order [placed: timestamp desc, no: int32] unique {
    status: enum { open = "O", shipped = "S" }
    total:  decimal(12,2)

    child Line [line: int16] unique {
      product:  ref Product
      quantity: int32
      price:    decimal(12,2)
    }
  }

  child Wish [sku: string(16)] unique {
    product: ref Product
    added:   timestamp
  }
}

index customer_by_email on Customer(email) unique

profile loader for service "loader" {
  txn scope aggregate
  insert Product
  insert Customer
  insert Customer/{id}/Order
  insert Customer/{id}/Order/{o}/Line
  insert Customer/{id}/Wish
  update Product/{sku}
  update Customer/{id}
  update Customer/{id}/Order/{o}
  update Customer/{id}/Order/{o}/Line/{l}
  update Customer/{id}/Wish/{s}
}

profile verify for service "verify" {
  consistency strong
  get  Product/{sku}
  list Product limit 1000
  get  Customer/{id}/**
  list Customer limit 1000
  lookup customer_by_email -> Customer
}

profile shop for service "shop" {
  get    Product/{sku}
  get    Customer/{id}/**
  list   Customer/{id}/Order limit 50
  lookup customer_by_email -> Customer
  insert Customer/{id}/Order
  insert Customer/{id}/Order/{o}/Line
  update Customer/{id}/Order/{o} fields(status, total)
}

profile reports for service "reports" {
  mask Customer.email partial(4)
  list Customer limit 100
  list Customer/{id}/Order limit 100
  list Customer/{id}/Order/{o}/Line limit 100
}

profile sync for service "sync" {
  watch Customer/*/Order
}
```

Every element, once:

| Element | Means |
|---|---|
| `schema shop version 1` | the name and the version of this file. Every change to a deployed schema raises the version ([changing a schema](schema-language.md#changing-a-schema)) |
| `aggregate Customer { ... }` | a root type: records with no parent, each stored with everything under it |
| `key id: int32` | the record's key, a typed value the caller names in the path (`Customer/1`) |
| `name: string(80)` | a field: name and type. In stored data a field is identified by a [number](schemas.md#field-numbers) that the lock file keeps: the name may change later (`renamed from`), the number never. `string(80)` is text of at most 80 characters, `text` unbounded text, `decimal(12,2)` an exact number of 12 digits with 2 after the point (`NUMERIC(12,2)`), `int32` and `int16` whole numbers, `timestamp` a UTC instant |
| `optional` | the field may hold no value, as a nullable column: SQL shows NULL, the clients show `None`/`null`/`Optional` |
| `child Order [placed: timestamp desc, no: int32] unique { ... }` | a type that lives under its parent. The brackets are its **key parts**, in order; `desc` sorts that part newest first; `unique` says that the key parts identify one record (a type without `unique` may hold several records with the same key) |
| `enum { open = "O", shipped = "S" }` | named values with the stored codes. The API and the profiles say `open`; storage and the SQL projection hold `O` |
| `ref Product` | a field that holds the key of a `Product`; a write is refused unless that product exists |
| `index customer_by_email on Customer(email) unique` | a lookup: find the customer by e-mail; `unique` refuses a second customer with the same e-mail |
| `profile loader for service "loader" { ... }` | what the caller whose key has the principal `loader` may do. **Everything not granted is refused (403)** |
| `txn scope aggregate` | a transaction of this profile writes within one aggregate record (the default) |
| `insert PATH`, `update PATH`, `get PATH`, `list PATH limit N`, `lookup INDEX -> Type`, `watch PATH` | grants. `{id}` stands for one key the caller names, `*` for any key, `/**` for everything under a record |
| `fields(...)` | only these fields may be changed (or are shown) |
| `mask Customer.email partial(4)` | the caller sees only the last four characters, the others as `*` |
| `consistency strong` | reads see every committed write |

The full language is in [the schema language](schema-language.md). Check the file; the first
command checks the language, the second that every grant is served by a key range or an index
and not by a scan of everything:

<!-- test: guide-relational/02-check.sh -->
```sh
oliviadb schema check shop.olv
oliviadb profile check shop.olv
```

A `phone` that is NULL in the source becomes **absent**, and the SQL projection shows NULL, so
`phone IS NULL` and `LEFT JOIN` work as before. Making a required field optional later is
allowed; the other way is refused until every record has a value. A source column that is not
NULL stays required: a load that omits it is refused with 422, which is what you want.

### Convert the DDL to a draft

`oliviadb schema import-ddl` reads `CREATE TABLE`, `CREATE [UNIQUE] INDEX` and `ALTER TABLE ... ADD`
of keys, and writes a `.olv` draft on standard output (or a JSON object with `schema`, `olv`,
`notes` and `refused` when `--json` is given). It decides nothing about your access
(it writes no profile) and nothing about the four tests; it applies the rules below, and
puts every choice it made and everything it did not carry at the top of the file as `// note:` and
`// refused:` comments (and the refusals on standard error, exit code 3).

<!-- test: schema-import-ddl/shop.sql -->
```sql
CREATE TABLE customer (id INTEGER PRIMARY KEY, name VARCHAR(80) NOT NULL, phone TEXT);
CREATE TABLE orders (customer_id INTEGER NOT NULL REFERENCES customer(id), no INTEGER NOT NULL,
                     status TEXT NOT NULL CHECK (status IN ('O', 'S')), total NUMERIC(18,2) NOT NULL,
                     PRIMARY KEY (customer_id, no));
CREATE TABLE note (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customer(id) ON DELETE CASCADE, body TEXT NOT NULL);
```

<!-- test: schema-import-ddl/01-import.sh -->
```sh
oliviadb schema import-ddl shop.sql --name shop > draft.olv
oliviadb schema check draft.olv
```

The draft has `Customer` with the child `Orders [no: int32]` (the foreign key that covers the
start of the key makes the child), `status` as an enum, `phone` as `optional`, and `Note` as an
aggregate of its own whose `customer_id` is `optional` and `ref Customer on delete cascade`.

| In the DDL | In the draft |
|---|---|
| a primary key | the aggregate's `key`; a table with no primary key may use a `UNIQUE` key of `NOT NULL` columns (noted), else it is refused |
| a foreign key to the whole key of another table, covering the first columns of this table's primary key | this table is a child of that one; the other key columns are the child's key; the foreign key columns are the parent's key and are not repeated. When the key is `ON DELETE RESTRICT`, `ON DELETE NO ACTION` or omits `ON DELETE` (SQL default `NO ACTION`, which refused deleting a parent while children existed), a note says that deleting the parent now deletes its contained children and how to keep the refusal (the schema language has no `on delete restrict` on a contained `child`: make it its own root aggregate with `ref <Parent> on delete restrict` or check in the transaction) |
| any other single-column foreign key to a one-column key of a root table | a `ref` field; `ON DELETE CASCADE` is `on delete cascade`, `SET NULL` is `on delete keep` (noted), `RESTRICT`, `NO ACTION` and the default are `restrict`, which also refuses when a cascade would remove the referring record ([schema language](schema-language.md#a-delete-that-removes-several-records); noted where the tables allow it) |
| a composite foreign key that is not the owner, or one to a child table | plain columns (noted): a `ref` is one column to the one-column key of a root |
| `NOT NULL`, a primary key column | a required field; every other column is `optional`, so `NULL` is absence |
| `CHECK (c IN ('a','b'))` or `c = 'a' OR c = 'b'` on a text column | an `enum` whose members are the values (they must be names) |
| `UNIQUE`, `CREATE [UNIQUE] INDEX` | an `index`; refused over a nullable column (an index part must be required, issue 217) and when it includes the owning foreign key's column |
| `INTEGER`, `BIGINT`, `SMALLINT`, `BOOLEAN`, `VARCHAR(n)`, `TEXT`, `NUMERIC(p,s)`, `DATE`, `TIMESTAMP`, `REAL`/`DOUBLE`, `UUID`, `BYTEA(n)` | `int32`, `int64`, `int16`, `bool`, `string(n)`, `text` (`string(64)` in a key), `decimal(p,s)`, `date`, `timestamp`, `float64`, `string(36)`, `bytes(n)` |

Refused, and listed: `NUMERIC` without precision (give `--numeric 18,2`), types with no
OliviaDB type (`TIME`, `INTERVAL`, arrays, `MONEY`), every other `CHECK`, partial and expression
indexes, views, triggers, sequences and functions. Defaults and auto-increment are not carried
(noted): the application or the load gives the values. `INSERT` and `COPY` data are not read
(use [`oliviadb import`](operations.md#export-and-load-data-in-bulk)). The importer checks its
own result with the rules of `schema check` and lists what fails.

Read the draft and decide what the tests of the previous step decide: whether a child that
the foreign key made should be its own aggregate (a large, contended or separately read table),
and which `ref`s you want. Then add the profile.

**Check:** both commands exit 0. If `profile check` says `paths scan without declaring scan`,
a grant would read a whole type: add a `limit`, a key, or an index.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, take db/schema.sql and propose aggregates: which tables are roots, children (with key parts and sort order), references, enums, indexes and optional fields, and for each decision the reason from the four tests (read together, changed together, contended, bounded). Write schema/app.olv, and run `oliviadb schema check` and `oliviadb profile check` on it until both pass. Start from `oliviadb schema import-ddl db/schema.sql` and review its draft against those tests.
    ```

## 4. Generate typed clients

What this step does: it generates, from the schema and one profile, code in your language with a
model per record type, typed keys and the profile's grants in the types. Why: an operation
the profile does not grant does not compile (Rust, Java, TypeScript) or does not type-check
(Python), so a missing grant shows up in the build and not in production. Install the client
of your language, then generate for the profile of each service:

=== "Python"

    Python 3.10 or later:

    ```sh
    pip install oliviadb
    oliviadb codegen shop.olv --lang python --profile shop --api 2 --out .
    ```

=== "Java"

    Java 17 or later; Maven dependency `com.olivia-db:oliviadb-client` (version in
    [step 5 of Get started](applications.md#install-the-client)):

    ```sh
    oliviadb codegen shop.olv --lang java --profile shop --api 2 --out src
    ```

=== "TypeScript"

    Node.js 22.18 or later:

    ```sh
    npm install @olivia-db/client
    oliviadb codegen shop.olv --lang ts --profile shop --api 2 --out .
    ```

=== "Rust"

    ```sh
    cargo add oliviadb
    oliviadb codegen shop.olv --lang rust --profile shop --api 2 --out shop-app
    ```

Generate again whenever the schema changes; the generated code is checked in or built in your
pipeline. What it contains, per language, and how to add it to a project:
[typed clients](typed-clients.md).

**Thread-safety and lifecycle (every language).** A `Db` (the typed handle) is **thread-safe
and made once per process**: create one client at start, give the same `Db` to every thread or
request handler, close the native client at shutdown. Do not make a client per request and do not
pool them. A transaction is not an object you keep: `txn` collects one inside your function and
sends it when the function returns. A change stream belongs to one thread. The table per
language is in [typed clients](typed-clients.md#concurrency-and-lifecycle) and [SDKs](sdks.md#concurrency-and-lifecycle).

The generator check:

<!-- test: guide-relational/03-codegen.sh -->
```sh
oliviadb schema lock shop.olv   # the field numbers: commit shop.lock with the schema
oliviadb codegen shop.olv --lang python --profile shop --api 2 --out .
ls shop_shop_v2.py
oliviadb codegen shop.olv --lang python --profile loader --api 2 --out . > /dev/null
```

**Check:** the generated module exists and your project builds.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, generate the typed client for the profile of each of our services with `oliviadb codegen` in our language, add it to the build so it is regenerated when schema/app.olv changes, create one shared client per process and close it at shutdown, and replace the first repository function (a customer with orders and lines) with the typed tree read. Show that a call the profile does not grant does not compile or type-check.
    ```

## 5. Start a server

What this step does: it starts a server with the schema and one API key per caller. Why one
key per caller: the key's **principal** selects the profile, so the loader, the shop and the
verifier each get exactly their grants. The server keeps only the SHA-256 of a key
(`oliviadb-server --hash-key`), so a key is secret on your side only.

<!-- test: guide-relational/04-run.sh -->
```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
(umask 077; for k in loader verify shop sync loader-sdk verify-sdk; do openssl rand -hex 24 > key-$k; done
 printf 'reports-secret\n' > reports-password)
h() { oliviadb-server --hash-key - < "key-$1"; }
cat > config.json <<EOF2
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"}, "schema": "shop.olv",
 "api_keys": [
  {"sha256": "$(h loader)",     "tenant": "shop",     "principal": "loader",  "scopes": ["read", "write"]},
  {"sha256": "$(h verify)",     "tenant": "shop",     "principal": "verify",  "scopes": ["read"]},
  {"sha256": "$(h shop)",       "tenant": "shop",     "principal": "shop",    "scopes": ["read", "write"]},
  {"sha256": "$(h sync)",       "tenant": "shop",     "principal": "sync",    "scopes": ["read"]},
  {"sha256": "$(h loader-sdk)", "tenant": "shop-sdk", "principal": "loader",  "scopes": ["read", "write"]},
  {"sha256": "$(h verify-sdk)", "tenant": "shop-sdk", "principal": "verify",  "scopes": ["read"]}],
 "sql": {"listen": "127.0.0.1:5433",
         "users": [{"name": "report", "password": "$(oliviadb-sql-server --scram < reports-password)",
                    "tenant": "shop", "principal": "reports"}]}}
EOF2
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

The members used, in the order of the file:

| Key | Means |
|---|---|
| `listen` | the HTTPS address of the network API |
| `native_listen` | the native protocol over TLS, which the typed clients use (default port 7655) |
| `dir` | where the server keeps everything: this is the database |
| `tls` | `cert` and `key` files; use your own certificate in production |
| `schema` | the `.olv` file the server serves, with its profiles |
| `api_keys[]` | `sha256` of the key, its `tenant` (a separate keyspace; two tenants never see each other's records; the exception is an `admin` key, which [works for the whole server](identity-access.md#admin-keys)), `principal` (names the profile) and `scopes`: **the key's scopes** (`read`, `write` for writes, `admin` for operators), not to be confused with the schema's profiles |
| `sql` | switches the SQL projection on ([step 10](#10-keep-sql-for-reports)); leave it out to turn it off |

Every member: [run the server](run.md#start-the-binary-with-a-configuration) and
[network API](network-api.md#authentication).

**Check:** `/readyz` printed `{"status":"ok"}` above. The script stops with an error if it did not.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start a local OliviaDB server for schema/app.olv with TLS and one API key per caller (loader, verifier, each service), keeping only the keys' SHA-256 in the configuration and the keys in files with mode 600. Turn on the SQL projection with one reporting user. Show that /readyz answers before anything else runs, and list each key's principal and the profile it selects.
    ```

## 6. Move the data

What this step does: it copies the rows into aggregates. Why a plan is needed: the load has
three requirements that a plain copy does not give you: **order** (a `ref` must name an existing
record, so products go before the customers' lines), **atomicity per record** (one customer with
all its orders and lines is one transaction, so a failed load leaves no half customer), and
**resumability** (a load of millions of rows will be interrupted).

What exists today, and what does not:

| Tool | Does | Use it for |
|---|---|---|
| a **loader in your language** on the typed or the untyped client (below) | reads the source and writes with `POST /v1/txn`, one transaction per customer tree | transformations that need code (merging columns, computed fields), the first load |
| **`oliviadb import`** over HTTPS ([operations](operations.md#export-and-load-data-in-bulk)) | loads NDJSON, one tree per line, `--mode insert` or `put`, `--parallel N`, `--resume FILE` | the bulk load, interruptible and idempotent; also the catch-up |
| **`oliviadb bulk load`** on the server's local socket | NDJSON, CSV or Parquet with an `admin` key and `txn scope cross` | very large loads on the server's machine |
| **`oliviadb migrate`** | versioned **schema and data steps inside OliviaDB** ([data migrations](migrations.md)) | what comes **after** the cut-over: a field changes type, a value is computed again. It does **not** read a relational database |
| automatic DDL to `.olv` | `oliviadb schema import-ddl`, a reviewed draft | [convert the DDL](#convert-the-ddl-to-a-draft) |
| Liquibase or Flyway integration | the Java libraries `oliviadb-liquibase` (change types `deploySchema` and `backfillField`, the changelog history kept in OliviaDB) and `oliviadb-flyway` (Java migrations `DeploySchemaMigration` and `BackfillMigration`; Flyway's history stays in its JDBC database) deploy OliviaDB schemas and backfills; neither reads your relational source or converts its SQL migrations | keep them running on the source until phase 5; then the schema's history lives in the `.olv` file and `oliviadb migrate` steps ([step 13](#13-operate-it)), or in a Liquibase or Flyway project that calls the libraries |

#### Liquibase on the OliviaDB side

The page [Liquibase](liquibase.md) has a complete example.

`com.olivia-db:oliviadb-liquibase` (Java 17 or later; Liquibase is a `provided` dependency, so you
bring it) is a Liquibase extension whose **target is OliviaDB**: a connection URL
`oliviadb:https://HOST:8443?caFile=...&schemaFile=...` with the API key as the password. It keeps
Liquibase's changelog lock and its history of run changesets in OliviaDB agent state (namespace
`liquibase` by default), so the application schema needs no extra aggregate, and it adds two change
types for XML, YAML or JSON changelogs:

* `deploySchema` takes a `.olv` file (`path`, or the text in `schema`), checks it
  (`oliviadb schema check`, and `oliviadb profile check` with `checkProfiles="true"`), plans it against
  the schema deployed before it (`oliviadb schema plan`), **refuses a breaking change** unless the
  changeset says `allowBreaking="true"`, then deploys it: `oliviadb schema apply` into a local store (`store`), and/or a replaced `schemaFile`, since no network call replaces the schema of a running server, so a restart picks it up.
* `backfillField` (`type`, `from`, `to`, and `onlyDefault`, `stepName`, `pageSize`, `concurrency`,
  `dryRun`) copies one field to another in guarded transactions and records its progress as
  `oliviadb migrate` does ([data migrations](migrations.md)).

Rollback is refused for both. The extension does not read a relational source and does not translate
SQL changelogs: keep the source's own Liquibase until the cut-over, then use it for the OliviaDB
side. The attributes, the connection properties and the lock's behaviour are in the extension's
README in the `oliviadb-java` repository.

The extension is compiled against Liquibase 4.33.0, the oldest version supported, and works with
4.33.0 and 5.0.5. Liquibase up to and including 5.0.4, the 4.x line too, is in the affected range of
the advisory
[GHSA-gwgq-2w5j-4vrf](https://github.com/liquibase/liquibase/security/advisories/GHSA-gwgq-2w5j-4vrf),
which matters when you run changelogs or snapshots that you did not write or review. It is fixed in
5.0.5, which we recommend. Liquibase 4.x is under the Apache License 2.0; from 5.0 on it is under
FSL-1.1-ALv2 ([Liquibase](https://www.liquibase.com/blog/liquibase-community-for-the-future-fsl)).
The choice of the version is yours.

The Flyway module `oliviadb-flyway` deploys schemas the same way (`DeploySchemaMigration`) and backfills
(`BackfillMigration`), through a `SchemaDeployer`; the usual one, the `CliSchemaDeployer` of
`oliviadb-liquibase`, runs the `oliviadb` command line (the executable named `oliviadb` on the `PATH`, or the path
you give its builder), so the CLI must be installed where the migration runs. The schema baseline a deploy is
planned against is kept in OliviaDB agent state under the key's principal (namespace `["flyway", "schema"]`,
key `current`), so a migration run with another key does not see it. Flyway's own history stays in a JDBC database
(H2, SQLite or your relational one).

A backfill into a field that the same run adds needs a restart between the two: the running server keeps the old
schema until it is restarted on the file the deploy wrote, and the backfill fails with `no field ... (deploy the
schema that adds it first ...)`. Run the schema changes, restart, then the backfill: Flyway with
`.target("<schema version>")` for the first run; Liquibase with contexts, or two changelogs. A failed Flyway
migration must be cleared with `repair` before the next run. The deployer's `afterDeploy` hook is the place to
restart from the program itself.

### 6a. Write NDJSON from the source

Write one **tree per line**: `path` and `fields` of the root, and `children` by type. A
decimal is a **string with its scale** (never a float), a timestamp is `YYYY-MM-DDTHH:MM:SSZ`,
an enum is its name. A child's path ends with its key parts, separated by commas, in the
order of the brackets (`Order/2026-11-02T10:00:00Z,1`). Referenced aggregates go in their own
file, loaded first:

<!-- test: guide-relational/export.py -->
```python
"""Write the source as NDJSON for `oliviadb import`: products first (lines refer to them), then
one customer tree per line."""

import json
import sqlite3
from decimal import Decimal

src = sqlite3.connect("source.db")
STATUS = {"O": "open", "S": "shipped"}

def money(v):
    """An exact decimal string with the schema's scale: never write a float."""
    return str(Decimal(str(v)).quantize(Decimal("0.01")))

with open("products.ndjson", "w") as f:
    for sku, title, price in src.execute("SELECT sku, title, price FROM product ORDER BY sku"):
        f.write(json.dumps({"path": f"Product/{sku}", "fields": {"title": title, "price": money(price)}}) + "\n")

with open("customers.ndjson", "w") as f:
    for cid, name, email, phone in src.execute("SELECT id, name, email, phone FROM customer ORDER BY id").fetchall():
        fields = {"name": name, "email": email}
        if phone is not None:           # NULL becomes an absent optional field
            fields["phone"] = phone
        orders = []
        for no, placed, status, total in src.execute(
                "SELECT no, placed, status, total FROM orders WHERE customer_id = ? ORDER BY no", (cid,)).fetchall():
            lines = [{"path": f"Customer/{cid}/Order/{placed},{no}/Line/{line}",
                      "fields": {"product": sku, "quantity": qty, "price": money(price)}}
                     for line, sku, qty, price in src.execute(
                         "SELECT line, sku, quantity, price FROM order_line WHERE customer_id = ? AND no = ? ORDER BY line",
                         (cid, no))]
            orders.append({"path": f"Customer/{cid}/Order/{placed},{no}",
                           "fields": {"status": STATUS[status], "total": money(total)}, "children": {"Line": lines}})
        wishes = [{"path": f"Customer/{cid}/Wish/{sku}", "fields": {"product": sku, "added": added}}
                  for sku, added in src.execute("SELECT sku, added FROM wishlist WHERE customer_id = ?", (cid,))]
        f.write(json.dumps({"path": f"Customer/{cid}", "fields": fields,
                            "children": {"Order": orders, "Wish": wishes}}) + "\n")
```

### 6b. Import

<!-- test: guide-relational/05-import.sh -->
```sh
python3 export.py
imp() { oliviadb import --server https://localhost:8443 --ca-file server.pem --key-file key-loader "$@"; }
imp --in products.ndjson --mode insert
imp --in customers.ndjson --mode insert --parallel 4 --resume customers.resume | tee import1.txt
grep -q 'imported 2 of 2' import1.txt
# The same command again, as after an interruption: committed lines are skipped, nothing is duplicated.
imp --in customers.ndjson --mode insert --parallel 4 --resume customers.resume | tee import2.txt
grep -q 'skipped 2' import2.txt
```

| Switch | Means |
|---|---|
| `--server URL`, `--ca-file FILE` (`--ca` is the same; the variable `OLIVIADB_CA_FILE` is the default) | the server, and the certificate to trust |
| `--key-file FILE` | the API key (`-`: standard input; or the variable `OLIVIADB_KEY`); the loader's key, whose profile may only insert and update |
| `--in FILE` | the NDJSON file; each line is one aggregate-scoped transaction |
| `--mode insert\|put` | `insert` answers 409 for an existing record; `put` inserts or updates, so it can be run again |
| `--parallel N` | 1 to 64 concurrent workers; raise it step by step and watch for 429 |
| `--resume FILE` | records the committed lines; a second run skips them. The input's checksum is recorded, so a changed file is refused |

A line the server refuses (403, 409, 422) is reported with its line number, path and status, does
not stop the others, and makes the command exit 3. Answers 429, 502, 503 and 504 are retried
with a doubling wait; 409 and 422 never are. Keep each line under the request limit (4 MiB by
default, [limits](limits.md)); a customer with more nodes than that is loaded as several lines.

### 6c. The same load in code

When the load needs code, write it against the client. This one uses the source tables
directly and the native client; it loads a second tenant, so the next step can compare both:

<!-- test: guide-relational/load.py -->
```python
"""Load the relational database (SQLite here: any DB-API driver reads the same way) into
OliviaDB: products first (lines refer to them), then one transaction per customer with its
orders, lines and wishes."""

import os
import sqlite3
from decimal import Decimal

from oliviadb.native import NativeClient

STATUS = {"O": "open", "S": "shipped"}
src = sqlite3.connect("source.db")
key = open("key-loader-sdk").read().strip()

def money(v):
    return str(Decimal(str(v)).quantize(Decimal("0.01")))

with NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=os.environ["OLIVIADB_CA_FILE"]) as db:
    for sku, title, price in src.execute("SELECT sku, title, price FROM product"):
        db.write("POST", f"Product/{sku}", {"fields": {"title": title, "price": money(price)}})
    for cid, name, email, phone in src.execute("SELECT id, name, email, phone FROM customer ORDER BY id").fetchall():
        fields = {"name": name, "email": email, **({"phone": phone} if phone is not None else {})}
        ops = [{"op": "insert", "path": f"Customer/{cid}", "fields": fields}]
        for no, placed, status, total in src.execute(
                "SELECT no, placed, status, total FROM orders WHERE customer_id = ?", (cid,)).fetchall():
            order = f"Customer/{cid}/Order/{placed},{no}"
            ops.append({"op": "insert", "path": order, "fields": {"status": STATUS[status], "total": money(total)}})
            for line, sku, qty, price in src.execute(
                    "SELECT line, sku, quantity, price FROM order_line WHERE customer_id = ? AND no = ?", (cid, no)):
                ops.append({"op": "insert", "path": f"{order}/Line/{line}",
                            "fields": {"product": sku, "quantity": qty, "price": money(price)}})
        for sku, added in src.execute("SELECT sku, added FROM wishlist WHERE customer_id = ?", (cid,)):
            ops.append({"op": "insert", "path": f"Customer/{cid}/Wish/{sku}", "fields": {"product": sku, "added": added}})
        db.txn({"ops": ops})  # all of the customer, or nothing
print("loaded")
```

<!-- test: guide-relational/06-load-sdk.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 load.py
```

The client calls: `NativeClient.connect_tls(host, port, "token", key, ca_file=...)` opens one
connection over TLS (make **one per process** and share it, close it at exit: the `with`
block); `db.write(method, path, body)` writes one record; `db.txn({"ops": [...]})` sends the
operations as **one transaction, all or none**, and raises `OliviaDbError` (with the HTTP status
in `.status`) when the server refuses. A request that fails with 409 means the record exists:
catch it around the call to resume a load that stopped midway.

### 6d. Catch up what changed during the load

A bulk load takes time and the source keeps changing. After it:

1. **Take a marker** on the source before you start the bulk load (a timestamp, an LSN, a
   sequence number, or an `updated_at` column).
2. When the load is done, **export the rows changed since the marker** into a second NDJSON file,
   in the same shape as above, and import it with `--mode put` (a record that exists is updated,
   a new one is inserted). `put` needs `insert` and an `update` that may change every field in
   the loader's profile, which the schema above grants.
3. Repeat until the file is small, then do it once more at the moment of the switch.

Rows **deleted** in the source are not in a "changed since" export: use a tombstone column or
your database's change log, and apply the deletes with `DELETE`. OliviaDB has no reader for a
relational database's change log; use what your database offers (logical decoding,
binlog readers, a CDC tool) and write the lines in the shape above.

<!-- test: guide-relational/07-catchup.sh -->
```sh
# A change on the source after the load: Alan gets a phone number, and a new customer is added.
python3 - <<'PY'
import sqlite3
s = sqlite3.connect("source.db")
s.execute("UPDATE customer SET phone = '+44 20 7946 0001' WHERE id = 2")
s.execute("INSERT INTO customer VALUES (3, 'Grace Hopper', 'grace@example.org', NULL)")
s.commit()
PY
python3 export.py          # a real catch-up exports only the rows changed since the marker
imp() { oliviadb import --server https://localhost:8443 --ca-file server.pem --key-file key-loader "$@"; }
imp --in customers.ndjson --mode put --parallel 4 | tee catchup.txt
grep -q 'imported 3 of 3' catchup.txt
# The second tenant is brought to the same state by the loader in code (put is not used there):
OLIVIADB_CA_FILE=$PWD/server.pem python3 - <<'PY'
import os
from oliviadb.native import NativeClient
key = open("key-loader-sdk").read().strip()
with NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=os.environ["OLIVIADB_CA_FILE"]) as db:
    db.write("PATCH", "Customer/2", {"fields": {"phone": "+44 20 7946 0001"}})
    db.write("POST", "Customer/3", {"fields": {"name": "Grace Hopper", "email": "grace@example.org"}})
PY
```

**Check:** `import` printed `imported 2 of 2` for customers, and the second run
`skipped 2`. The next step proves the content.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, write the exporter for our source database in tools/export_ndjson.py: referenced tables first, then one customer tree per line, decimals as exact strings, NULL columns left out. Load it with `oliviadb import --mode insert --parallel 4 --resume`, kill the import half way, run it again, and show that the counts match the source. Then write the catch-up: export the rows changed since a marker and import them with `--mode put`, and say how deletes are applied.
    ```

## 7. Prove the two databases agree

What this step does: it compares OliviaDB with the source **with the source's own answers**,
never with OliviaDB's earlier output. Why: a loader that is wrong the same way every time looks
right when you compare it with itself. Three levels: counts, sums, whole records.

<!-- test: guide-relational/compare.py -->
```python
"""Compare OliviaDB with the source: counts per table, sums of amounts, and every customer as a
whole record, read both ways (SQL on the source, one tree read on OliviaDB)."""

import os
import sqlite3
import sys
from datetime import datetime
from decimal import Decimal

from oliviadb.native import NativeClient

src = sqlite3.connect("source.db")
D = Decimal

def ts(s):
    """A timestamp as an instant: the server writes microseconds (`...:00.000000Z`), the source
    wrote whole seconds; both are the same moment."""
    return datetime.fromisoformat(s.replace("Z", "+00:00"))

def sql_customer(cid):
    """A customer as the source holds it, in the shape of a tree read."""
    name, email, phone = src.execute("SELECT name, email, phone FROM customer WHERE id = ?", (cid,)).fetchone()
    orders = []
    for no, placed, status, total in src.execute(
            "SELECT no, placed, status, total FROM orders WHERE customer_id = ? ORDER BY placed DESC", (cid,)).fetchall():
        lines = [(line, sku, qty, D(str(price)).quantize(D("0.01"))) for line, sku, qty, price in src.execute(
            "SELECT line, sku, quantity, price FROM order_line WHERE customer_id = ? AND no = ? ORDER BY line", (cid, no))]
        orders.append((no, ts(placed), {"O": "open", "S": "shipped"}[status], D(str(total)).quantize(D("0.01")), lines))
    wishes = sorted(src.execute("SELECT sku FROM wishlist WHERE customer_id = ?", (cid,)).fetchall())
    return {"name": name, "email": email, "phone": phone, "orders": orders, "wishes": [w[0] for w in wishes]}

def olv_customer(tree):
    """The same shape, from one tree read."""
    kids = tree.get("children", {})
    orders = [(o["key"]["no"], ts(o["key"]["placed"]), o["fields"]["status"], D(o["fields"]["total"]),
               [(ln["key"]["line"], ln["fields"]["product"], ln["fields"]["quantity"], D(ln["fields"]["price"]))
                for ln in o.get("children", {}).get("Line", [])])
              for o in kids.get("Order", [])]
    f = tree["fields"]
    return {"name": f["name"], "email": f["email"], "phone": f.get("phone") or None, "orders": orders,
            "wishes": sorted(w["key"]["sku"] for w in kids.get("Wish", []))}

def check(tenant_key_file):
    key = open(tenant_key_file).read().strip()
    with NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=os.environ["OLIVIADB_CA_FILE"]) as db:
        # 1. Counts: rows of each table against nodes of each type.
        products = db.get("Product", {"limit": "1000"}).to_json(True)["nodes"]
        assert len(products) == src.execute("SELECT COUNT(*) FROM product").fetchone()[0]
        customers = db.get("Customer", {"limit": "1000"}).to_json(True)["nodes"]
        assert len(customers) == src.execute("SELECT COUNT(*) FROM customer").fetchone()[0]
        n_orders = n_lines = 0
        total = D(0)
        for c in customers:
            cid = c["key"]["id"]
            tree = db.get(f"Customer/{cid}", {"tree": "true"}).to_json(False)
            # 3. Whole records: the same customer, field by field, both ways.
            assert olv_customer(tree) == sql_customer(cid), (cid, olv_customer(tree), sql_customer(cid))
            for o in tree.get("children", {}).get("Order", []):
                n_orders += 1
                total += D(o["fields"]["total"])
                n_lines += len(o.get("children", {}).get("Line", []))
        assert n_orders == src.execute("SELECT COUNT(*) FROM orders").fetchone()[0]
        assert n_lines == src.execute("SELECT COUNT(*) FROM order_line").fetchone()[0]
        # 2. Sums: money added up on both sides (exact decimals).
        assert total == D(str(src.execute("SELECT SUM(total) FROM orders").fetchone()[0])), total
        # The unique index finds the same customer the source's WHERE email = ? does.
        want = src.execute("SELECT id FROM customer WHERE email = 'alan@example.org'").fetchone()[0]
        hit = db.lookup("customer_by_email", {"key": "alan@example.org"}).nodes()[0].to_json("")
        assert hit["key"]["id"] == want
    return len(customers), n_orders, n_lines, total

# The source has grown since the first load (catch-up, step 6d): both tenants hold it.
sys.stdout.write("same answers: %s customers, %s orders, %s lines, total %s\n" % check("key-verify"))
sys.stdout.write("same answers (second tenant): %s customers, %s orders, %s lines, total %s\n" % check("key-verify-sdk"))
```

<!-- test: guide-relational/08-compare.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 compare.py
```

Read it as three nested checks: **counts** (rows of each table against nodes of each type),
**sums** (money added up on both sides with exact decimals), **whole records** (each customer
as the source holds it, and as one tree read returns it, field by field). Add the checks that
matter to you: the largest orders, the oldest rows, the rows with unusual characters, nulls,
the first and last key.

**Check:** the script prints two `same answers` lines and exits 0. Keep it: you will run it
again at the switch.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, write tools/compare.py: counts per table against nodes per type, sums of every money column with exact decimals, and every customer as a whole record read both ways (SQL on the source, one tree read on OliviaDB), plus the first and last key and a sample with unusual characters and NULLs. Compare with the source's answers, never with OliviaDB's earlier output. Run it and show its output.
    ```

## 8. Run old and new in parallel

What this step does: it runs the application against both databases at once, with the source
still the record. Why: the comparison above checks the data at one moment; the parallel run checks
**your queries and your writes** under real traffic, for as long as it takes to trust it.

There are two parts: **shadow reads** (every read goes to the source, and also to OliviaDB;
the answers are compared and every difference is logged; the caller gets the source's answer)
and **dual writes** (a write goes to the source first, then to OliviaDB; a failure on the
second is queued and replayed, never lost).

<!-- test: guide-relational/parallel.py -->
```python
"""A repository with two backends: the source (SQL) and OliviaDB. `primary` answers and is
written first; `secondary` is compared on reads and written second. Switching the two is the
cut-over."""

import os
import sqlite3
from datetime import datetime
from decimal import Decimal

from oliviadb import OliviaDbError
from oliviadb.native import NativeClient

D = Decimal
src = sqlite3.connect("source.db")
key = open("key-shop").read().strip()

def ts(s):
    """The server reads timestamps with microseconds; the source holds whole seconds."""
    return datetime.fromisoformat(s.replace("Z", "+00:00"))

class SqlRepo:
    def orders_of(self, cid):
        """(no, placed, total) newest first, with the lines as (line, sku, qty)."""
        out = []
        for no, placed, total in src.execute("SELECT no, placed, total FROM orders WHERE customer_id = ? ORDER BY placed DESC", (cid,)).fetchall():
            lines = [tuple(r) for r in src.execute("SELECT line, sku, quantity FROM order_line WHERE customer_id = ? AND no = ? ORDER BY line", (cid, no))]
            out.append((no, ts(placed), D(str(total)).quantize(D("0.01")), lines))
        return out

    def place_order(self, cid, no, placed, lines):
        total = sum(D(p) * q for _, _, q, p in lines)
        src.execute("INSERT INTO orders VALUES (?, ?, ?, 'O', ?)", (cid, no, placed, str(total)))
        for n, (line, sku, qty, price) in enumerate(lines):
            src.execute("INSERT INTO order_line VALUES (?, ?, ?, ?, ?, ?)", (cid, no, line, sku, qty, price))
        src.commit()

class OlvRepo:
    def __init__(self, db):
        self.db = db

    def orders_of(self, cid):
        tree = self.db.get(f"Customer/{cid}", {"tree": "true"}).to_json(False)
        return [(o["key"]["no"], ts(o["key"]["placed"]), D(o["fields"]["total"]),
                 [(ln["key"]["line"], ln["fields"]["product"], ln["fields"]["quantity"])
                  for ln in o.get("children", {}).get("Line", [])])
                for o in tree.get("children", {}).get("Order", [])]

    def place_order(self, cid, no, placed, lines):
        total = sum(D(p) * q for _, _, q, p in lines)
        order = f"Customer/{cid}/Order/{placed},{no}"
        ops = [{"op": "insert", "path": order, "fields": {"status": "open", "total": str(total.quantize(D("0.01")))}}]
        ops += [{"op": "insert", "path": f"{order}/Line/{line}", "fields": {"product": sku, "quantity": qty, "price": price}}
                for line, sku, qty, price in lines]
        try:
            self.db.txn({"ops": ops})
        except OliviaDbError as e:
            if e.status != 409:       # 409: it is there already (a replay): that is the goal
                raise

class Both:
    """Reads answered by `primary` and compared with `secondary`; writes to `primary`, then to
    `secondary`, and a failed second write goes to the outbox for replay."""

    def __init__(self, primary, secondary):
        self.primary, self.secondary = primary, secondary
        self.mismatches, self.outbox = [], []

    def orders_of(self, cid):
        a = self.primary.orders_of(cid)
        b = self.secondary.orders_of(cid)
        if a != b:
            self.mismatches.append(("orders_of", cid, a, b))
        return a

    def place_order(self, cid, no, placed, lines):
        self.primary.place_order(cid, no, placed, lines)
        try:
            self.secondary.place_order(cid, no, placed, lines)
        except Exception as e:      # the secondary may be down: the primary's write stands
            self.outbox.append((cid, no, placed, lines))

    def replay(self):
        todo, self.outbox = self.outbox, []
        for item in todo:
            self.secondary.place_order(*item)

with NativeClient.connect_tls("localhost", 7655, "token", key, ca_file=os.environ["OLIVIADB_CA_FILE"]) as db:
    sql, olv = SqlRepo(), OlvRepo(db)
    # Phase 2: the source is the record; OliviaDB is compared.
    app = Both(primary=sql, secondary=olv)
    for cid in (1, 2, 3):
        app.orders_of(cid)
    assert app.mismatches == [], app.mismatches
    # A write goes to both, and the next shadow read agrees.
    app.place_order(3, 1, "2026-12-01T09:00:00Z", [(1, "TEA-1", 2, "4.50")])
    assert app.orders_of(3)[0][2] == D("9.00") and app.mismatches == []
    # The secondary is down for one write: the primary's answer is unchanged, the write is queued.
    ok = olv.place_order
    olv.place_order = lambda *a: (_ for _ in ()).throw(ConnectionError("secondary down"))
    app.place_order(3, 2, "2026-12-02T09:00:00Z", [(1, "MUG-2", 1, "9.00")])
    assert len(app.outbox) == 1
    app.orders_of(3)
    assert len(app.mismatches) == 1          # the shadow read sees the gap: that is its job
    # It comes back: replay the outbox (a 409 on a record that is there already is success).
    olv.place_order = ok
    app.replay()
    olv.place_order(3, 2, "2026-12-02T09:00:00Z", [(1, "MUG-2", 1, "9.00")])   # again: 409 is success
    app.mismatches.clear()
    assert app.orders_of(3) and app.mismatches == [] and app.outbox == []
    # Phase 3: reads from OliviaDB. The source is now the one that is compared.
    flipped = Both(primary=olv, secondary=sql)
    assert flipped.orders_of(3) == sql.orders_of(3) and flipped.mismatches == []
print("parallel run: ok")
```

<!-- test: guide-relational/09-parallel.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 parallel.py
```

What to measure in the parallel period: the **number of mismatches per day** (aim for zero and
read every one: each is a bug in the loader, the model or the query), the **outbox length**, and
the time of the same read on both sides. Run it for as long as your risk calls for: a month-end
close and a peak day are worth including. A mismatch caused by a write the source took and the
outbox has not yet replayed is a delay, not a bug; a mismatch with an empty outbox is a bug.

**Check:** the script prints `parallel run: ok`; in production, the mismatch log is empty and the
outbox drains.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, add a repository wrapper to our service with a primary and a secondary backend: reads answered by the primary and compared with the secondary, every mismatch logged; writes to the primary then the secondary, a failed secondary write queued in an outbox and replayed idempotently. Write tests that make the secondary fail and show the mismatch, the replay and a clean log after it.
    ```

## 9. Switch reads, then writes, and roll back if needed

What this step does: it moves the record from the source to OliviaDB in the order that keeps
every phase undoable. Why reads first: a read cannot damage data, and a wrong read is found
by the comparison you still run.

| Phase | Reads from | Writes go to | OliviaDB is... | To roll back |
|---|---|---|---|---|
| 1. Load | source | source | filling | nothing to undo: drop the OliviaDB data |
| 2. Shadow | source (compared with OliviaDB) | source, then OliviaDB | a copy | stop writing to it |
| 3. Reads switched | **OliviaDB** (compared with the source) | source, then OliviaDB | the source of reads | flip the read setting back; the source is complete |
| 4. Writes switched | OliviaDB | **OliviaDB**, then the source | the record | flip both settings back: the source was written in the same request, so it is complete |
| 5. Retire | OliviaDB | OliviaDB | the only record | restore from OliviaDB's backup; the source is read-only for the weeks you keep it |

Each switch is **one setting** (an environment variable, a feature flag) that names the
primary: in the code above it is which repository is `primary`. Switch the settings one service
at a time, and watch the mismatch log and the error rate for a full business cycle before the
next phase.

**Phase 4 and the way back.** In phase 4 the source is written second. When you have confidence
you stop writing to it; from that moment the way back is **replaying OliviaDB's changes into
the source**. Keep that path ready before you stop dual writing: the change stream gives every
change in order with a position you store, `at least once`, so a consumer that applies
`insert`, `replace` and `delete` to the source rolls the source forward again:

<!-- test: guide-relational/10-changes.sh -->
```sh
# The sync principal may only watch orders; the stream is the same one a warehouse reads.
curl -fsS --cacert server.pem -G "https://localhost:8443/v1/changes" \
  -H "Authorization: Token $(cat key-sync)" \
  --data-urlencode 'path=Customer/*/Order' --data-urlencode 'from=start' --data-urlencode 'limit=100' \
  | python3 -c '
import json, sys
r = json.load(sys.stdin)
ops = [(c["op"], c["path"]) for c in r["changes"]]
print(len(ops), "changes; position", r["position"][:12] + "...")
assert any(op == "insert" and path.endswith(",1") for op, path in ops)
assert r["position"]'
```

The call is `GET /v1/changes?path=...&from=...&limit=...` ([change stream](network-api.md#change-stream-cdc)):
`from` is `start`, `now`, or the `position` of the last batch; a batch shorter than `limit`
means you are caught up; each record has a `key` that is the same on every copy, so a consumer
drops a record it has applied. The caller needs a `watch` grant (the `sync` profile above). For
a durable file instead of a loop of your own, the server can append the stream to a file
(`cdc_sinks`, same page).

!!! warning "Before phase 4"
    Run the comparison of step 7 again against the live source, rehearse the roll back once on
    a copy, and write down who decides, and on what signal, to go back.

**Check:** in phase 3 the comparison from step 7 passes against the live source; in phase 4
the change stream replays into a copy of the source and the comparison passes there too.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, add the switch to our service: environment variables READ_FROM and WRITE_TO with the values sql, both and olv. Write the runbook page for the on-call engineer: what to watch at each phase, the exact steps to roll back, and the consumer that replays OliviaDB's change stream (`GET /v1/changes`, stored position, drop a record whose key was applied) into a copy of the source. Rehearse the rollback on a copy and show the comparison passing there.
    ```

## 10. Keep SQL for reports

What this step does: it lets psql, JDBC and BI tools read the new data. Why: the reports your
organization already has should not be rewritten as part of the migration. OliviaDB's **SQL
projection** serves the aggregates as read-only tables over the PostgreSQL protocol:
each aggregate is a SQL **schema**, each node type a **table**, typed from the schema. The
SQL user reads as a principal, **under that principal's profile** (its masks and its rows), and
a database user gets nothing the profile does not grant. Writes stay with the network API.

The server of step 5 already has it on: the `sql` member of `config.json` (`listen`, and
`users[]` with `name`, `password` as a SCRAM-SHA-256 verifier made by
`oliviadb-sql-server --scram`, `tenant` and `principal`). To turn it off, leave the member out.

<!-- test: guide-relational/11-sql-listener.sh -->
```sh
# The listener answers the PostgreSQL protocol's SSL request with 'S' (TLS is available).
python3 - <<'PY'
import socket, struct
s = socket.create_connection(("127.0.0.1", 5433), timeout=5)
s.sendall(struct.pack("!ii", 8, 80877103))     # SSLRequest
print("SQL listener answers:", s.recv(1).decode())
PY
```

A session, as the `reports` profile allows it (`psql "host=127.0.0.1 port=5433 user=report dbname=oliviadb sslmode=require"`):

```sql
SELECT c.id, c.name, c.email, o.no, o.total
FROM customer.customer c JOIN customer."order" o ON o.customer_id = c.id
ORDER BY c.id, o.no;
```

Names: the schema `customer` is the aggregate, the table `order` the child type, `customer_id` the
parent's key, and an **enum shows its stored code** (`O`, `S`), which is what your existing
reports hold. The e-mail comes back masked, because the profile says `mask Customer.email
partial(4)`. The `psql` of the `postgres:16` image runs this session over TLS; the
[SQL projection page](sql.md) shows more of the same kind. Limits and the list of what SQL can do:
[SQL projection](sql.md#limits).

For **analytics across everything**, send the change stream to your warehouse
([change stream](network-api.md#change-stream-cdc), `cdc_sinks`) instead of querying through the
projection.

**Check:** `psql` connects as `report` and the e-mail column is masked.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, switch on the SQL projection in our server configuration with a reporting user whose principal has a read-only profile with masks, run our three most important report queries through psql against it, and show how the results differ from the source (enum codes, masked columns). Say which reports belong in the warehouse fed by the change stream instead.
    ```

## 11. Security profiles

What this step does: it gives each caller the least it needs. Why: the source database usually
had one application user with every right; the profile is where you stop that. One profile per
caller, written in the schema and enforced by the server for every protocol (HTTP, native, MCP,
SQL).

* `loader`: insert and update only. It is used for the load and the catch-up and then removed
  from the configuration.
* `verify`: reads only (records, listings and the e-mail lookup); used by the comparison.
* `shop`: what the service does in production: reads, inserts orders and lines, changes an
  order's `status` and `total` and nothing else.
* `reports`: lists with the e-mail masked, no writes.
* `sync`: the change stream of orders.

Things profiles can do that a relational grant could not:

* **Rows**: `rows Customer where region = $user.region` shows only the rows whose field
  matches the caller's attribute (set on its key as `"attrs": {"region": "N"}`).
* **Masks**: `mask Customer.email partial(4)` (also `redact`, `token`) changes what a caller sees,
  in every protocol, including SQL.
* **Fields**: `get Customer/{id} fields(name)` and `update ... fields(status)` limit what is
  shown and what may change; `except Customer/Order.note` removes a field from a subtree.
* **Quota**: `quota 100 calls/s` answers 429 beyond it.
* **Transactions across records**: `txn scope cross max 4 records on (A, B)`.

The table of verbs and every option is in [the schema language](schema-language.md#profiles).
This script tries what each profile must refuse; every refusal is the answer the server gives:

<!-- test: guide-relational/errors.py -->
```python
"""What each caller may not do, and the answers a migrating application meets."""

import os

from oliviadb import OliviaDbError
from oliviadb.native import NativeClient

ca = os.environ["OLIVIADB_CA_FILE"]

def key(name):
    return open(f"key-{name}").read().strip()

def status_of(call):
    try:
        call()
    except OliviaDbError as e:
        return e.status
    return None

# A new customer written as the shop service, a tenant of its own keeps this away from the data.
with NativeClient.connect_tls("localhost", 7655, "token", key("shop"), ca_file=ca) as shop:
    # 403: the grant is missing (the shop may not insert a product, may not change a customer).
    assert status_of(lambda: shop.write("POST", "Product/NEW-1", {"fields": {"title": "x", "price": "1.00"}})) == 403
    assert status_of(lambda: shop.write("PATCH", "Customer/1", {"fields": {"name": "x"}})) == 403
    # The shop may change an order's status and total: that call works.
    order = "Customer/1/Order/2026-11-20T16:30:00Z,2"
    assert status_of(lambda: shop.write("PATCH", order, {"fields": {"status": "shipped"}})) is None
    # 404: no such record.
    assert status_of(lambda: shop.get("Customer/999", {})) == 404
    # 409: the record exists (a load run twice).
    assert status_of(lambda: shop.txn({"ops": [{"op": "insert", "path": f"{order}/Line/1",
                                                "fields": {"product": "MUG-2", "quantity": 1, "price": "9.00"}}]})) == 409
    # 422: the value does not fit the schema (scale, enum member, a ref to nothing).
    new = "Customer/1/Order/2026-12-05T10:00:00Z,9"
    assert status_of(lambda: shop.txn({"ops": [{"op": "insert", "path": new, "fields": {"status": "open", "total": "1.234"}}]})) == 422
    assert status_of(lambda: shop.txn({"ops": [{"op": "insert", "path": new, "fields": {"status": "lost", "total": "1.00"}}]})) == 422
    assert status_of(lambda: shop.txn({"ops": [
        {"op": "insert", "path": new, "fields": {"status": "open", "total": "1.00"}},
        {"op": "insert", "path": f"{new}/Line/1", "fields": {"product": "NOPE", "quantity": 1, "price": "1.00"}}]})) == 422
    # Nothing of the refused transactions is stored.
    assert status_of(lambda: shop.get(new, {})) == 404

with NativeClient.connect_tls("localhost", 7655, "token", key("verify"), ca_file=ca) as verify:
    assert status_of(lambda: verify.write("PATCH", "Customer/1", {"fields": {"name": "x"}})) == 403
print("refusals: as the profiles say")
```

<!-- test: guide-relational/12-profiles.sh -->
```sh
OLIVIADB_CA_FILE=$PWD/server.pem python3 errors.py
```

**Check:** the script prints `refusals: as the profiles say`. When a call you expect to work
answers 403, the profile of the caller's principal lacks the grant: `oliviadb profile check`
shows what each profile reaches.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write one profile per service of ours in schema/app.olv: the order service, the support UI (rows by branch, masked e-mail), the reporting user and the loader. Run `oliviadb profile check`, and write a test that calls each service's key and shows that every grant not given is refused with 403.
    ```

## 12. Test your application

What this step does: it gives your application's tests a real server. Why not a fake: schemas,
profiles, transactions and retries are the server's work, and a fake tests the fake. The test
libraries start a server in a container, make a certificate the client trusts, write the
configuration with the schema and one key per principal, and hand the test a client. They exist
in the four client languages today (`OliviaDbContainer`: Java as a Testcontainers module,
Python, JavaScript and Rust as part of the package); a container is up in about two seconds, so
use **one per test class**, not per test. The page with the exact calls per language, and a
fresh tenant per test so tests do not see each other's data: [testing](testing.md).

```python
# Python: needs Docker and an image of the server.
from oliviadb.testing import OliviaDbContainer

with OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1") as db:   # see testing.md for the calls
    ...
```

For fast tests there are also:

* **Ephemeral mode of the server**: `"dir": ":memory:"` together with `"ephemeral": true` in
  the configuration, or `--ephemeral` on the command line. The data is in a temporary directory
  that the server removes when it ends, **no file is synced**, and every start is empty. The server
  refuses `":memory:"` without the switch, and the switch with a real `dir` or with `dli`
  databases, and logs a `WARNING: EPHEMERAL mode` line. It is for tests only.
* **`ephemeral` on `OliviaDbContainer`** in Java (`.ephemeral()`), Python (`ephemeral=True`),
  JavaScript (`{ ephemeral: true }`) and Rust (`.ephemeral()`): the same server, with no sync per
  write; `restartWith` is refused, because a restart forgets everything.
* **Fresh tenants and fixtures**: `fresh_tenant` gives a test its own keyspace without a new key,
  and an NDJSON fixture file (one operation per line, the shape of an operation of
  `POST /v1/txn`) seeds it through the schema's checks and the profile's grants, like
  production data. **The NDJSON your exporter wrote in step 6 is a fixture source.**
* **`oliviadb-embedded`** for Rust: the server's handlers in the test's own process with no
  socket and no container. Java, Python and JavaScript have no
  in-process mode and use the ephemeral container.

In CI, check the schema itself too: `oliviadb schema check`, `oliviadb profile check`, and
`oliviadb schema plan NEW --against OLD`.

**Check:** a test class starts the container, seeds a small fixture, runs your repository
function and asserts the answer **taken from the source database's own result**.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a test class for our repository that starts OliviaDbContainer with schema/app.olv and a key per principal, seeds a fixture of NDJSON lines from our exporter, runs the repository functions and asserts answers taken from the source database's own results. Use a fresh tenant per test. Say which of the 0.5.0 features (ephemeral mode, embedded Rust) the project can use only after that release.
    ```

## 13. Operate it

What this step does: it sets up the routine you had on the relational database. Pages with the
details are linked; this is the order to do them in.

1. **Back up** every night and before an upgrade: `oliviadb backup --server-dir DIR --out DIR`
   copies the trees while the server writes. Restore into a **new** directory and start on it.
   Rehearse a restore before you need one.
2. **Point-in-time recovery** (`oliviadb pitr`) for a bad batch: take a baseline before the
   incident, seal log archives, restore to a version ([operations](operations.md#recover-to-a-point-in-time)).
3. **Check storage** (`oliviadb check`), watch `/metrics` (admin key), and read the
   [audit log](operations.md#the-audit-log).
4. **Schema changes** replace Flyway, and Liquibase for the data model (or run them from Liquibase with [its OliviaDB extension](#liquibase-on-the-oliviadb-side)): change the `.olv` (new fields get new
   numbers), `oliviadb schema plan NEW --against OLD` shows what is compatible and refuses what
   would orphan stored data, `oliviadb schema apply` deploys it. A change of a field's **type**
   is a new field plus a data step, run once and recorded, by `oliviadb migrate` (steps are
   files in a directory, in the order of their names, like a changelog): [data migrations](migrations.md).
5. **Upgrade** with `oliviadb upgrade` after a backup ([operations](operations.md#upgrade-a-version)).
6. **Secrets**: rotate API keys and certificates without a restart
   ([operations](operations.md#rotate-keys-and-certificates)).

This runs and shows steps 1 and 4 on the example: a backup while the server runs, a restore
into a new directory, and the plan of a compatible change (a new field):

<!-- test: guide-relational/shop-v2.olv -->
```text
schema shop version 2

aggregate Product {
  key sku: string(16)
  title: string(80)
  price: decimal(12,2)
  stock: int32
}

aggregate Customer {
  key id: int32
  name:  string(80)
  email: string(120)
  phone: string(20) optional

  child Order [placed: timestamp desc, no: int32] unique {
    status: enum { open = "O", shipped = "S" }
    total:  decimal(12,2)

    child Line [line: int16] unique {
      product:  ref Product
      quantity: int32
      price:    decimal(12,2)
    }
  }

  child Wish [sku: string(16)] unique {
    product: ref Product
    added:   timestamp
  }
}

index customer_by_email on Customer(email) unique
```

<!-- test: guide-relational/13-operate.sh -->
```sh
oliviadb schema plan shop-v2.olv --against shop.olv > plan.txt
cat plan.txt
oliviadb backup --server-dir data --out backup > backup.txt
tail -1 backup.txt
oliviadb restore --backup backup --server-dir restored > restore.txt
tail -1 restore.txt
test -d restored/memory/state
```

**Check:** the plan lists the new field as compatible; the backup and the restore finish; the
restored directory holds the trees.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, write the operations runbook for our OliviaDB: the nightly backup job, a restore rehearsal into a new directory with a check that reads a known customer, the alert on /readyz, and how we apply a schema change with `oliviadb schema plan` and `oliviadb schema apply`, and a data step with `oliviadb migrate`. Run the rehearsal on a copy and show the output.
    ```

## Troubleshooting

| Symptom | Cause | What to do |
|---|---|---|
| `oliviadb profile check` says `paths scan without declaring scan` | a grant would read a whole type: a `*` key, or a list without a limit | give the listing a `limit N`, a key, or an index; `scan` only for a deliberate full read |
| 403 on a call that worked as the loader | the key's principal selects the profile; this profile lacks the verb or the path | check the principal of the key in `api_keys`, then the grants of that profile in the schema |
| 404 on a record you just wrote | another tenant's key (each tenant is a separate keyspace), a row rule hiding it, or the wrong path (a child's key parts in the wrong order) | read it with a key of the same tenant and no row rules; write the child's path with the key parts as the brackets list them, separated by commas |
| 409 on insert | the record exists: the load ran twice | for a resumed load use `--resume`, or `--mode put`; in code catch 409 around the transaction |
| 412 on a write | the record changed since you read it (an `unchanged` precondition failed) | read again and retry; the typed clients' `run_txn`/`txn` do it up to their limit |
| 413 | a transaction wrote more records or bytes than its profile (`max N records`) or the server allows | cut the transaction smaller; raise `max` in the profile if the writes belong together |
| 422 on a field | the value does not fit the schema: a decimal with more digits after the point than the scale, a string longer than its limit, an unknown enum name, a `ref` to a record that does not exist, a required field left out | fix the source mapping; load referenced aggregates first; send decimals as strings with the schema's scale |
| a numeric value is `4.5` and the schema is `decimal(12,2)` | the source driver gave a float | quantize to the scale and send a string, as `money()` does |
| a load stops at the first customer already loaded | 409 raised as an error by the client | catch the error around the transaction, or use `oliviadb import --resume` |
| `429` during a load | the rate limit or too many requests in flight | lower `--parallel`; the clients and `oliviadb import` retry 429, 502, 503, 504 with a doubling wait |
| `504` | the outcome is not known | read the record before writing again; the clients never resend a write that was sent |
| the tree read is cut | a tree read stops at 1000 nodes | read with `each=N` or page the listing ([typed clients](typed-clients.md#reading-writing-transactions)) |
| `ephemeral` or `:memory:` is refused at start | that mode is for tests and needs both settings | see step 12; never use it for data you keep |
| a read shows an absent `phone` as `''` | the untyped native client's JSON prints an absent optional field as an empty string (the HTTP API shows `null`, the typed models `None`) | compare with `f.get("phone") or None`, as `compare.py` does, or read through the typed client |
| SQL: a column shows `O` instead of `open` | the projection shows the stored code of an enum | by design: it is what your source's reports hold |

More: [design pitfalls](design-pitfalls.md), [limits](limits.md), [network API](network-api.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, here is the status code and the response body of the call that failed: <paste them>. Find the cause from the schema, the profile of the key's principal and the request, say which row of the troubleshooting table it is, fix it, and write a test that fails before the fix.
    ```

## Next

* [Build a banking application](guide-bank.md): the same ideas end to end, with transfers between
  customers, profiles for a teller, a support agent and an AI agent, search, memory, MCP, tests,
  deployment and recovery.
* [Migrate from the mainframe](guide-mainframe.md), if the source is IMS.
* [Skills for coding agents](skills.md): the `oliviadb-migrate` skill used in the boxes above.
