<!-- SPDX-License-Identifier: Apache-2.0 -->
# How OliviaDB stores data

OliviaDB is a hierarchical database. You describe your data as **aggregates**: a root
record with its children, their children, and so on. Each aggregate is stored on disk as one
contiguous run of keys, in the order you would walk the tree. That one layout decision is
where the rest follows from.

## Aggregates

An aggregate is the unit your application already thinks in: a customer with its accounts,
cards and transactions; an order with its lines; a policy with its claims. You write the
aggregates, their indexes and who may use them in one schema file, in the schema language
(`.olv`; every construct: [the schema language](schema-language.md)). Here is a whole one, a
small bank:

<!-- test: schema-concepts/bank.olv -->
```text
schema bank version 1

// A customer and everything that belongs to it.
aggregate Customer {
  key id: string(12)
  1 name:   string(80)   pii
  2 branch: string(4)

  child Account [number: string(20)] unique {
    1 currency: string(3)
    2 balance:  decimal(18,2)
    3 status:   enum { open = "O", closed = "C" }

    child Txn [posted: timestamp desc, seq: int32] unique {   // newest first
      1 amount:   decimal(18,2)
      2 merchant: ref Merchant on delete restrict
      3 memo:     text
    }
  }

  child Card [pan: string(19)] unique {
    1 account: ref ../Account
  }

  child Note ordered {
    1 text: text
  }
}

// Shops the transactions name.
aggregate Merchant {
  key id: string(15)
  1 name: string(60)
}

index card_by_pan     on Customer/Card(pan) unique
index txn_by_merchant on Customer/Account/Txn(merchant) async

profile teller for service "teller-ui" {
  consistency strong

  get    Customer/{id}/**
  list   Customer/{id}/Account
  range  Customer/{id}/Account/{n}/Txn by posted limit 100
  update Customer/{id}/Account/{n}  fields(status)
  insert Customer/{id}/Note
  lookup card_by_pan -> Customer
}
```

Line by line:

* `schema bank version 1` names the schema and numbers this version of it. Every change of the
  file raises the number ([changing a schema](schema-language.md#changing-a-schema)).
* `//` starts a comment, to the end of the line.
* `aggregate Customer { ... }` declares a tree whose root records are customers (in IMS terms, a
  DBD and its root segment). `key id: string(12)` is the root's key: a customer is found by its
  `id`, a string of at most 12 bytes (UTF-8), and no two customers have the same one.
* `1 name: string(80) pii` is a field: its number (`1`), its name and its type. `pii` marks
  it as personal data, which profiles can mask. `2 branch: string(4)` is a second field.
* `child Account [number: string(20)] unique { ... }` is a type of record under a customer
  (an IMS child segment), with its own key in square brackets; `unique` means one customer has
  no two accounts with the same number.
* `decimal(18,2)` is an exact number of 18 digits, 2 after the point; `enum { open = "O",
  closed = "C" }` is one of a fixed set of values, `open` stored as `"O"`.
* `child Txn [posted: timestamp desc, seq: int32]` is a type under an account whose key has two
  parts: the time it was posted and a sequence number. `desc` sorts that part newest first, so
  the first transactions an account lists are the latest. A keyed child is `unique` unless it
  says `duplicate`, so two transactions of one account cannot have the same key.
* `2 merchant: ref Merchant on delete restrict` is a reference to a record of the `Merchant`
  aggregate; `on delete restrict` refuses to delete a merchant that a transaction still
  names. `3 memo: text` is text of any length.
* `child Card [pan: string(19)] unique` holds the customer's cards; `1 account: ref
  ../Account` refers to one of the same customer's accounts: `..` goes up from the card to its
  customer, then `Account` names the account type there.
* `child Note ordered` has no key: its records keep the order they were inserted in (IMS:
  a segment without a sequence field).
* `aggregate Merchant` is a second, separate tree, with its own key.
* `index card_by_pan on Customer/Card(pan) unique` finds the customer that holds a card
  number without knowing the customer; `unique`: no two cards anywhere have the same number.
  The index is written in the same transaction as the card.
* `index txn_by_merchant on Customer/Account/Txn(merchant) async` finds the transactions of a
  merchant; `async`: it is brought up to date after the transaction commits, not within it.
* `profile teller for service "teller-ui" { ... }` says what the service `teller-ui` may do
  (an IMS PSB). `consistency strong` reads the newest committed data. Each following line is
  a grant, a verb and a path; the path alternates types and keys, `{id}` standing for any key
  the caller names:
    * `get Customer/{id}/**` reads one customer and everything under it;
    * `list Customer/{id}/Account` lists a customer's accounts;
    * `range Customer/{id}/Account/{n}/Txn by posted limit 100` reads an account's
      transactions in a range of `posted`, at most 100 at a time;
    * `update Customer/{id}/Account/{n} fields(status)` changes an account's `status` and
      nothing else;
    * `insert Customer/{id}/Note` adds notes to a customer;
    * `lookup card_by_pan -> Customer` finds a customer through the index.

  Anything the profile does not grant is refused.

**The numbers before the fields** (`1 name`, `2 branch`) are the fields' identities. A
stored record keeps each value under its field's number, not under its name and not by its
position in the file. That is what lets a schema change: a field can be renamed and keep its
data, a new field takes a new number and records written before it read it as its type's default,
and a record written under an older version of the schema is still read correctly. A number
is never given to another field of a different type; planning the change refuses that. Each
type numbers its own fields, so `Customer`, `Account` and `Txn` each have a field `1`.
Keys (in square brackets) have no number: they are not fields but part of the record's
place in the tree, below. Details: [Schemas, field numbers](schemas.md#field-numbers).

## Path keys: the tree is the key order

Every record is stored under a **path key**: one component per level, root first, each
component made of the record type's code and its key ([path keys](spec/path-keys.md)).
Keys compare as byte strings, which gives three properties:

* a record's key is a prefix of the keys of all its descendants, so **a parent sorts
  before its subtree and every subtree is one contiguous key range**;
* siblings sort by type, then by key;
* the byte order of all keys is the **pre-order walk** of the trees.

For a customer that looks like this:

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/concepts-keys.svg"

<figcaption>A customer as a tree, and the same records as path keys, in key order on disk</figcaption>
</figure>

As paths:

```text
Customer/42
Customer/42/Account/1001
Customer/42/Account/1001/Txn/2026-12-03T10:14/1
Customer/42/Account/1001/Txn/2026-12-01T08:02/1
Customer/42/Account/2207
Customer/42/Card/4417…
Customer/43
…
```

(The keys are binary on disk; they are shown here as paths.)

## What follows from the layout

| You want | On tables | On OliviaDB |
|---|---|---|
| A whole customer | a lookup per related row in each table, then a join to rebuild it | **one range read** from `Customer/42` to the end of its subtree |
| A customer's accounts only | an index lookup on `account.customer_id` | the range of keys starting with `Customer/42/Account` |
| The next record in the hierarchy | a query per level | the next key |
| Skip a subtree | – | one seek past every key that starts with that record's key |
| A page of customers | an index scan, then more queries for their children | one range over the roots; their subtrees are not read |

Writing a new transaction under an account adds one key in that range. Nothing else
moves, and the rest of the customer stays available to other writers.

## Transactions

Every write is a serializable transaction. Several writes commit together, all or none
(`POST /v1/txn`, [HTTP API by example](http-examples.md#several-writes-as-one-transaction)).
A transaction's writer is answered only when its commit is durable, but readers are not held back
until then: another reader, or a change stream, can see a commit of native aggregates, agent state
or agent memory in the interval between its being appended and its being synced to the log (a group
commit interval, a few milliseconds at most). If the server dies in that interval, that commit is
lost although it was read, and its writer got no answer. See [features](features.md#8-dli)
for what the DL/I sync point does differently.
**A transaction may write any records of the database**: a transfer between two customers
(the debit, the credit and an entry on each account) is one ACID transaction, whichever
customers they are and wherever their records are stored, on one server, an HA pair or the
distributed engine. What one caller's transaction may span is part of its profile: `txn
scope aggregate` (the default, the rule of domain-driven design) keeps it to one aggregate
record; `txn scope cross` lets it write several, bounded by `max N records` and `on (A, B)`
([schema language](spec/schema.md#62-transactions)). Transactions are optimistic: on a
conflict the server retries, and after three conflicts it takes locks. Only a transfer to
another system, which no transaction can include, is done in idempotent steps
([transfers](guide-bank.md#transfers-between-customers)).

## Indexes, listings and search

Secondary indexes are declared in the schema (`index card_by_pan …`) and kept with the data,
synchronously or asynchronously. A listing of one child type reads only that type's keys.
Text search ranks the records a caller may read. See the [network API](network-api.md).

## Access is part of the schema

A **profile** says which aggregates, fields and rows a client may read or change, which
fields are masked, and what its transactions may span. Profiles are enforced by the server
for applications and AI agents alike ([agent data access](agent-data.md),
[MCP](mcp.md)).

## DL/I is the same model

IMS hierarchical databases are trees of segments in hierarchic sequence, which is exactly
the path-key order. That is why programs calling `CBLTDLI` run against OliviaDB unchanged:
"get next" is "next key" ([DL/I quick start](dli-quickstart.md)).

## Growing past one machine

Because keys are ordered and a subtree never straddles a cut, the key space divides into
ranges at aggregate boundaries. Today a server runs on one node, with a standby for high
availability ([high availability](ha.md)). Ranges replicated with Raft, with transactions
across ranges, are the plan for the distributed engine, in development for OliviaDB Enterprise
([multi-Raft plan](multi-raft.md)).

## With your coding agent

The [skills](skills.md) carry this model: ask an agent to find the aggregates of your own
data, and to show you why each boundary is where it is.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, propose OliviaDB aggregates for the tables in
    db/schema.sql: for each aggregate the root, its children and their keys, and the
    transactions in src/ that decided its boundary. Write it as schema/app.olv and check it
    with oliviadb schema check and oliviadb profile check.
    ```
