<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: transactions

A transaction is a function. It **reads first, then writes**; when it resolves, everything it queued
is sent as one request that happens completely or not at all. When data it read changed meanwhile,
the function runs again (four attempts in all; `maxAttempts`). `db.transaction(work)` runs it once.

| In a transaction | What the commit depends on |
|---|---|
| `tx.get`, `tx.find`, `tx.getAll` | the node as read; a node that was not there must still not be there |
| `tx.get(.., { fetch })`, `tx.list(Class, parent)` | the node and everything under it |
| `tx.peek` | nothing |
| `tx.findByUnguarded`, `tx.listUnguarded`, `tx.listByUnguarded` | nothing: `get` what your decision rests on |

Writes that need no read: `tx.increment`, `tx.set`, `tx.check(target, condition, { raises })` and
`tx.require(target, (c) => c.within_credit)`. A `require` of an `after` condition is judged on the
result of the whole transaction. Reads are awaited; writes are queued and are not.

`work.ts`:

<!-- test: guide-model-ts-classes/work.ts -->
```ts
import { AlreadyCommitted, ConcurrentUpdate, Decimal, ReadAfterWrite, type Tx } from "@olivia-db/client/model";
import { db } from "./open.ts";
import { CreditExceeded, Customer, Order } from "./shop.ts";

const customers = db.repository(Customer);
const ann = db.ref(Customer, "c1");

async function place(tx: Tx, number: string, total: Decimal): Promise<string> {
  const customer = await tx.get(ann); // read first
  tx.increment(ann, (c) => c.owed, total); // then write
  tx.require(ann, (c) => c.within_credit);
  tx.insertUnder(ann, new Order({ number, total }));
  return String(customer.owed);
}

console.log("owed before", await db.runTxn((tx) => place(tx, "t-1", Decimal.parse("100.00"))));

// The application's own key: the same work is done once, after a restart too.
for (let attempt = 1; attempt <= 2; attempt++) {
  try {
    await db.runTxn((tx) => place(tx, "t-2", Decimal.parse("10.00")), { key: "order t-2" });
    console.log("placed");
  } catch (e) {
    if (!(e instanceof AlreadyCommitted)) throw e;
    console.log("already placed:", e.result.receipts.length, "writes");
  }
}

// A declared condition refuses the whole transaction.
try {
  await db.runTxn((tx) => place(tx, "t-3", Decimal.parse("1000.00")));
} catch (e) {
  if (!(e instanceof CreditExceeded)) throw e;
  console.log("refused:", e.message);
}

// A stale save: somebody else wrote the node after it was read.
const [mine, theirs] = [await customers.get(ann), await customers.get(ann)];
theirs.note = "calls on Mondays";
await db.save(theirs);
mine.note = "prefers email";
try {
  await db.save(mine);
} catch (e) {
  if (!(e instanceof ConcurrentUpdate)) throw e;
  const fresh = await customers.get(ann);
  fresh.note = "prefers email";
  await db.save(fresh);
}
console.log((await customers.get(ann)).note);

try {
  await db.runTxn(async (tx) => {
    tx.increment(ann, (c) => c.owed, Decimal.parse("1.00"));
    await tx.get(ann);
  });
} catch (e) {
  if (!(e instanceof ReadAfterWrite)) throw e;
  console.log("read first, then write");
}
```

<!-- test: guide-model-ts-classes/04-work.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node work.ts
```

<!-- test: guide-model-ts-classes/04-work.out -->
```text
owed before 0.00
placed
already placed: 3 writes
refused: over the credit limit
prefers email
read first, then write
```

A failed `check` or `require`, or an insert of a node that exists, is not run again. Because `work`
may run more than once, send mail and take payments after the commit.

## Write only if nothing changed since the read { #if-version }

A web application reads a node in one request and writes it in a later one. Hand the version of what
you showed to the browser as the `ETag`, and give it back to the write as `{ ifVersion }`: the write happens
only if the node was not written since. Otherwise it is `ConcurrentUpdate`, and nothing is written.

* What counts is the node itself. A write of another node, of a child or of the parent does not
  refuse it.
* A node deleted and made again is refused.
* A version older than the history the server keeps is refused too (the same error, with status 410): read again.
* The version says when the node was read. It is not a counter of the node: it moves with writes
  anywhere. Hand it back as it came, and do not compare two of them yourself.
* In a transaction that runs again, your version stays the one you gave. A run that it refuses is
  not repeated.
* The typed model, and so this option, runs over HTTP.

<!-- test: guide-model-ts-classes/etag.ts -->
```ts
import { ConcurrentUpdate } from "@olivia-db/client/model";
import { db } from "./open.ts";
import { Customer } from "./shop.ts";

const customers = db.repository(Customer);
const ann = db.ref(Customer, "c1");

/** GET: the ETag of what the page shows. */
async function show(): Promise<string> {
  return `"${(await customers.get(ann)).version}"`;
}

/** PUT with If-Match: 204, or 412 when the customer was written since the GET. */
async function edit(note: string, ifMatch: string): Promise<number> {
  const customer = await customers.get(ann);
  customer.note = note;
  try {
    await db.save(customer, { ifVersion: ifMatch.replaceAll('"', "") });
  } catch (e) {
    if (e instanceof ConcurrentUpdate) return 412;
    throw e;
  }
  return 204;
}

const etag = await show();
console.log(await edit("calls on Fridays", etag));
console.log(await edit("prefers email", etag)); // the ETag from before that write
console.log(await edit("prefers email", await show()));
```

<!-- test: guide-model-ts-classes/09-etag.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node etag.ts
```

<!-- test: guide-model-ts-classes/09-etag.out -->
```text
204
412
204
```

## Options of a transaction

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `key` | none | a durable key of your application: work whose key has committed is not run again, and you are told it already committed | a thing that must happen once across restarts |
| `maxAttempts` | 4 | how often the work runs at most when the data it read changed | more for a node that many writers change |

They are members of the options of `db.runTxn(work, { .. })`.

## When the answer is lost

With `idempotency keep` in the profile the SDK sends every write under a key of its own and, when no
answer comes, sends the same request again. If that fails too you get `OutcomeUnknown` with the
`key`: `db.txnResult(key)` says whether it committed.

Give `runTxn` your own durable key to do a thing once across restarts. When the key has a stored
result, `work` is not run and `runTxn` throws `AlreadyCommitted`: **this is the success path of a
restart**, and `result` holds a receipt for each write. The server keeps the result for
the profile's `idempotency keep`. After that it no longer knows the key, and a repeat under it runs
the work again as a new request. Where a repeat can come later than that, make it harmless in the data:
give the node that the work inserts the request's own id as its key, so that the second insert is
refused because the node exists.

## Two copies of one request at once

A key names **one set of writes**. A copy that arrives after the first has committed finds the stored
result and does not run the work (`AlreadyCommitted`). Copies that run **at the same moment** find none, so
each runs it: when they queue the same writes, each succeeds; when they differ, for example because
the work takes the current time or makes an id itself, the later one is refused with 409
`idempotency-conflict` (`IdempotencyConflictError` of `@olivia-db/client`).

So take such values from the request where you can, and otherwise take them before the first attempt
and store them with the record. Copies of a request each have their own, so treat a conflict whose key
has a result as done and read the record; do not answer it as a failure. Eight copies at once:

<!-- test: guide-model-ts-classes/twice.ts -->
```ts
import { IdempotencyConflictError } from "@olivia-db/client";
import { AlreadyCommitted, Decimal, type Tx } from "@olivia-db/client/model";
import { db } from "./open.ts";
import { Customer, Order } from "./shop.ts";

const ann = db.ref(Customer, "c1");

async function placeOnce(requestId: string, total: Decimal): Promise<void> {
  const at = new Date().toISOString(); // once for this copy, not inside the work
  const work = (tx: Tx): void => {
    tx.increment(ann, (c) => c.owed, total);
    tx.set(ann, (c) => c.note, `last order at ${at}`);
    tx.insertUnder(ann, new Order({ number: requestId, total }));
  };
  try {
    await db.runTxn(work, { key: requestId });
  } catch (e) {
    if (e instanceof AlreadyCommitted) return; // done earlier
    // another copy of this request committed it, unless the key was used for something else
    if (e instanceof IdempotencyConflictError && (await db.txnResult(requestId))) return;
    throw e;
  }
}

const owed = async () => (await db.repository(Customer).get(ann)).owed;
const before = await owed();
const answers = await Promise.all(Array.from({ length: 8 }, () => placeOnce("t-9", Decimal.parse("10.00"))));
const up = (await owed()).add(before.neg());
console.log(`${answers.length} copies answered, owed went up by ${up}`);
```

<!-- test: guide-model-ts-classes/08-twice.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node twice.ts
```

<!-- test: guide-model-ts-classes/08-twice.out -->
```text
8 copies answered, owed went up by 10.00
```

A key names one request: the same conflict appears when an application reuses a key for another
request, so make the key from the request and nothing else.

A transaction that only reads still confirms what it read. With more than 100 nodes, or a dependency
on everything under a node, that needs the write scope: a read-only key gets 403.

## How large a transaction may be

A transaction within one aggregate (`txn scope aggregate`) has that aggregate as its bound. One that
writes several aggregates (`txn scope cross`) writes at most **100 records** (16 on servers before
0.7.1) unless the profile says another number; a larger one is refused with 413, `TooLargeError`, and nothing of it is written. A record here
is an aggregate record, a root node with everything below it: a root and ten of its children are one
record, ten products are ten. Say the number your largest business operation needs in the profile:

```ts
settings: ["consistency strong", "txn scope cross max 50 records"],   // in a profile of schema(..)
```

The profile is part of the schema: emit it again, raise the schema version and
[deploy](deploy.md). The server can also bound what profiles may ask for
([cross-aggregate transactions](../../consistency-transactions.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, turn <use case> into one `runTxn` on the OliviaDB model: read
    first, a declared condition for the rule that must hold, and the request id as the idempotency key.
    Write a test with two concurrent callers and show me that the rule holds.
    ```
