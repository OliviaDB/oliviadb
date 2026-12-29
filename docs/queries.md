<!-- SPDX-License-Identifier: Apache-2.0 -->
# Queries beyond a key

A typed client can read a node by its key, list a type by a key range, look a record up by an
exact index key, and search text or vectors. This page covers what goes further: **a range or a
prefix of an index**, **a filter over a page of a listing**, and **a count**. They keep the rule
of the rest of OliviaDB: every call has a cheap, bounded plan, and what the caller's profile
hides is never shown, not even by a count. The kinds of index these calls read are on the
[Indexes](indexes.md) page.

## What it is for

* "The accounts of customer `C1` opened in 2026": a range over an index on `(customer, opened)`.
* "Entries whose reference starts with `T:`": a prefix over an index on `ref`.
* "The notes of `C1` where `pinned = true`": a filter over a page of the listing, so that 1000 nodes
  need not travel to the client for ten.
* "How many entries does `A-1` have": a count.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/queries.svg"

<figcaption>A query reads one bounded page in key or index order; the profile's rows and the filter pick the matches; <code>next</code> continues</figcaption>
</figure>

## How it works

A listing (`GET /v1/aggregates/Shelf/first/Book`) and an index (`GET /v1/lookup/book_by_isbn`) are
both ordered key ranges, so a page of either is cheap. A query adds to that page, never to the work
per call:

| you ask | parameters | the call examines |
|---|---|---|
| an index range | `key` (leading parts), `from`, `to`, `prefix`, `after`, `limit` | at most 10 000 entries, skipping what your profile hides, until `limit` hits |
| a filter | `where`, `limit`, `after`, `from` on a listing | at most 1000 nodes, until `limit` matches |
| a count | `count=true`, `limit` | at most `limit` nodes or entries |

* **A page is bounded, and only a null `next` is the end.** With `where`, `limit` is the most
  **matches** a page holds. The server examines nodes from `after` until it has `limit` matches,
  reaches the end of the listing, or has examined 1000 nodes. So a page can hold fewer matches
  than `limit`, even none, and still have a `next`: follow `next` until it is `null`, never stop
  at a short or empty page. The server never stops short silently, and never scans a whole table
  for you. (Up to 0.6 `limit` was the number of nodes examined.)
* **A `next` is given back as it is.** Usually it is the key of the last node examined. When that
  node is one your profile does not show, `next` is an opaque text starting with `!`: it names no
  key, and is good for your caller and this listing: after a restart and on the other node of a
  pair it goes on (the server seals it under a key derived from the store's master key).
* **`count`** answers `{"count", "scanned", "next", "version"}`. A longer total is the sum of the
  pages; read them at one `as_of` version (the typed clients' `count()` does that).
* **Rights, rows and masks apply first.** A node your profile's `rows` rule hides is neither
  returned nor counted; with `where` or `count`, `limit` and `scanned` then count only the nodes the
  rule admits, and a tree's `each` only the children shown, so `next` never names a hidden node. A filter may name only a field your profile shows as stored: a field
  that a `mask` replaces or a grant leaves out is refused with 403, because the matches would
  tell the value.
* **Index ranges**: `key=a,b` fixes the first parts; `from` and `to` (both inclusive) bound the
  parts after them; `prefix=T:` means the next part is a string that starts with that text.
  `next` is passed back as `after`.

`where` is a JSON object: `{"pinned": true}`, or comparisons `{"amount": {"ge": "1.00", "lt": "5.00"}}`
(`eq`, `ne`, `gt`, `ge`, `lt`, `le`; all conditions must hold). Order comparisons work on numbers,
decimals, strings, dates and timestamps; other types compare for equality only.

Conditions combine with `and`, `or` and `not`, which nest: `{"or": [{"status": "open"}, {"status": "frozen"}]}`,
`{"not": {"kind": "fee", "amount": {"lt": "1.00"}}}`. The members of one object all hold (an implicit
`and`), so `{"pinned": true, "or": [...]}` is `pinned and (...)`. Truth is three-valued as in SQL: a
comparison of a field that has no value with a value is unknown, and `not` of unknown is unknown, so
`not (status = "open")` does not match a node without a status; ask for it with `{"status": null}`.
A filter holds at most 8 levels of `and`, `or` and `not` and 64 conditions (422 over that). A field of
the type that is itself called `and`, `or` or `not` is that field. The same object is the `where` of an
index lookup (the hits whose node matches; `limit` counts hits) and of a `check` in a transaction. A
field the profile masks is 403 in any branch.

<!-- test: http/14-where-bool.sh -->
```sh
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'where={"or":[{"price":{"lt":"9.00"}},{"title":"None"}]}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert [n["path"] for n in d["nodes"]] == ["Shelf/s1/Book/4", "Shelf/s1/Book/9780000000024"], d'
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'where={"not":{"price":{"lt":"9.00"}}}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert [n["path"] for n in d["nodes"]] == ["Shelf/s1/Book/9780000000017"], d'
```

`order=desc` lists in reverse key order, so the newest N of a counter-keyed listing is
`?order=desc&limit=20` (no read of the counter, no key arithmetic); `next` continues behind the last node
returned. `from=KEY` (inclusive) starts the listing at that key, or stops a descending one there. `to=KEY` (inclusive) ends an ascending listing there and, with `order=desc`, starts the descending listing there (it is the upper bound, so the newest N up to a key is `?order=desc&to=KEY&limit=N`).
`group_by=FIELD[,FIELD]`, with or without `count=true` or `aggregate` (it counts by itself), counts and totals per distinct value
(`groups: [{"key": {"kind": "fee"}, "count": 3, "aggregate": {...}}]`): the totals of a month per kind
are one request. A group key may also be `year(F)`, `month(F)` or `day(F)` of a `date` or `timestamp` field (a timestamp in UTC): the value cut to the first day of its year, month or day, shown as a date, as PostgreSQL's `date_trunc` does (`group_by=kind,month(posted)` gives `"key": {"kind": "fee", "month(posted)": "2026-12-01"}`); on another type of field it is a 422. Like a count it is one page (`limit` nodes examined); the groups of a longer
listing are merged by key over the pages.

<!-- test: http/15-order-group.sh -->
```sh
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'order=desc' --data-urlencode 'limit=1' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert [n["path"] for n in d["nodes"]] == ["Shelf/s1/Book/9780000000024"] and d["next"] == "9780000000024", d'
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'from=9780000000024' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert [n["path"] for n in d["nodes"]] == ["Shelf/s1/Book/9780000000024"], d'
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'group_by=title' --data-urlencode 'count=true' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["groups"] == [{"key": {"title": "Bread"}, "count": 1}, {"key": {"title": "Counted"}, "count": 1}, {"key": {"title": "Soup"}, "count": 1}], d'
```

## Try it

With the server and variables of the [network API](network-api.md#your-first-request)
(the docs-as-tests run this block after that page's requests have created `Shelf/first` and its book):

<!-- test: http/15b-queries-try-it.sh -->
```sh
curl -fsS -G "$OLIVIADB_URL/v1/aggregates/Shelf/first/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'where={"price":{"ge":"8.00"}}' --data-urlencode 'limit=50'
curl -fsS -G "$OLIVIADB_URL/v1/lookup/book_by_isbn" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'prefix=97800000000' --data-urlencode 'count=true'
```

## Ask by field, not by index

A program that names an index (`/v1/lookup/book_by_isbn`) depends on it: rename the index or replace it by
a wider one and the call fails, although the question "the book with this ISBN" is still valid. `find`
asks by the fields of a node type and lets the server choose the index:

`GET /v1/find/<type>?by=<field>[,<field>...]&key=<value>[,<value>...]`

* The server picks a **synchronous** index of the type, without a condition (`where` clause), whose
  leading parts are exactly the fields of `by` (any order; `key` lists the values in the order of `by`).
  Among several it prefers one your profile grants a `lookup` on, then one with no more parts than
  `by`, then a unique one, then the first name.
* **Without such an index the request is refused**, 422 `no-index`, and the message names the index to
  declare. It never turns into a scan, so every answer still has a cheap plan. The same field of an
  asynchronous index is not used: its answer may be late, ask it by name with `lookup`. This holds for
  a type with no index at all (422, not 404), and when the only index on the fields is partial or
  asynchronous the message says that index is not used by a find instead of asking you to declare a
  duplicate. A field in `by` that the type does not have is 422 `no field <name>`; a type that does not
  exist is 404.
* The answer is the lookup's, and its `index` member says which index served it. `limit`, `after`,
  `count` and `where` mean what they mean for a lookup. The grant is still the `lookup` of the index
  (a profile that grants no lookup on any index of the type gets 403).
* `lookup` by the index name stays for a caller that wants a range (`from`, `to`, `prefix`).

<!-- test: http/15c-find.sh -->
```sh
curl -fsS -G "$OLIVIADB_URL/v1/find/Shelf/Book" -H "Authorization: Token $OLIVIADB_KEY" \
  --data-urlencode 'by=isbn' --data-urlencode 'key=9780000000093' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["index"] == "book_by_isbn", d'
```

Every typed client has them as calls, and the code generator's conditions leave out a field the
profile masks, so a filter on one does not compile (Python: type-check):

The examples are the bank example's (`spec/schema/examples/bank.olv`: the listing of the
transactions of an account, and `index txn_by_merchant on Customer/Account/Txn(merchant, posted desc)`).

=== "Rust"

    ```rust
    let txns = || Customer::key("C1").account("A1").txns();
    let page = db.list(txns()).where_(TxnWhere::default().merchant(Ref::new("M1"))).limit(50).send()?; // page.next continues
    let n = db.list(txns()).where_(TxnWhere::default().amount_cmp(Cmp::Lt, dec("0"))).count()?;
    let hits = db.lookup(Index::txn_by_merchant_range("M1")).limit(100).page()?;            // hits.hits, hits.next
    let m1 = db.lookup(Index::txn_by_merchant_range("M1")).count()?;
    ```

=== "Java"

    ```java
    var txns = Customer.key("C1").account("A1").txns();
    Page<Txn> page = db.list(txns, w -> w.merchant(new Ref<>("M1"))).limit(50).send();
    long n = db.list(txns, w -> w.amount(Where.Order.LT, BigDecimal.ZERO)).count();
    LookupPage<Customer> hits = db.range(Index.txnByMerchantRange("M1")).limit(100).page();
    long m1 = db.range(Index.txnByMerchantRange("M1")).count();
    ```

=== "TypeScript"

    ```ts
    const txns = Customer.key("C1").account("A1").txns();
    const page = await db.list(txns, { where: { merchant: new Ref<Merchant>("M1") }, limit: 50 });
    const n = await db.count(txns, { where: { amount: { lt: Decimal.parse("0") } } });
    const hits = await db.lookupPage(Index.txnByMerchantRange("M1"), { limit: 100 });
    const m1 = await db.lookupCount(Index.txnByMerchantRange("M1"));
    ```

=== "Python"

    ```python
    txns = Customer.key("C1").account("A1").txns()
    page = db.list(txns, where=Txn.Where(merchant=Ref("M1")), limit=50)        # page.next continues
    n = db.count(txns, where=Txn.Where(amount=Cmp(lt=Decimal("0"))))        # the sum of the pages
    hits = db.lookup_page(Index.txn_by_merchant_range("M1"), limit=100)
    m1 = db.lookup_count(Index.txn_by_merchant_range("M1"))
    ```

A count over several pages reads every page at the first page's version (`as_of`), so a profile
that does not allow reads as of a time (`consistency strong`) is answered 403 past the first page.
The typed clients of 0.5.5 answer that 403 by reading the page again without `as_of`, so the
count is the sum of pages read as the data change; on a raw request (`curl`, the untyped API),
count with a `limit` that covers the listing, or use a profile that allows `as_of`.

A generated `Index.name_range(parts)` takes the leading parts of a non-unique index but the last one
(none for a one-part index) and bounds the rest with `from`/`to` or `prefix`.

The method of a field or index whose name is a Rust keyword keeps one underscore: the comparison
of a field `ref` is `ref_cmp`, and the `_range` method of an index `type` is `type_range` (the
generated code does not warn under `non_snake_case`).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, in my schema, add an index on Account(customer, opened) and a
    profile grant `lookup account_by_customer_opened -> Customer`. Then write the typed query
    for "accounts of C1 opened in 2026" with a range, read every page by following next, and
    check with `oliviadb profile check` that the plan is a bounded index range.
    ```

## Sum, min and max of a field over a listing

A listing takes `aggregate=sum:FIELD`, `min:FIELD` or `max:FIELD`: the aggregate of a field over the
nodes the page examined and the profile shows (and `where` matched). It is a bounded read like a count:
`limit` nodes from `after`, with `prefix` and `to`, within the listing grant's `limit`.

```sh
# the balances of C1's accounts opened in the first 50 keys: exact sum, one page
curl -H "Authorization: Bearer $KEY" \
  "$URL/v1/aggregates/Customer/C1/Account?aggregate=sum:balance&limit=50"
# {"count":2,"scanned":2,"next":null,"version":"...","aggregate":{"op":"sum","field":"balance","value":"350.00","values":2}}
```

* **Exact.** A sum of integers or decimals is exact, as PostgreSQL's `sum` of `numeric` is
  ([PostgreSQL, Aggregate Functions](https://www.postgresql.org/docs/current/functions-aggregate.html)):
  its `value` is text, the integer or the decimal at the field's scale. It is held in 38 digits; a sum that
  does not fit is 422 `aggregate overflow`, never a wrapped number. A float has no sum (it would depend on
  the order of the additions) but has `min` and `max`, like strings, dates and timestamps.
* **Null and empty.** A node without a value (an optional field left out) is ignored and an aggregate of no
  value is `null` (with `values: 0`), as in PostgreSQL. Count and sum of an empty range are not 0 here:
  `count` is 0 and the sum is `null`.
* **Pages.** One request is one page; follow `next` and add the sums, or take the least or greatest
  value of the pages. Do it at one `as_of` version (as `count()` does); the typed clients do it for you (below).
* **Typed.** The generated code has a handle per field the profile shows as stored (`Note.Fields.amount()`
  in Java, `NoteFields::amount()` in Rust, `NoteFields.amount` in TypeScript, `Note.Fields.amount` in Python),
  and the listing's `sum`, `min` and `max` take it; the clients follow `next` at one `as_of` version and
  combine the pages exactly. A masked or hidden field has no handle, `sum` takes only integer and decimal
  handles (a float has `min` and `max`), and the result is none for no value:

  === "Rust"

      ```rust
      let total: Option<Decimal> = db.list(Note::all()).sum(NoteFields::amount())?;   // exact
      let first: Option<Date> = db.list(Note::all()).min(NoteFields::booked())?;
      ```

  === "Java"

      ```java
      Optional<BigDecimal> total = db.list(Note.all()).sum(Note.Fields.amount());
      Optional<LocalDate> last = db.list(Note.all()).max(Note.Fields.booked());
      ```

  === "TypeScript"

      ```ts
      const total: Decimal | undefined = await db.sum(Note.all(), NoteFields.amount);
      const last = await db.max(Note.all(), NoteFields.booked, { where: { kind: "fee" } });
      ```

  === "Python"

      ```python
      total: Decimal | None = db.sum(Note.all(), Note.Fields.amount)
      last = db.max(Note.all(), Note.Fields.booked, where={"kind": "fee"})
      ```

  The sum of an integer field is the language's wide integer (`i128`, `BigInteger`, `bigint`, `int`);
  a total that does not fit is an error, never a wrapped number.
* **Masks.** Only a field the profile shows as stored can be aggregated: a masked field or one left out by
  `fields(...)` or `except` is 403, as in `where`. A node a `rows` rule hides is in no aggregate.
* **MCP.** `aggregate_read` takes the same `aggregate` argument.

## Switches and limits

* There is nothing to switch on: the parameters are part of the read routes. A listing needs the
  `list` grant (its `limit` bounds `limit` here too), an index the `lookup` grant.
* `oliviadb profile check` and the profile read mode (`?profile=...`) show the plan:
  `key_range_filter` for a filter, `key_range_count` for a count and `key_range_aggregate` for a sum, min or max, with the number of nodes visited.
* Not offered, and open in the [gaps](status.md): `sum`, `min` or `max` over an index range, an `aggregate=avg`
  (ask for the sum and the count), sorting by anything but the key (an index gives another order).
* **Typed rows for the SQL projection: a decision, not a gap.** The typed clients do not
  generate row types for the SQL projection (`oliviadb codegen` makes the types of the
  aggregates, which the typed queries above return). The projection speaks the PostgreSQL wire
  protocol and publishes its tables and columns in `information_schema` and `pg_catalog`
  ([SQL](sql.md)), which is what the code generators of the PostgreSQL ecosystem read; a
  second generator of ours would have to follow every one of their conventions. So use the
  generator your language already has, pointed at the projection (read-only, over TLS), and
  use the typed client when you want the aggregate's own types, with its grants and masks.
  SQLAlchemy Core and ORM work with declared tables and classes as well as reflection
  (`sqlacodegen` generates declarative classes for the tables of a schema). A generator that
  fails on the catalog is a bug to report, with the statement it sent.
