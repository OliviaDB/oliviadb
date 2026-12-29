<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: repositories and queries

A **repository** reads the objects of one class; the handle `db` writes them. This page goes on from
[the model](model.md).

## Reading

| Call | Gives |
|---|---|
| `find(address)` | the object, or `undefined` |
| `get(address)` | the object, or your `notFound` exception (else `NotFoundError`) |
| `get(address, { fetch: (c) => [c.orders] })` | with the children named, at one version |
| `getAll(addresses)` | in their order; a missing one is not found. Over 100 are several requests |
| `list()`, `list(parent)` | a listing |
| `findBy(fields, value)` | by a unique index: one object, or `undefined` |
| `listBy(fields, values)` | by an index that is not unique: a listing |

## Listings

`for await` reads every page, `page()` one. Each option returns a new listing: `from(key)`,
`to(key)` (both inclusive), `where((o) => o.total.ge(x))`, `limit(n)` (of one page), `descending()`,
`after(page.cursor)`, `asOf(version)` (the profile must say `as_of allowed`), `snapshot("required")`.
A walk never stops short without an error.

`descending()` turns a listing by key around. An index listing (`listBy`) comes in the order of the
index itself (a part declared `desc` in the index runs from the highest), and `descending()` on it is
refused with 400.

`queries.ts`:

<!-- test: guide-model-ts-classes/queries.ts -->
```ts
import { Decimal, NotLoaded } from "@olivia-db/client/model";
import { db } from "./open.ts";
import { Customer, Order } from "./shop.ts";

const customers = db.repository(Customer);
const orders = db.repository(Order);
const ann = db.ref(Customer, "c1");

for (const [n, total] of [["2", "15.00"], ["3", "99.00"], ["4", "7.00"]]) {
  await db.insertUnder(ann, new Order({ number: `o-${n}`, total: Decimal.parse(total!) }));
}

async function numbers(listing: AsyncIterable<InstanceType<typeof Order>>): Promise<string[]> {
  const out = [];
  for await (const o of listing) out.push(o.number);
  return out;
}

// One node, or none; with its children; several at once.
console.log(await customers.find(db.ref(Customer, "nobody")));
const withOrders = await customers.get(ann, { fetch: (c) => [c.orders] });
console.log(await numbers(withOrders.orders));
const two = await orders.getAll([ann.child(Order, "o-3"), ann.child(Order, "o-1")]);
console.log(two.map((o) => o.number));

// Children are read only when asked for.
try {
  await numbers((await customers.get(ann)).orders);
} catch (e) {
  if (!(e instanceof NotLoaded)) throw e;
  console.log("orders were not fetched");
}

// Listings: for await for all, page() for one page.
const listing = orders.list(ann);
console.log(await numbers(listing.from("o-2").to("o-3")));
console.log(await numbers(listing.where((o) => o.total.ge(Decimal.parse("15.00")))));
const page = await listing.descending().limit(2).page();
console.log(page.items.map((o) => o.number), page.hasMore);
const next = await listing.descending().limit(2).after(page.cursor!).page();
console.log(next.items.map((o) => o.number));
```

<!-- test: guide-model-ts-classes/03-queries.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node queries.ts
```

<!-- test: guide-model-ts-classes/03-queries.out -->
```text
undefined
[ 'o-1', 'o-2', 'o-3', 'o-4' ]
[ 'o-3', 'o-1' ]
orders were not fetched
[ 'o-2', 'o-3' ]
[ 'o-1', 'o-2', 'o-3' ]
[ 'o-4', 'o-3' ] true
[ 'o-2', 'o-1' ]
```

## Writing

| Call | Does |
|---|---|
| `insert(entity)`, `insertUnder(parent, entity)` | a new root, a new child |
| `save(entity)` | sends the changed fields; refused if the node changed since it was read |
| `update(before, after)` | the same between two values of one node |
| `saveByField(entity)` | guards only the changed fields: two writers of different fields both succeed, and no rule between two fields holds |
| `delete(entity or address)` | the node; with an object, guarded like `save` |

**Await every write**: a promise that nobody awaits is a write nobody checked. `delete` removes a node with everything below it, children that somebody added after
you read it included. To be refused in that case, read the node with `fetch` and delete it in one
[transaction](transactions.md). Inserts and saves write one node each:
children are inserted, saved and deleted by their own calls. Every write returns a receipt
(`address`, `version`, `outcome`, `replayed`, `value`). Where the server did not return the node
whole, the object is stale and the next `save` throws `StaleEntity`: read it again. For many inserts
in one request, queue them in a [transaction](transactions.md).

Counts, sums, search, change streams and agent memory are not calls on your classes: use the
generated client or the client's own methods beside the model, on the same connection
([typed clients](../../typed-clients.md), [queries](../../queries.md)).

[Changes, history and agent memory](beyond.md) has tested examples of the calls beside the model.

## A page cursor as text

A cursor is opaque text: a web service hands it out and takes it back.

```ts
import { Cursor } from "@olivia-db/client/model";

const next = page.cursor ? String(page.cursor) : null;   // into the answer of your service
listing = listing.after(new Cursor(after));              // and back from ?after=
```

A cursor belongs to its listing: the same parent, node, index and values, `from` and `to`, order and
condition; only `limit` may differ. A cursor of another customer's orders, of another index or of the
opposite order, a text that was cut or changed, and a made-up or empty text all raise `InvalidCursorError` (status 400) before
anything is sent. The caller sent it, so answer 400. A condition with a value computed anew for each
request (a moment counted from now) makes another listing each time: carry that value from the first
page to the later ones.

The checksum in the text catches mistakes and is no signature. A cursor can be read (it is base64url)
and can hold keys of the listing: the key the next page starts behind. It grants nothing, since the
server checks every request against the profile. Where a caller of your service must not alter the
position, sign the text and check the signature before you give it to `after`. A signature does not
hide the text: keep the cursor on your server, or encrypt it, where its keys are not for the caller.

<!-- test: guide-model-ts-classes/signed-cursor.ts -->
```ts
import { createHmac, timingSafeEqual } from "node:crypto";

function sign(cursor: string, key: string): string {
  return `${cursor}~${createHmac("sha256", key).update(cursor).digest("base64url")}`;
}

/** The cursor's text, or undefined when the signature is not of it. */
function open(signed: string, key: string): string | undefined {
  const cursor = signed.slice(0, Math.max(0, signed.lastIndexOf("~")));
  const [want, got] = [Buffer.from(sign(cursor, key)), Buffer.from(signed)];
  return want.length === got.length && timingSafeEqual(want, got) ? cursor : undefined;
}

const key = "32 bytes from your secret store.";
const signed = sign("the text of page.cursor", key);
console.log(open(signed, key));
console.log(open("T" + signed.slice(1), key));
```

<!-- test: guide-model-ts-classes/09-cursor.sh -->
```sh
node signed-cursor.ts
```

<!-- test: guide-model-ts-classes/09-cursor.out -->
```text
the text of page.cursor
undefined
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, write a repository class for <aggregate> on the OliviaDB
    model: the reads our screens need, an index for each lookup by business key and a paged listing for
    each list. Add a test against OliviaDbServer and show me its output.
    ```
