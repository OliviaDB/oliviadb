<!-- SPDX-License-Identifier: Apache-2.0 -->
# Designing aggregates: pitfalls

The limits an application meets are documented where each feature is, and found, in practice,
when they fail. This page gathers the ones that a first schema runs into, in the order a small
ledger meets them. Each paragraph says what happens, why, and what to do at design time.
`oliviadb profile check` and `oliviadb schema plan` report several of them before the first
request.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/design-pitfalls.svg"

<figcaption>A ledger's account and its entries are one aggregate record, the unit of a
transaction; what one call reads of it is bounded, and the writers of the record take turns.</figcaption>
</figure>

The examples below are run by CI against the server built from this repository (the
`schema-pitfalls` and `http` groups of `tools/docs-snippets.py`); the schema is the one on this
page, and the HTTP ones use the shelf of [HTTP examples](http-examples.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, review our .olv file against the pitfalls page of the
    OliviaDB docs: list every child type that can grow without a bound, every profile that
    reads it with a tree read, and every field added since version 1. Run `oliviadb profile
    check` and `oliviadb schema plan` and show their warn lines.
    ```

## Unbounded children and tree reads

A tree read (`?tree=true`) returns a record with its subtree, at most
**1000 nodes** below the requested node (the node itself is not counted), not per listing; a bigger tree is cut at 1000 and its
`next` member names each listing that was stopped, with the position to continue from (the typed
clients then report `is_tree` false: a list in a cut tree is not complete). Children that grow with time (entries of
an account, notes of a customer) pass that limit in production although every test passed.
Design for it:

* read the growing child with a listing (`list` or `range` grant, `limit` and `after`), and
  the bounded part of the record with a tree read;
* or read the tree with `each=N`: it keeps the first N children of every listing, and the
  node says which listings it cut and where they go on (`"next"`, see
  [network API](network-api.md#native-aggregates));
* close periods: move old entries to an archive aggregate, or key the entries by period, so
  the live record stays small.

`profile check` warns of a `get Type/{id}/**` grant that covers a child type the same profile
pages through or inserts into. The ledger of this page:

<!-- test: schema-pitfalls/ledger.olv -->
```text
schema ledger version 1

aggregate Account {
  key id: string(8)
  balance: decimal(18,2)
  next_seq: int64
  status: enum { open = "O", closed = "C" }

  child Entry [seq: int64] unique {
    amount: decimal(18,2)
    ref: string(20)
  }
}

index entry_by_ref on Account/Entry(ref) unique

profile teller for service "teller" {
  get    Account/{id}/**
  list   Account/{id}/Entry limit 100
  insert Account
  insert Account/{id}/Entry
  update Account/{id} fields(balance, next_seq, status)
}
```

is accepted, with a warning on the grant that reads the growing child inside a tree:

<!-- test: schema-pitfalls/01-check.sh -->
```sh
oliviadb profile check ledger.olv
```

<!-- test: schema-pitfalls/01-check.out -->
```text
ok   teller: get Account/{id}/** -> key prefix (subtree)
warn teller: get Account/{id}/** includes Entry, which this profile also lists, ranges over or inserts into, so it can grow without a bound: a tree read of a record with more than 1000 nodes is cut at 1000; read it with each=N or list it
ok   teller: list Account/{id}/Entry limit 100 -> key prefix
ok   teller: insert Account -> key (insert at the root)
ok   teller: insert Account/{id}/Entry -> key (insert under a named parent)
ok   teller: update Account/{id} fields(balance, next_seq, status) -> key
5 paths, all with a cheap plan, a search grant or a declared scan
```

The check only knows what the profile does: a child type no profile pages through or inserts
into is not warned about, and the schema cannot declare a bound (see [Designs considered](considered.md)).

A tree read cut by `each` says which listings it cut and where each goes on. With the shelf
of the HTTP examples, whose `Book` children are more than one:

<!-- test: http/12-pitfalls-each.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/aggregates/Shelf/s1?tree=true&each=1" \
  -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert len(d["children"]["Book"]) == 1 and "Shelf/s1/Book" in d["next"], d'
```

`next` maps the path of each cut listing to the value to pass as `after` to a listing of that
path (with the tree's `version` as `as_of`).

## A child that is a thing of its own

A child belongs to one parent: it is stored with it and deleted with it. Put parts under projects
and three things go wrong: a part that two projects use is stored twice, so renaming it in one
project leaves the old name in the other; a part no project uses yet cannot be stored; and
deleting a project deletes the only record of its parts. The fix is the same as in any
relational design: make the part an aggregate (`aggregate Part`) and let the project's child hold
a `ref Part`, as in [One record in several hierarchies](multiple-hierarchies.md).

`oliviadb schema check` hints at this where another aggregate has a `ref` to a child type. From
the schema alone this is a guess, so it only looks for that one sign. A child that does belong
to its parent (a ledger entry, an order line) says so with `owned "reason"` and the hint goes.

## Hot records

The unit of a transaction is one aggregate record (`txn scope aggregate`, the default), so a
balance and its entries live in one record, and every posting to an account writes the same
record. Writers of one record take turns. A precondition on the whole node (`unchanged`) fails
(412) whenever any other writer changed it, so a hot account spends its time on retries, not
on work: with 8 threads posting 10 entries each to one account, a read-and-`unchanged` posting
was refused 234 times for 80 postings. The server retries a transaction that conflicts by
itself, so write what needs no read:

* **a number from the record, used as a key**: an `update` with `add` binds the new value with
  `as`, and a later path of the same transaction uses it as `$name`. The entry's key is a
  sequence the server assigned inside the transaction (the shelf's `count` stands for the
  account's `next_seq`; its books are keyed by the number as text):

<!-- test: http/10-pitfalls-seq.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/txn" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"ops":[{"op":"update","path":"Shelf/s1","add":{"count":1},"as":"n"},
              {"op":"insert","path":"Shelf/s1/Book/$n","fields":{"title":"Counted","price":"1.00"}}]}' \
  | python3 -c 'import json,sys; r=json.load(sys.stdin)["results"]; n=r[0]["values"]["count"]; assert r[1]["path"] == "Shelf/s1/Book/%d" % n, r'
```

* **a condition on a value**: `check` fails the transaction only when the value differs, not
  when another field of the node changed, so a closed account refuses a posting while the
  balance moves under it. A refused check is a 412 whose problem document names the field:

<!-- test: http/11-pitfalls-check.sh -->
```sh
curl -sS -o check.json -w '%{http_code}' "$OLIVIADB_URL/v1/txn" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"ops":[{"op":"check","path":"Shelf/s1","where":{"count":{"lt":0}}},
              {"op":"update","path":"Shelf/s1","add":{"count":1}}]}' > code.txt
test "$(cat code.txt)" = 412
python3 -c 'import json; d=json.load(open("check.json")); assert d["field"] == "count" and d["op"] == "lt", d'
```

Keep what many writers touch small, and spread what does not have to be atomic over several
records. Keep a running total out of a transfer between customers (it would make every transfer
write the same record), or split it.

## References

A `ref` field holds the target's levels **below where the reference starts** (`ref Merchant`
holds the merchant's key, `ref ../Account` the account's key under the same customer), not a
path. A write checks that the target exists (422 otherwise).

## N+1 across aggregates

Inside one aggregate there is no N+1: a tree read returns the record with its subtree in one call.
Across aggregates there is. A `ref` field names a node of another aggregate, and a page of 100
accounts that each show their customer's name is one listing and 100 reads, 101 round trips, each
read at its own version. Read the targets together:
`POST /v1/aggregates:batchGet` takes up to 100 node paths (10 with `tree`) and answers one item per
path, all at one version. The profile is checked per path, so a customer the caller may not read
is that item's 403 or 404 and the other items are answered. With the shelf of the HTTP examples:

<!-- test: http/13-pitfalls-batch.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/aggregates:batchGet" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"paths":["Shelf/s1","Shelf/nothing-here","Shelf/s1"]}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); r=d["results"]; assert [x["status"] for x in r] == [200, 404, 200] and r[0]["node"]["path"] == "Shelf/s1" and "version" in d, d'
```

The typed clients have it as `get_many` / `getMany` (Rust, Python, TypeScript): it takes the paths
and answers one outcome per path, in order. The paths of a page's targets are built from the
`ref` values the page holds (a ref holds the target's key below where the reference starts), and
`get` on the target type must be in the profile. Reading the page's targets at the page's own
version needs `as_of allowed`: give the page's `version` as `as_of`. A listing can also carry the
targets itself: `?include=FIELD` on the list call adds each node's referenced record to the answer
([one record, several hierarchies](multiple-hierarchies.md)), and the typed clients have an
[`include`](typed-clients.md#include-the-records-a-page-refers-to) for the `ref` fields of a page.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, find every loop in our service that reads a record by
    a `ref` value taken from a listing, and replace it with one batchGet (or the typed client's
    getMany / include). Show the request count before and after.
    ```

## Limits of one call

| What | Limit |
|---|---|
| a listing (`limit`) | 1 to 1000, default 100, and within the grant's `limit`: a request above the grant is refused (403) |
| a tree read | 1000 nodes below the requested node, a bigger tree is cut and its `next` names the cut listings; `each` 1 to 1000 |
| a change-stream batch (`limit`) | 1 to 1000, default 100; a value outside is refused (422) |
| a text search | at most 100 000 nodes of the aggregate; 501 beyond |

Nothing is cut silently: a page that stops short says so with its `next`.

## Copying values into a new field (a backfill)

A field cannot change its type in place: `oliviadb schema plan` refuses it and says to add a new field
and copy the values. Do not write the copy loop yourself: `oliviadb migrate` pages
through the nodes, copies with a `check` on the old value (a concurrent writer is not overwritten),
records its position in the database and resumes after a kill. The steps, including the period in
which your code writes both fields, are on [Data migrations](migrations.md).

## Compatible changes: reads, and writes

`schema plan` accepts a new field and the server reads old data with the field's default. An
**insert** names every field of the type, so after a field is added, the inserts of a client
generated from the older version are refused (422) until it is regenerated; `plan` says so
with a `warn` line. Deploy the server, then the clients that insert, and only then rely on
the field. A changed type is refused; add a new field and copy the values.
The first schema a server starts with is the deployed one from that start, written or not.
Adding a field to the ledger:

<!-- test: schema-pitfalls/ledger-v2.olv -->
```text
schema ledger version 2

aggregate Account {
  key id: string(8)
  balance: decimal(18,2)
  next_seq: int64
  limit_amount: decimal(18,2)
  status: enum { open = "O", closed = "C" }

  child Entry [seq: int64] unique {
    amount: decimal(18,2)
    ref: string(20)
  }
}

index entry_by_ref on Account/Entry(ref) unique

profile teller for service "teller" {
  get    Account/{id}/**
  list   Account/{id}/Entry limit 100
  insert Account
  insert Account/{id}/Entry
  update Account/{id} fields(balance, next_seq, status)
}
```

<!-- test: schema-pitfalls/02-plan.sh -->
```sh
oliviadb schema plan ledger-v2.olv --against ledger.olv
```

is accepted with a warning: an insert from a client of version 1 is refused until it is
regenerated.

<!-- test: schema-pitfalls/02-plan.out -->
```text
warn    field Account.limit_amount: added (number 4; older versions read without it); nodes written before the change read 0 for it, which looks like a real value; inserts that do not give it are refused, so clients of the older version cannot insert until they are regenerated; consider `optional` plus a `backfill` instead, so that absent is absent
plan accepted
```

## Transaction scope

One transaction is one aggregate record unless a profile says `txn scope cross` (at most N
records of the aggregates it names, all or none). A transfer between two customers of the same
server is a `cross` transaction. A transfer to another system cannot be one: it is a saga,
steps that are each atomic in their record (the debit with a `Transfer` record, the sending,
the mark that it was sent), each safe to repeat. The [banking guide](guide-bank.md) builds both.
