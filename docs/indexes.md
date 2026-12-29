<!-- SPDX-License-Identifier: Apache-2.0 -->
# Indexes

An index is a second way to find records: an ordered list of the values you search by, each
entry naming the record it came from. This page lists every kind of index OliviaDB has, what each
costs when you write, when to pick it, which grant a profile needs to use it, and how the typed
clients call it. [What OliviaDB does not have yet](#not-yet) is on its own list, with the issue
that tracks each item. How the tree itself is stored, and what an index adds to it, is on
[Storing trees](storing-trees.md).

## What it is for

* "The customer whose e-mail address is `ada@example.com`": a **secondary index** on `email`.
* "The open orders of every customer, newest first": a secondary index on `(status, placed desc)`.
* "The names of the first fifty accounts of a customer": a **listing index** that keeps the names
  next to the keys.
* "The passages closest in meaning to this question": a **vector index**.
* "Every part whose stock record is in this data set": a **data set group** stores a record type
  apart.

## How data is ordered without an index

Every aggregate is stored as one run of keys in sorted order. A record's key is its **path**:
the root's key, then each child's type and key (`Customer/C1/Order/2026-12-03/1`). Children sit
right behind their root, and a child's own children behind it, so one customer and everything
under it is one contiguous range. The primary key is therefore also the clustering: reading a
record, a subtree or a range of keys is a read of one range, with no index involved. Add an
index only for a question the key order cannot answer, such as finding by a field that is not
part of the key.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/indexes.svg"

<figcaption>The records are one run in key order; an index keeps its own entries in the order of the indexed values and each entry names a record</figcaption>
</figure>

The kinds of index, each described below:

| Kind | Declared with | Finds | Kept up to date | Grant to use it |
|---|---|---|---|---|
| [Aggregate key](#aggregate-and-child-keys) | `key` of an aggregate | a record by its key, or a key range | in the write | `get`, `list`, `range` |
| [Child key](#aggregate-and-child-keys) | `[parts]` of a child, `unique`, `duplicate`, `ordered` | the children of one parent, in key order | in the write | `get`, `list`, `range` |
| [Secondary index](#secondary-indexes) | `index NAME on PATH(parts)` | records by other fields: exact, range, prefix | in the write, or `async` after commit | `lookup` |
| [Listing index](#listing-indexes) | `listing index` in a type | a page of a type's children, without seeking past subtrees | in the write | the same `list` or `range` grant |
| [Text index](full-text-search.md) | `index NAME text on PATH(fields) language en` | the records that mention these words, ranked | in the background | `search` |
| [Vector index](#vector-indexes) | `index NAME vector on PATH(fields)` | the nearest records to a text or a vector | in the background | `search` |
| [Text search](#text-search) | no index; a `search` grant | the best matches for some words | scanned at query time | `search` |
| [DL/I indexes](#dli-indexes) | the DBD | the same, for programs that call DL/I | in the write | the PSB |

## Aggregate and child keys

<!-- test: schema-indexes/01-keys.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name: string(80)

  child Account [number: string(20)] unique {
    currency: string(3)

    child Txn [posted: timestamp desc, seq: int32] unique {
      amount: decimal(18,2)
    }
  }

  child Address [kind: string(1)] duplicate {
    line: string(80)
  }

  child Note ordered {
    text: text
  }
}
```

* **`key NAME: TYPE`** is the root's key. It is unique unless the line ends with `duplicate`.
  Two parts are written `key a: string(4), b: int32`.
* **`child NAME [PARTS] unique`** is a child whose key is unique among the children of one
  parent: `Account` number `X` exists once per customer. Without `unique` a keyed child may
  repeat a key (`duplicate` says so).
* **`desc`** after a key part reverses its order. `Txn` lists the newest posting first.
* **`ordered`** is a child with no key: the children keep their insertion order.
* A key part is not a field: it has no number and is part of the record's place in the tree.

**Costs on write.** None beyond the record itself: the key is the record's place, so there is no
second entry to write.

**When to use it.** Always: choose the key from the question you ask most often, because the
key is the one order that is free. Put a parent's number first, then the part you range over (a
date, a sequence number), so that a range read is one contiguous read.

**Grants.** `get Customer/{id}/Account/{n}` reads one record; `list Customer/{id}/Account` lists a
type under one parent; `range ... by FIELD` bounds the records by a key part or field.

**Typed clients.** The generated paths are the keys: `Customer::key("C1").account("A1")`
in Rust, with `get(path)` for one node and `list(collection)` for a page (`after`, `to`, `prefix`,
`limit`). See [typed clients](typed-clients.md#reading-writing-transactions).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, read the questions my application asks most often (below),
    and write the aggregate and child keys of shop.olv so that each is one key range: a parent's
    key first, then the part I range over. Run `oliviadb schema check shop.olv`, then
    `oliviadb profile check shop.olv`, and tell me which grants are a key range and which need an
    index.
    The questions: <paste your list>
    ```

## Secondary indexes

<!-- test: schema-indexes/02-secondary.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name:   string(80)
  email:  string(120)
  region: string(4)

  child Order [placed: timestamp desc, seq: int32] unique {
    total:  decimal(18,2)
    status: enum { open = "O", paid = "P" }
  }
}

index customer_by_email   on Customer(email) unique
index customer_by_region  on Customer(region, name)
index order_by_status     on Customer/Order(status, placed desc) async

profile support for service "support-ui" {
  get Customer/{id}
  lookup customer_by_email -> Customer
  lookup customer_by_region -> Customer
  lookup order_by_status -> Customer
}
```

**`index NAME on TYPE-PATH(PART [desc], ...) [unique] [async]`**

* `TYPE-PATH` names the type the index finds: `Customer` for roots, `Customer/Order` for the
  orders of every customer.
* The **parts** are fields of that type, or key parts, in the order you want the entries.
  Several parts make a **composite** index: entries sort by the first part, then the second.
  A part written `desc` sorts descending.
* **`unique`**: no two records have the same values. A second one is refused with 409.
* **`async`**: the entry is written by the server's maintenance pass after the transaction commits
  (about every second) instead of in it. Reads through an async index may lag the data: the
  answer says `applied_through` and `pending`.
* A part may be an `optional` field: a record without a value for it has no entry in the index
  (below). A vector index part must be required.

Querying:

* **Exact**: `GET /v1/lookup/customer_by_region?key=EU` gives every customer of region `EU`; a
  composite index takes the leading parts, separated by commas (`key=EU,Ada`). A comma that belongs to a part is written `%2C` in the part; the query then encodes the `%` again, so over HTTP it travels as `%252C` (`key=EU,Ada%252C%2520Jr`: the parts `EU` and `Ada, Jr`). The clients do both encodings.
* **Range**: `from` and `to` (both inclusive) bound the parts after the ones fixed by `key`.
* **Prefix**: `prefix=ad` means the next part is a string that starts with `ad`.
* Results come in index order, a page at a time; give the answer's `next` back as `after`. The
  [Queries page](queries.md) has the parameters, the examples and the bound on each call.

An optional field as a part: a record that has no value for it is not in the index, so a
`unique` index lets any number of records go without one (PostgreSQL's unique index treats
NULLs the same way), and a lookup finds only records that have a value:

<!-- test: schema-indexes/03-optional-part.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name:  string(80)
  phone: string(20) optional
}

index customer_by_phone on Customer(phone) unique
```

Setting the value puts the record into the index, clearing it (`null`) takes it out. A lookup
cannot ask for "no phone": list the records and filter. Making an optional field required later
leaves the entries of records that had no value missing until those records are written again.

**A partial index** holds only the records that meet a condition. Add `where FIELD = value`,
`FIELD != value`, `FIELD in (value, ...)` or `FIELD is present` (PostgreSQL's partial index is the
same idea). A record is in the index only while the condition is true of it: a write that moves it
into the condition adds its entry, one that moves it out removes the entry, and a record whose
field is absent is never in it, not even for `!=`. `unique` then holds among the records in the
index, so an account number may repeat across closed accounts and not across open ones:

<!-- test: schema-indexes/04-partial.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name: string(80)

  child Account [number: string(20)] unique {
    status: enum { open = "O", closed = "C" }
    owner:  string(80)
  }
}

index open_by_owner on Customer/Account(owner) where status = open unique
```

The index is smaller and cheaper to keep than a full one when few records meet the condition.
It is used when a call names it (`GET /v1/lookup/open_by_owner?key=...`); a query that does not
name it is never answered from a partial index, so SQL and `where` read the records as before.
The condition compares a field or key part of the indexed type, with strings, whole numbers,
`true`/`false` or enum member names; changing the condition in `schema plan` rebuilds the index
online. An imported IMS secondary index with `NULLVAL` on one character search field of the
indexed segment gets the condition `where FIELD != "<the character repeated over the field>"`
(IMS does not index a source whose search fields all hold the null character); a `NULLVAL` the
condition cannot say (several search fields, a raw byte such as `ZERO`, another field type) stays
in the index's `ims` member, which the DL/I engine reads. `EXTRTN` (an index maintenance exit
routine) is never turned into a condition: it runs only in the DL/I engine. The check that refuses a native
index built from such a definition, with an error naming the exit, is `oliviadb_dli::ir::native_index_refusal`
of the library; in 0.6.0 no command calls it (`oliviadb schema check` and `schema plan` accept the
definition and print nothing), so the native index is made without the exit's effect
(OliviaDB/oliviadb#613).

**An expression index** orders the records by a function of a field, as PostgreSQL's index on an
expression does (`CREATE INDEX ON t (lower(email))`). Write the function around the field in the
part list. The set is small and fixed so the value is the same on every write and every replay:

| Part | Field | Value |
|---|---|---|
| `lower(f)`, `upper(f)`, `trim(f)` | `string(n)` | the string, case-mapped or with white space removed at both ends |
| `prefix(f, n)` | `string(m)` | the first `n` characters (1 to 255) |
| `date(f)` | `timestamp` | the UTC day, a `date` |
| `year(f)`, `month(f)`, `day(f)` | `date` or `timestamp` | the UTC calendar part, an `int32` |

<!-- test: schema-indexes/04-expression.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name:   string(80)
  email:  string(120)
  joined: timestamp
}

index customer_by_email on Customer(lower(email)) unique
index customer_by_initials on Customer(prefix(name, 2))
index customer_by_month on Customer(year(joined), month(joined))

profile support for service "support-ui" {
  get Customer/{id}
  lookup customer_by_email -> Customer
  lookup customer_by_initials -> Customer
  lookup customer_by_month -> Customer
}
```

Design: the entry holds the function's value, typed as the function's result, so the index orders
and ranges like an index on a field of that type. A node whose field is absent has no entry.
`unique` is unique over the value (`Ada@X.org` and `ada@x.org` collide, with 409). A lookup takes
the value in the result's text form (`customer_by_month?key=2026,12`) and applies the string
functions to it, so `key=ADA@X.org` finds the record of `ada@x.org`. A function takes one field of
the indexed type and does not nest; the schema check names a field of the wrong type. Replacing a
part's function in `schema plan` rebuilds the index online. As for a partial index, only a call
that names the index uses it: SQL and `where` read the records as before (the planner does not yet
match `lower(email) = ...` to the index), and concatenating fields is not in the set.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make the e-mail lookup of shop.olv case-insensitive:
    replace `index customer_by_email on Customer(email) unique` with
    `index customer_by_email on Customer(lower(email)) unique`. Run `oliviadb schema check`,
    `oliviadb schema plan shop.olv --against <deployed schema>` (it rebuilds the index online),
    then insert `Ada@Example.org`, look it up with `key=ADA@example.org`, and check that a second
    insert of `ada@example.org` is refused with 409.
    ```

**Costs on write.** One entry per record, written with the record and removed with it; changing an
indexed field changes its entry. A synchronous index does that in the same
transaction as the record, so the transaction is larger and a `unique` index is checked there.
An `async` index moves that work out of the transaction: the write is as before and the entry
follows.

**When to use it.** To find records by a field the key does not cover, exactly or in a range,
and the number of entries per lookup is a page rather than the whole table. Use `unique` for an
identifier the application guarantees (an e-mail address, an account number): a lookup then
returns one record or none. Use `async` when a short delay is acceptable (a report, a search
box) and the write path matters more; never for a rule that must hold at once. A `unique` index
is always kept in the writing transaction, so `async unique` refuses a duplicate like `unique`
and the `async` has no effect (the schema check warns).
Do not create an index "just in case": each one is written on every insert.

**Grants.** `lookup INDEX -> AGGREGATE` in the profile; the record shown is what the profile's
`get` grant and rows allow (a record the rows hide is left out). An index with no `lookup` grant
in the profile cannot be used by it. An index over a field the profile does not show as it is
stored (masked, taken out by `except` or `fields`, or with no `get` grant) is refused with 403 at
each lookup, as `where` and `check` refuse such a field: the value asked for would be confirmed
by a hit. A `count=true` answer's `limit` is a number of entries the caller may see, and `scanned`
is that number too; a `next` that follows entries the caller may not see is sealed for the caller
and the index; it stays good after a restart and on the other node of a pair. `oliviadb profile check` prints the plan of each grant.

**Typed clients.** Each index becomes a call on the generated `Index`:
`db.lookup(Index::customer_by_email("ada@example.com")).send()?` in Rust (a unique index gives
the record's root or none), `Index.customerByEmail(...)` in Java and TypeScript,
`Index.customer_by_email(...)` in Python. A non-unique index also has a range form,
`Index::customer_by_region_range("EU")` (`customerByRegionRange` in Java and TypeScript), which
takes the leading parts and bounds the rest, and pages and counts. See
[Queries beyond a key](queries.md) and [typed clients](typed-clients.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a secondary index to shop.olv for the lookup
    "customers by e-mail, exactly one": `index customer_by_email on Customer(email) unique`,
    and a `lookup customer_by_email -> Customer` grant for the support profile. Run
    `oliviadb schema check`, `oliviadb profile check` and `oliviadb schema plan shop.olv
    --against <deployed schema>`, regenerate the typed client, and write a test that finds one
    customer through the index and a second insert with the same e-mail that is refused 409.
    ```

### Adding or changing a secondary index

An index added to data that is already there covers that data. `oliviadb schema plan` lists
the indexes to build. When the server opens the new schema it builds them in the background
from the stored records; writes made meanwhile are included, and a restart or a crash resumes
the build. Changing the parts, their order, a function, the `where` condition, uniqueness or
the mode builds the index again, and so does a new or changed `backfill` of a field it holds. A removed index has its entries removed in the background.
`index_builds` in `/v1/admin/stats` shows each unfinished build: its phase, the entries and
records examined and the entries it added or removed; the log has the same while it runs.

While an index is being built:

| Request | Answer |
|---|---|
| Lookup or range on the index | **503** naming the index, with `Retry-After`: never a result with records missing |
| SQL that would use the index | answered by reading the records |
| `as_of` a version the index does not cover | **410**: a retry cannot help |
| A write with a value of a new or redefined `unique` index | **503**, retryable |
| A write that sets a `ref ... by` the index to a value the index does not hold yet | **503**, retryable |

An index that was in the schema from the first record covers every version; an index built
later covers the versions from when its build finished.

A new or changed **`unique`** index is checked against the data before it is deployed. If two
records of a tenant would have the same entry, the deployment is refused, nothing is applied,
and the two paths are named (not the value). `schema apply` and `migrate` make the same check;
for an aggregate with a data subject give them the server directory, not a state tree alone,
because the check needs the subjects' keys. The server does this check before it serves, so a
start that deploys such an index takes longer: about 5 seconds per million records in the
measurement below.

**How long it takes.** Measured with 1 to 5 million small records on a laptop (NVMe, the
machine also busy with other work): a build reads and writes about 1 million records in 2 to
8 seconds, with about 700 MB of memory at most at 5 million. The time is mostly the disk. Writes made during a build
were slower: 99th percentile about 60 ms, against 20 to 50 ms without one.

### An index added by an earlier release

Releases up to 0.6.6 did not build a `sync` index (the default) or a `unique` index that a
schema version added to an aggregate with data: a lookup did not find the older records, and
a `unique` index accepted a value an older record had. They also kept old entries: an index
**redefined** under the same name (also an `async` one) still found records by the values of
its old definition and not by the new ones, and an index that was not `async`, **removed** in
one version and **added back** later, had the entries from before the removal. Such a lookup
returned records that do not match, and a `unique` index refused (409) a value no record had.

**What the upgrade does.** Nothing is asked of you. An index that the store's schema history
shows was there from the first record is accepted as it is. Any other is checked in the
background after the start: missing entries are added, and entries that no longer match are
removed. This needs no schema change and no command. Until its check ends:

* a lookup of one full key of a `unique` index that finds its record is answered; other
  lookups on the index wait up to 100 ms and then answer 503 with `Retry-After`;
* writes go on as before: a value another record has, and holds the entry of, is refused
  (409), any other is accepted. An entry whose record no longer has the value refuses nothing.

The records a check adds can be found once their group of pages is synced, not as each one
is added. If the server cannot write at its first start after the upgrade (the standby of an
HA pair is away, the disk is full), it starts and answers as the release before did, and the
check starts once the store takes writes.

**Two records with one value.** Releases up to 0.6.6 could accept into a `unique` index a
value an older record had. The check does not stop at such a pair: the index keeps the record
that has the entry, and once the check ends every lookup is answered as before (the duplicated
value with that record only) and new values are checked against the whole index. The pair is
reported, by the two paths and not the value, in the log, in `GET /v1/admin/stats`
(`index_builds.NAME.duplicates`) and in `GET /v1/admin/check` (finding `index-conflict`,
result `warning`), until you resolve it: change the value of either record, or delete either
one. If the record the index answers with gives the value up (deleted, changed, expired), the
other one gets the index entry in the same commit: the lookup answers with it at once and no
third record can take the value. With three or more records, the pairs that remain are reported
until one record is left. Up to 100 pairs are listed per index, and the rest are counted
(`duplicates_not_listed`); those keep the value in the same way and are listed after the 100 are
resolved. You can change the other fields of either record meanwhile. A record that is expired,
or whose key is lost, keeps the value too, and gets it only when no other record has it. If a
server of 0.7.0 or earlier has run on the store since, the pairs are gathered again in the
background, and a value passes on in this way once that pass has reached its records.

This is for an index whose declaration did not change. A `unique` index that you add or change
is refused over duplicates before it is deployed, as above.

**Was my store affected?** Yes, if a schema you deployed on 0.6.6 or earlier did one of these
to an aggregate that already had records: added an ordinary or `unique` index (not `async`);
changed an index and kept its name (`async` or not); or removed an index (not `async`) and
added it back later. What applications did with a wrong answer (a lookup's records, the
`existing` path of a 409) is not repaired by the upgrade: check it. After the
upgrade the log says when each check starts and ends, one JSON line each, with the members in
alphabetical order: `{"index_check":"NAME","state":"started"}` (the line of a `unique` index also has
a `note`, between `index_check` and `state`) and `{"duplicates":N,"index_check":"NAME","state":"finished"}`.
Search for `"state":"finished"` and the index name. The log also says what the check found: the last `index_build` line of each index has
`"repaired"`, the number of entries it added or removed; 0 means nothing was missing. If two
records have the same value under a `unique` index, the server reports them as described above.
An answer your application took from the incomplete index ("no such record") is not corrected
by the upgrade.

Going back to 0.6.6 keeps the entries, but that release does not build an index you add
there. 0.6.7 notices that the schema was changed by another release and checks again.

## Code that survives a change of the tree

A program that builds full paths (`Customer/C1/Account/A1`) depends on the shape of the tree:
when a level is added between Customer and Account, the old path is refused (422). A program that
starts from a unique index on the child's own business number does not: the lookup returns the
record with its **current** path.

<!-- test: schema-indexes/05-flat.olv -->
```text
schema shop version 1

aggregate Customer {
  key id: string(12)
  name: string(80)

  child Account [number: string(20)] unique {
    iban: string(34)
  }
}

index account_by_iban on Customer/Account(iban) unique

profile app for service "app" {
  insert Customer
  insert Customer/{id}/Account
  get Customer/{id}/Account/{number}
  lookup account_by_iban -> Customer
}
```

Later a level is added: accounts now belong to a contract.

<!-- test: schema-indexes/05-deeper.olv -->
```text
schema shop version 2

aggregate Customer {
  key id: string(12)
  name: string(80)

  child Contract [code: string(12)] unique {
    child Account [number: string(20)] unique {
      iban: string(34)
    }
  }
}

index account_by_iban on Customer/Contract/Account(iban) unique

profile app for service "app" {
  insert Customer
  insert Customer/{id}/Contract
  insert Customer/{id}/Contract/{code}/Account
  get Customer/{id}/Contract/{code}/Account/{number}
  lookup account_by_iban -> Customer
}
```

`GET /v1/lookup/account_by_iban?key=X1` answers the same account in both trees, with the path it
has in each; the old path `Customer/C1/Account/A1` is refused in the second one. SQL reports
are not affected either: a table is named by its aggregate and type, so `SELECT ... FROM
customer.account` gives the same rows in both. (Both trees and the lookup are tested in
`oliviadb-server/tests/lookup_survives_tree_change.rs`.)

What to do:

* Give a child that programs look for directly a **unique index on its own business number**
  (an IBAN, a card number, an order number), not only on its key within the parent.
* Start from the lookup and use the path it returns. Do not store paths in other systems; store
  the business number.
* Use SQL for reports: a table is named by its aggregate and type, not by its path.

What still breaks when the tree changes: calls that build a full path (`get`, `put`, `delete`
with a path), the shape of `tree=true` answers (a new level is a new nesting), grants that name
full paths (the profile of the new schema must grant the new paths), and everything, indexes
included, when a type moves to another aggregate (its keys change; see
[Moving a subtree](moving-a-subtree.md)).

The cost of the one more index: one entry per record in the same transaction as the write (or
after it for an `async` index), and its storage; a unique index also checks every insert and
update of its parts. See [Choosing an index](#choosing-an-index) and
[Change it later](schemas.md#change-it-later).

## Listing indexes

<!-- test: schema-indexes/04-listing.olv -->
```text
schema bank version 1

aggregate Customer {
  key id: string(12)
  listing index include (name)
  name:   string(80)
  branch: string(4)

  child Account [number: string(20)] unique {
    listing index include (currency, balance)
    currency: string(3)
    balance:  decimal(18,2)

    child Txn [posted: timestamp desc, seq: int32] unique {
      amount: decimal(18,2)
    }
  }
}

profile teller for service "teller" {
  list Customer limit 50
  list Customer/{id}/Account limit 50
}
```

**`listing index [include (FIELD, ...)]`** goes in the body of a type. It keeps a second copy
of the type's keys, in the same order, with no subtrees between them, and optionally the
fields a listing shows.

Without it, a page of `Account` seeks past each account's transactions to reach the next one.
With it, the page walks the index. A listing is answered from the index when every field the
caller's profile shows and every field its rows and masks read is in `include`; otherwise the
listing reads the nodes, with the same answer.

**Costs on write.** An entry is written in the node's transaction on insert and deleted with
it. An update writes the entry again only when an included field changes; an index without
`include` is written on insert and delete only. An entry is the node's key, plus the bytes of the
included fields.

**When to use it.** For a type that is listed far more often than it is read whole and has
children under it (the customers of a branch, the accounts of a customer). Include only the
fields the listing shows. A type with no children gains little. `oliviadb profile check` suggests
the index for a `list` grant over a type with children. Adding one builds the entries online
before it is read.

**Grants.** None of its own: the profile's `list` or `range` grant on the type uses it when
it can.

**Typed clients.** Nothing changes in the code: the same `list(collection)` call is answered from
the index.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, run `oliviadb profile check` on shop.olv and, for each
    `list` grant it suggests a listing index for, add `listing index include (...)` to the type
    with exactly the fields the profile shows. Run `oliviadb schema check`, then
    `oliviadb schema plan` against the deployed schema, and report the plan of each grant.
    ```

## Vector indexes

<!-- test: schema-indexes/05-vector.olv -->
```text
schema library version 1

aggregate Library {
  key id: string(8)

  child Passage [number: int32] unique {
    title: string(80)
    body: text
    topic: string(16)
  }
}

index passages vector on Library/Passage(title, body) using lexical

profile catalog for service "catalog" {
  get Library/{id}/**
  search Library by text budget 2000 tokens
  insert Library
  insert Library/{id}/Passage
}
```

**`index NAME vector on TYPE-PATH(FIELD [pii], ...) [using MODEL]`** finds the records whose text
is nearest in meaning to a query. The parts are `text` or `string(n)` fields of one type; each
is embedded separately. `using lexical` needs no model files and matches shared words and word
fragments; leave `using` out to use the server's configured model, or name one ([Models](models.md)).
A vector index is always built in the background (it is asynchronous, with no `unique`, `desc` or
`lookup`). Write `FIELD pii` only to allow embedding a field marked personal data.

**Costs on write.** The write itself is unchanged; a worker then embeds the indexed fields and
stores one vector per field. With a remote model the worker sends the field text to that service.
A search can wait for a write's version (`min_version`) to read its own write.

**When to use it.** When the question is about meaning rather than words ("ice safety" finding
a passage about thin ice), or for retrieval in front of a language model. For an exact or
prefix match on a field, use a secondary index.

**Grants.** `search AGGREGATE by text` for the aggregate, and `get` on the records. There is no
`lookup` grant for a vector index. Filters and returned fields follow the profile's rows and masks.

**Typed clients.** [Vector search](vector-search.md) gives the call on each protocol (native,
HTTP, MCP, SQL `vector_search`) with its parameters, freshness and limits.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a vector index on the title and body of Library/Passage
    to library.olv with `using lexical`, a profile with `search Library by text` and `get` grants,
    then run `oliviadb schema check` and `oliviadb profile check`. Insert two passages, search with
    `min_version` set to the insert's version, and check the nearer one comes first.
    ```

## Text search

A [text index](full-text-search.md) (`index NAME text on TYPE-PATH(fields)`) ranks the records that
mention the words of a query and is kept current from the change journal. It is held in memory and
rebuilt on the first query after a restart; a text index that is stored on disk is not built.

A `search AGGREGATE by text` grant needs no index: it ranks the records the caller may read by BM25,
by the text each field shows under the profile (masked values are searched masked, fields taken out
are not searched), and returns the best within a token budget. The server scans the aggregate for
each such query; the plan `oliviadb profile check` prints names the ceiling (`BM25 scan (at most
100 000 nodes of the aggregate; 501 beyond)`). For search that grows with the data, declare a text
index, or a [vector index](#vector-indexes) with `using lexical`.

<!-- test: schema-indexes/06-search.olv -->
```text
schema notes version 1

aggregate Shelf {
  key id: string(8)

  child Book [isbn: string(13)] unique {
    title: string(120)
    blurb: text
  }
}

profile reader for service "reader" {
  get Shelf/{id}/**
  search Shelf by text budget 1000 tokens
}
```

**Costs on write.** None: nothing is indexed. The cost is on each search.

**When to use it.** A small or medium aggregate, or an agent that must find text without any
set-up. The [Network API](network-api.md#native-aggregates) gives the call
(`POST /v1/search/<aggregate>` with `query`, `budget`, `limit`).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add a `search Shelf by text budget 1000 tokens` grant to the
    reader profile in notes.olv, run `oliviadb profile check` and show me the plan it prints for
    that grant (the ceiling it names), then call `POST /v1/search/Shelf` with a query and check
    the matches carry their paths.
    ```

## DL/I indexes

Programs written for IMS call DL/I and name their indexes in the DBD. OliviaDB reads the DBD,
keeps the same behaviour, and shows each index as the schema-language form above.

<!-- test: schema-indexes/lib/ITEMDB.dbd -->
```text
         DBD   NAME=ITEMDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ITEM,PARENT=0,BYTES=16
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=COLOR,BYTES=8,START=9,TYPE=C
         LCHILD NAME=(XSEG,ITEMX),PTR=INDX
         XDFLD NAME=XCOLOR,SRCH=COLOR
         DBDGEN
         FINISH
         END
```

<!-- test: schema-indexes/lib/ITEMX.dbd -->
```text
         DBD   NAME=ITEMX,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=8
         FIELD NAME=(XK,SEQ,U),BYTES=8,START=1
         LCHILD NAME=(ITEM,ITEMDB),INDEX=XCOLOR
         DBDGEN
         FINISH
         END
```

<!-- test: schema-indexes/10-export.sh -->
```sh
oliviadb schema export --lib lib --name items
```

<!-- test: schema-indexes/10-export.out -->
```text
schema items version 1

aggregate ITEMDB root ITEM {
  ims aggregate {"access":"HIDAM"}
  key ITEMNO: bytes(8) format 1
  ims {"bytes":16,"insert":"LAST","lchild":[["XSEG","ITEMX",null]],"rules":"LLL"}
  ITEMNO: string(8) ims {"bytes":8,"seq":"U","start":1,"type":"C"}
  COLOR: string(8) ims {"bytes":8,"start":9,"type":"C"}
}

aggregate ITEMX root XSEG {
  ims aggregate {"access":"INDEX"}
  key XK: bytes(8) format 1
  ims {"bytes":8,"insert":"LAST","lchild":[["ITEM","ITEMDB","XCOLOR"]],"rules":"LLL"}
  XK: string(8) ims {"bytes":8,"seq":"U","start":1,"type":"C"}
}

index XCOLOR on ITEMDB(COLOR) ims {"dbd":"ITEMDB","extrtn":null,"index_dbd":"ITEMX","nullval":null,"segment":"ITEM","source":"ITEM","srch":["COLOR"],"subseq":[],"xdfld":"XCOLOR"}
```

* **HIDAM primary index.** The root's `SEQ` field is the aggregate key (`format 1`: the bytes, as
  DL/I compares them), and roots are kept in key order, so a `GU` of a root by key reads one key
  and an unqualified `GN` walks the roots in key order. The library above has no primary index
  database for `ITEMDB`, and the database is served.
* **Secondary indexes from a DBD.** The `XDFLD` becomes an `index` over the source field
  (`index XCOLOR on ITEMDB(COLOR)` above), the index database an aggregate of its own, and a program that names the index through `PROCSEQ` or an index PCB reads in the
  index's order. The index database named by `LCHILD` must be in the library with the DBD that
  uses it. An index maintenance exit named by `XDFLD ... EXTRTN=` must be registered by the host,
  or the database is not opened ([embedding](integration.md)).
* **HDAM randomizers.** An HDAM database places its roots by the module `RMNAME=` names. The
  module must be registered before the database is used; the order of an unqualified `GN` over
  the roots is the placement's. See [Import the definitions](mainframe/definitions.md#2-randomizing-routines).
  In a schema, `placement hash(KEYS) buckets N` is accepted; a native aggregate on one node or an
  HA pair keeps its records in key order. A DEDB's randomizing module is registered the same
  way, and DEDB itself is part of [OliviaDB Enterprise](fastpath-haldb.md).
* **Data set groups.** `group NAME` on a type in a schema, or `DATASET` statements in a DBD, store
  that type apart from its parent's range, for a program that walks one segment type across the
  whole database. The page [Storage layout](storage-layout.md) says what it costs and how to
  change it.

**Sparse indexes (`NULLVAL`).** A secondary index whose `XDFLD` has `NULLVAL=BLANK` (or another
character) on one character search field is exported with the condition that says the same, so a
native index built from it skips the same records:

<!-- test: schema-indexes-sparse/lib/ITEMDB.dbd -->
```text
         DBD   NAME=ITEMDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ITEM,PARENT=0,BYTES=16
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=COLOR,BYTES=8,START=9,TYPE=C
         LCHILD NAME=(XSEG,ITEMX),PTR=INDX
         XDFLD NAME=XCOLOR,SRCH=COLOR,NULLVAL=BLANK
         DBDGEN
         FINISH
         END
```

<!-- test: schema-indexes-sparse/lib/ITEMX.dbd -->
```text
         DBD   NAME=ITEMX,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=8
         FIELD NAME=(XK,SEQ,U),BYTES=8,START=1
         LCHILD NAME=(ITEM,ITEMDB),INDEX=XCOLOR
         DBDGEN
         FINISH
         END
```

<!-- test: schema-indexes-sparse/10-export.sh -->
```sh
oliviadb schema export --lib lib --name items > schema.txt
grep '^index' schema.txt
```

<!-- test: schema-indexes-sparse/10-export.out -->
```text
index XCOLOR on ITEMDB(COLOR) where COLOR != "        " ims {"dbd":"ITEMDB","extrtn":null,"index_dbd":"ITEMX","nullval":{"char":32},"segment":"ITEM","source":"ITEM","srch":["COLOR"],"subseq":[],"xdfld":"XCOLOR"}
```

`NULLVAL` takes what the IMS DBDGEN XDFLD statement takes (IMS Version 13 System Utilities, "Database Description (DBD) Generation utility", XDFLD, NULLVAL=): `BLANK` (`C' '` or `X'40'`), `ZERO` (`X'00'` or 0, not `C'0'`), or a one-byte self-defining term: `C'N'`, `X'40'`, a decimal number (its value is the byte) or `B'00101101'`. A character value is exported as the condition (`where REGION != "N"`); a raw byte (`X'..'`, a number, `B'..'`, `ZERO`) stays in the `ims` member only. A value that is none of these (`X'ZZ'`, `256`, a bare letter) is refused with the DBD's line.

A `NULLVAL` the condition cannot say (several search fields, `ZERO` or a hexadecimal value, a field
that is not `TYPE=C`) and an `EXTRTN=` exit routine are not conditions. The DL/I engine still
applies both (the exit must be registered). The library has the refusal of a native index built from such a
definition, naming the exit or `NULLVAL` (`oliviadb_dli::ir::native_index_refusal`), but no command calls it in
0.6.0: the schema is accepted and the native index has no condition for the exit or the `NULLVAL`
(OliviaDB/oliviadb#613).

**Costs on write.** A secondary index entry is maintained in the same call that changes the
segment. A group adds one key range that a whole-record read has to visit.

**When to use it.** To keep a DL/I program as it is, use what its DBD declares. For a new
application, declare the `index` in the schema.

**Grants.** The program's PSB, as a profile: the PCB, its `PROCSEQ` (shown as `lookup INDEX -> AGGREGATE`) and the segments it senses.

**Typed clients.** DL/I programs use the call interface ([DL/I start](dli-quickstart.md)); the
typed clients use the schema's `index` and `lookup` forms above.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, copy the DBD sources of ims/ into lib/, including every index
    database, run `oliviadb schema export --lib lib` and list for each database its primary key,
    its secondary indexes (the XDFLD, the field it searches, and any NULLVAL or EXTRTN), its randomizing module and its
    data set groups. Name any module that must be registered before the database opens.
    ```

<a id="not-yet"></a>

## What OliviaDB does not have yet

None of these can be used today.

| Missing | Tracked in |
|---|---|
| Using an expression index from SQL and `where` (`lower(email) = ...`), and a concatenation of fields as a part | - |
| Spreading monotonically increasing keys to avoid a hot insert range | [#222](https://github.com/OliviaDB/oliviadb/issues/222) |

Until then: index the field itself, or keep the check you need in the application. Which indexes are
missing or never read on a running server is what the [index advisor](operations.md#index-advice) reports.

## Choosing an index

1. **Can the key answer it?** If the question is "this customer's accounts" or "the newest
   transactions of this account", reshape the keys (parent first, then the ordering part). No
   index.
2. **Is it "find by another field"?** A [secondary index](#secondary-indexes). Exact and rare
   identifier: `unique`. Several parts you always give together: one composite index, leading
   part first.
3. **Is it "a page of this type, many times"?** A [listing index](#listing-indexes) with the fields
   the page shows.
4. **Is it about meaning, not words?** A [vector index](#vector-indexes).
5. **Is it words?** A [text index](full-text-search.md); in a small aggregate the `search` grant
   alone does ([Text search](#text-search)).
6. **Is it a DL/I program?** Keep the DBD's indexes; see [DL/I indexes](#dli-indexes).

Check each choice with `oliviadb profile check`: it prints the plan of every grant, and a grant
that would scan a whole type fails unless it says `scan`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, read shop.olv and the list of questions the application asks.
    For each, say which index kind answers it (key, secondary, listing, vector, text search) and
    why, write the declarations and the profile grants, and run `oliviadb schema check`,
    `oliviadb profile check` and `oliviadb schema plan shop.olv --against <deployed schema>`.
    Do not add an index no question uses.
    ```
