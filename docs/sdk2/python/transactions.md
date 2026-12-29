<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: transactions

A transaction is a function. It **reads first, then writes**; when it returns, everything it queued
is sent as one request that happens completely or not at all. When data it read changed meanwhile,
the function runs again.

```python
result = db.run_txn(work)          # work(tx); run again when a read node changed
result = db.transaction(work)      # once
```

The server's transaction is serialisable. Your function is optimistic: it sees no snapshot while it
runs, and it is protected exactly by what it read.

| In a transaction | What the commit depends on |
|---|---|
| `tx.get`, `tx.find`, `tx.get_all`, reading a `Ref` | the node as read; a node that was not there must still not be there |
| `tx.get(.., fetch=..)`, `tx.list(Class, parent)` | the node and everything under it |
| `tx.peek` | nothing |
| `tx.find_by_unguarded`, `tx.list_unguarded`, `tx.list_by_unguarded` | nothing: `get` what your decision rests on |

Writes that need no read: `tx.increment(target, field, amount)`, `tx.set(target, field, value)`,
`tx.check(target, condition, raises=X)`, `tx.require(target, lambda c: c.within_credit)`. Writers of
`increment` on one record do not conflict. A `require` of an `after` condition is judged on the
result of the whole transaction.

`work.py` (it goes on from [the model](model.md)):

<!-- test: guide-model-python-classes/work.py -->
```python
import os
from decimal import Decimal

from oliviadb import OliviaDbClient
from oliviadb.model import AlreadyCommitted, ConcurrentUpdate, EntityDb, ReadAfterWrite, Tx
from shop import SHOP, CreditExceeded, Customer, Order

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SHOP)
customers = db.repository(Customer)
ann = db.ref(Customer, "c1")


def place(tx: Tx, number: str, total: Decimal) -> Decimal:
    customer = tx.get(ann)  # read first
    tx.increment(ann, lambda c: c.owed, total)  # then write
    tx.require(ann, lambda c: c.within_credit)
    tx.insert_under(ann, Order(number, total))
    return customer.owed + total


print("owed", db.run_txn(lambda tx: place(tx, "t-1", Decimal("100.00"))))

# The application's own key: the same work is done once, after a restart too.
for attempt in (1, 2):
    try:
        db.run_txn(lambda tx: place(tx, "t-2", Decimal("10.00")), key="order t-2")
        print("placed")
    except AlreadyCommitted as done:
        print("already placed:", len(done.result.receipts), "writes")

# A declared condition refuses the whole transaction.
try:
    db.run_txn(lambda tx: place(tx, "t-3", Decimal("1000.00")))
except CreditExceeded as refused:
    print("refused:", refused)

# A stale save: somebody else wrote the node after it was read.
mine, theirs = customers.get(ann), customers.get(ann)
theirs.note = "calls on Mondays"
db.save(theirs)
mine.note = "prefers email"
try:
    db.save(mine)
except ConcurrentUpdate:
    fresh = customers.get(ann)
    fresh.note = "prefers email"
    db.save(fresh)
print(customers.get(ann).note)


def wrong_order(tx: Tx) -> None:
    tx.increment(ann, lambda c: c.owed, Decimal("1.00"))
    tx.get(ann)


try:
    db.run_txn(wrong_order)
except ReadAfterWrite:
    print("read first, then write")
```

<!-- test: guide-model-python-classes/04-work.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 work.py
```

<!-- test: guide-model-python-classes/04-work.out -->
```text
owed 100.00
placed
already placed: 3 writes
refused: over the credit limit
prefers email
read first, then write
```

## Write only if nothing changed since the read { #if-version }

A web application reads a node in one request and writes it in a later one. Hand the version of what
you showed to the browser as the `ETag`, and give it back to the write as `if_version=`: the write happens
only if the node was not written since. Otherwise it is `ConcurrentUpdate`, and nothing is written.

* What counts is the node itself. A write of another node, of a child or of the parent does not
  refuse it.
* A node deleted and made again is refused.
* A version older than the history the server keeps is refused too (the same exception, with status 410): read again.
* The version says when the node was read. It is not a counter of the node: it moves with writes
  anywhere. Hand it back as it came, and do not compare two of them yourself.
* In a transaction that runs again, your version stays the one you gave. A run that it refuses is
  not repeated.
* The typed model, and so this argument, runs over HTTP.

<!-- test: guide-model-python-classes/etag.py -->
```python
import os

from oliviadb import OliviaDbClient
from oliviadb.model import ConcurrentUpdate, EntityDb
from shop import SHOP, Customer

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SHOP)
customers = db.repository(Customer)
ann = db.ref(Customer, "c1")


def show() -> str:
    """GET: the ETag of what the page shows."""
    return f'"{customers.get(ann).version}"'


def edit(note: str, if_match: str) -> int:
    """PUT with If-Match: 204, or 412 when the customer was written since the GET."""
    customer = customers.get(ann)
    customer.note = note
    try:
        db.save(customer, if_version=if_match.strip('"'))
    except ConcurrentUpdate:
        return 412
    return 204


etag = show()
print(edit("calls on Fridays", etag))
print(edit("prefers email", etag))  # the ETag from before that write
print(edit("prefers email", show()))
```

<!-- test: guide-model-python-classes/09-etag.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 etag.py
```

<!-- test: guide-model-python-classes/09-etag.out -->
```text
204
412
204
```

## When work runs again

Only when a node it read has changed: four attempts in all, with short pauses
(`max_attempts=`). A failed `check` or `require`, or an insert of a node that exists, is not run
again. Because `work` may run more than once, send mail and take payments after the commit.

## Options of a transaction

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `key` | none | a durable key of your application: work whose key has committed is not run again, and you are told it already committed | a thing that must happen once across restarts |
| `max_attempts` | 4 | how often the work runs at most when the data it read changed | more for a node that many writers change |

They are keyword arguments of `db.run_txn(work, ...)`.

## When the answer is lost

With `idempotency keep` in the profile the SDK sends every write under a key of its own and, when no
answer comes, sends the same request again. If that fails too you get `OutcomeUnknown` with the key:
`db.txn_result(key)` says whether it committed.

Give `run_txn` your own durable key (the id of the order, of the message) to do a thing once across
restarts. When the key has a stored result, `work` is not run and `run_txn` raises
`AlreadyCommitted`: **this is the success path of a restart**, and `result` holds a receipt for each
write. The server keeps the result for
the profile's `idempotency keep`. After that it no longer knows the key, and a repeat under it runs
the work again as a new request. Where a repeat can come later than that, make it harmless in the data:
give the node that the work inserts the request's own id as its key, so that the second insert is
refused because the node exists.

## Two copies of one request at once

A key names **one set of writes**. A copy that arrives after the first has committed finds the stored
result and does not run the work (`AlreadyCommitted`). Copies that run **at the same moment** find none, so
each runs it: when they queue the same writes, each succeeds; when they differ, for example because
the work takes the current time or makes an id itself, the later one is refused with 409
`idempotency-conflict` (`oliviadb.IdempotencyConflictError`).

So take such values from the request where you can, and otherwise take them before the first attempt
and store them with the record. Copies of a request each have their own, so treat a conflict whose key
has a result as done and read the record; do not answer it as a failure. Eight copies at once:

<!-- test: guide-model-python-classes/twice.py -->
```python
import os
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from decimal import Decimal

from oliviadb import IdempotencyConflictError, OliviaDbClient
from oliviadb.model import AlreadyCommitted, EntityDb, Tx
from shop import SHOP, Customer, Order

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SHOP)
ann = db.ref(Customer, "c1")


def place_once(request_id: str, total: Decimal) -> None:
    at = datetime.now(timezone.utc)  # once for this copy, not inside the work

    def work(tx: Tx) -> None:
        tx.increment(ann, lambda c: c.owed, total)
        tx.set(ann, lambda c: c.note, f"last order at {at.isoformat()}")
        tx.insert_under(ann, Order(request_id, total))

    try:
        db.run_txn(work, key=request_id)
    except AlreadyCommitted:
        pass  # done earlier
    except IdempotencyConflictError:
        if db.txn_result(request_id) is None:
            raise  # not this request: the key was used for something else
        # another copy of this request committed it


owed = db.repository(Customer).get(ann).owed
with ThreadPoolExecutor(8) as pool:
    answers = list(pool.map(lambda _: place_once("t-9", Decimal("10.00")), range(8)))
print(f"{len(answers)} copies answered, owed went up by {db.repository(Customer).get(ann).owed - owed}")
```

<!-- test: guide-model-python-classes/08-twice.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 twice.py
```

<!-- test: guide-model-python-classes/08-twice.out -->
```text
8 copies answered, owed went up by 10.00
```

A key names one request: the same conflict appears when an application reuses a key for another
request, so make the key from the request and nothing else.

## A key that may only read

A transaction that only reads still confirms what it read. For up to 100 nodes that needs the read
scope; with more, or with a dependency on everything under a node, it needs the write scope, and the
server answers 403 to a read-only key.

## asyncio

`AsyncEntityDb` has the same methods as coroutines, `AsyncTx` too:

```python
db = await AsyncEntityDb.open(client, SHOP)
account = await db.repository(Customer).get(ann)
await db.run_txn(place)            # async def place(tx): customer = await tx.get(ann); ...
```

## How large a transaction may be

A transaction within one aggregate (`txn scope aggregate`) has that aggregate as its bound. One that
writes several aggregates (`txn scope cross`) writes at most **100 records** (16 on servers before
0.7.1) unless the profile says another number; a larger one is refused with 413, `oliviadb.TooLargeError`, and nothing of it is written. A record here
is an aggregate record, a root node with everything below it: a root and ten of its children are one
record, ten products are ten. Say the number your largest business operation needs in the profile:

```python
settings=["consistency strong", "txn scope cross max 50 records"],   # in olv.Profile(...)
```

The profile is part of the schema: emit it again, raise the schema version and
[deploy](deploy.md). The server can also bound what profiles may ask for
([cross-aggregate transactions](../../consistency-transactions.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, turn <use case> into one `run_txn` on the OliviaDB model:
    read first, a declared condition for the rule that must hold, and the request id as the
    idempotency key. Write a test with two concurrent callers and show me that the rule holds.
    ```
