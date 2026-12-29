<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: repositories and queries

A **repository** reads the objects of one class. The handle `db` writes them. This page goes on from
[the model](model.md): the same `shop.py`, the same server.

## Reading

| Call | Gives |
|---|---|
| `find(address)` | the object, or `None` |
| `get(address)` | the object, or your `not_found` exception (else `NotFoundError`) |
| `get(address, fetch=lambda c: [c.orders])` | with the children named, at one version |
| `get_all(addresses)` | in their order; a missing one is not found. Over 100 are several requests |
| `list()`, `list(parent)` | a listing |
| `find_by(fields, value)` | by a unique index: one object, or `None` |
| `list_by(fields, values)` | by an index that is not unique: a listing |

`fields` is a field, or a list of the index's fields in order: `lambda c: c.email`.

## Listings

A listing is lazy: iterating it reads every page, `page()` reads one. Each option returns a new
listing.

| Option | Means |
|---|---|
| `from_(key)`, `to(key)` | the lower and upper key, both inclusive |
| `where(lambda o: o.total >= x)` | a condition on fields, evaluated by the server |
| `limit(n)` | the most objects of one page |
| `descending()` | reverse key order |
| `after(page.cursor)` | go on behind a page |
| `as_of(version or datetime)` | the state at that moment (the profile must say `as_of allowed`) |
| `snapshot("required")` | all pages from one state, or a refusal |

`descending()` turns a listing by key around. An index listing (`list_by`) comes in the order of the
index itself (a part declared `desc` in the index runs from the highest), and `descending()` on it is
refused with 400.

The newest `n` of a child whose key orders by time is `.descending().limit(n).page()`. A walk never
stops short without an error.

`queries.py`:

<!-- test: guide-model-python-classes/queries.py -->
```python
import os
from decimal import Decimal

from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb, NotLoaded
from shop import SHOP, Customer, Email, Order

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SHOP)
customers = db.repository(Customer)
orders = db.repository(Order)
ann = db.ref(Customer, "c1")

for n, total in ((2, "15.00"), (3, "99.00"), (4, "7.00")):
    db.insert_under(ann, Order(f"o-{n}", Decimal(total)))

# One node, or none; with its children; several at once.
print(customers.find(db.ref(Customer, "nobody")))
with_orders = customers.get(ann, fetch=lambda c: [c.orders])
print([o.number for o in with_orders.orders])
print([o.number for o in orders.get_all([ann.child(Order, "o-3"), ann.child(Order, "o-1")])])

# Children are read only when asked for.
try:
    list(customers.get(ann).orders)
except NotLoaded:
    print("orders were not fetched")

# Listings: iterate for all, page() for one page.
listing = orders.list(ann)
print([o.number for o in listing.from_("o-2").to("o-3")])
print([o.number for o in listing.where(lambda o: o.total >= Decimal("15.00"))])
page = listing.descending().limit(2).page()
print([o.number for o in page.items], page.has_more)
print([o.number for o in listing.descending().limit(2).after(page.cursor).page().items])
```

<!-- test: guide-model-python-classes/03-queries.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 queries.py
```

<!-- test: guide-model-python-classes/03-queries.out -->
```text
None
['o-1', 'o-2', 'o-3', 'o-4']
['o-3', 'o-1']
orders were not fetched
['o-2', 'o-3']
['o-1', 'o-2', 'o-3']
['o-4', 'o-3'] True
['o-2', 'o-1']
```

## Writing

| Call | Does |
|---|---|
| `insert(entity)` | a new root |
| `insert_under(parent, entity)` | a new child of an address or an entity |
| `save(entity)` | sends the changed fields; refused if the node changed since it was read |
| `update(before, after)` | the same, for records and frozen classes |
| `save_by_field(entity)` | guards only the changed fields: two writers of different fields both succeed, and no rule between two fields holds |
| `delete(entity)` | guarded like `save`; `delete(address)` deletes without a guard |

`delete` removes a node with everything below it, children that somebody added after
you read it included. To be refused in that case, read the node with `fetch` and delete it in one
[transaction](transactions.md). Inserts and saves write one node each. `save` with no change
sends nothing. Every write returns a **receipt** with `address`, `version`, `outcome`, `replayed` and,
where the server returned the node whole, `value`; your object is then up to date. Where it was not
returned the object is stale, and the next `save` raises `StaleEntity`: read it again.

For many inserts in one request, queue them in a [transaction](transactions.md).

## Totals, search, change streams

Counts, sums, grouping, text and vector search, change streams and agent memory are not calls on your
classes. Use the generated client or the client's own methods beside the model, on the same
connection ([typed clients](../../typed-clients.md), [queries](../../queries.md)).

[Changes, history and agent memory](beyond.md) has tested examples of the calls beside the model.

## A page cursor as text

A cursor is opaque text: a web service hands it out and takes it back.

```python
from oliviadb.v2 import Cursor

next_text = str(page.cursor) if page.cursor else None      # into the answer of your service
listing = listing.after(Cursor(after))                     # and back from ?after=
```

A cursor belongs to its listing: the same parent, node, index and values, `from_` and `to`, order and
condition; only `limit` may differ. A cursor of another customer's orders, of another index or of the
opposite order, a text that was cut or changed, and a made-up or empty text all raise `oliviadb.model.InvalidCursorError` (status 400) before
anything is sent. The caller sent it, so answer 400. A condition with a value computed anew for each
request (a moment counted from now) makes another listing each time: carry that value from the first
page to the later ones.

The checksum in the text catches mistakes and is no signature. A cursor can be read (it is base64url)
and can hold keys of the listing: the key the next page starts behind. It grants nothing, since the
server checks every request against the profile. Where a caller of your service must not alter the
position, sign the text and check the signature before you give it to `after`. A signature does not
hide the text: keep the cursor on your server, or encrypt it, where its keys are not for the caller.

<!-- test: guide-model-python-classes/signed_cursor.py -->
```python
import hashlib
import hmac


def sign(cursor: str, key: bytes) -> str:
    return f"{cursor}~{hmac.new(key, cursor.encode(), hashlib.sha256).hexdigest()}"


def open_signed(signed: str, key: bytes) -> str | None:
    """The cursor's text, or None when the signature is not of it."""
    cursor = signed.rpartition("~")[0]
    return cursor if hmac.compare_digest(sign(cursor, key).encode(), signed.encode()) else None


key = b"32 bytes from your secret store."
signed = sign("the text of page.cursor", key)
print(open_signed(signed, key))
print(open_signed("T" + signed[1:], key))
```

<!-- test: guide-model-python-classes/09-cursor.sh -->
```sh
python3 signed_cursor.py
```

<!-- test: guide-model-python-classes/09-cursor.out -->
```text
the text of page.cursor
None
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a repository class for <aggregate> on the OliviaDB
    model: the reads our screens need, using an index for each lookup by business key and a paged
    listing for each list. Add a test that runs them against `oliviadb dev` and show me its output.
    ```
