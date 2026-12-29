<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: the model

Your classes are what the SDK reads, writes and returns. A node says what the database needs to
know; a class extends it. There are no decorators, so a model runs under Node's type stripping.

| Word | Is |
|---|---|
| aggregate | a root object and everything that belongs to it: stored and guarded together |
| child | a node that belongs to one parent |
| key | what names a node among its siblings |
| address | the chain of types and keys from the root: `db.ref(Customer, "c1").child(Order, "o-1")` |

## A model with all the parts

`shop.ts`:

<!-- test: guide-model-ts-classes/shop.ts -->
```ts
import { aggregate, child, condition, f, k, schema, t, value } from "@olivia-db/client/schema";
import { Decimal, entity, projection, type Ref, type Refusal } from "@olivia-db/client/model";

export class EmailTaken extends Error {
  constructor(_refusal: Refusal) {
    super("another customer has this email");
  }
}
export class CreditExceeded extends Error {
  constructor(_refusal: Refusal) {
    super("over the credit limit");
  }
}

/** A value type: your own class, stored as one value. */
export class Email {
  readonly text: string;
  constructor(text: string) {
    if (!text.includes("@")) throw new RangeError(`not an email address: ${text}`);
    this.text = text;
  }
}
const email = value(t.string(120), (stored) => new Email(stored), (e) => e.text);

const manager = aggregate("Manager", {
  key: [k("id", t.string(8))],
  fields: { name: f(t.string(80)) },
});

const order = child("Order", {
  key: [k("number", t.string(36))],
  unique: true,
  fields: { total: f(t.decimal(12, 2)) },
});

const customer = aggregate("Customer", {
  key: [k("id", t.string(32))],
  fields: {
    email: f(email),
    segment: f(t.enum({ RETAIL: "R", BUSINESS: "B" })), // the code says RETAIL, "R" is stored
    manager: f(t.ref<Manager>("Manager"), { optional: true }),
    owed: f(t.decimal(12, 2)),
    credit: f(t.decimal(12, 2)),
    note: f(t.string(200), { optional: true, pii: true }),
  },
  children: { orders: order }, // the property `orders` of a Customer
  conditions: { within_credit: condition("after owed <= credit", { raises: CreditExceeded }) },
  version: "version", // a property that shows the version the node was read at
});

export class Manager extends entity(manager) {}
export class Customer extends entity(customer) {}
export class Order extends entity(order) {}
/** Part of a customer, to read only. */
export class CustomerContact extends projection(customer, ["email"]) {}
export const CLASSES = [Manager, Customer, Order];

export default schema("shop", 1, {
  aggregates: [manager, customer],
  indexes: [{ name: "customer_by_email", on: customer, fields: ["email"], unique: true, raises: EmailTaken }],
  profiles: [
    {
      name: "app",
      service: "dev",
      settings: ["consistency strong", "idempotency keep 1d", "txn scope cross"],
      grants: [
        "get Manager/{id}",
        "insert Manager",
        "get Customer/{id}/**",
        "insert Customer",
        "update Customer/{id}",
        "insert Customer/{id}/Order",
        "list Customer/{id}/Order limit 100",
        "lookup customer_by_email -> Customer",
      ],
    },
  ],
});
```

| Part | Says |
|---|---|
| `aggregate(name, options)`, `child(name, options)` | a root type, a child type; `unique: true`: one child per key |
| `k(name, type)`, `f(type, options)` | a key part, a field; `optional`, `pii` |
| `children: { orders: node }` | the child types, and the properties of the class that hold the fetched children |
| `version: "name"` | a property that shows the version the node was read at |
| `conditions`, `condition(text, { raises })` | a rule the server can check |
| `notFound`, `alreadyExists` | your exceptions for this class |
| `value(type, from, to)` | your own class as a field |
| `projection(node, [fields])` | a class that reads part of a node, read only |
| `indexes`, `profiles` of `schema(..)` | a unique index gives `findBy`; a profile says what a principal may do |

### Types

| `t.` | In TypeScript |
|---|---|
| `string(n)`, `text` | `string` |
| `int8`..`int32`, `uint8`..`uint32`, `float64` | `number` |
| `int64`, `uint64` | `bigint` |
| `decimal(p, s)` | `Decimal` |
| `date`, `timestamp` | `PlainDate`, `Instant` |
| `bool`, `bytes(n)` | `boolean`, `Uint8Array` |
| `enum({ NAME: "stored" })` | the names |
| `ref<T>(path)` | `Ref<T>` |

The classes given to `EntityDb.open` are the ones the SDK builds. `open.ts`:

<!-- test: guide-model-ts-classes/open.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { EntityDb } from "@olivia-db/client/model";
import SHOP, { CLASSES } from "./shop.ts";

export const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
});
export const db = await EntityDb.open(client, SHOP, CLASSES);
```

## Model your domain

Say `unique: true` on a child whose key identifies it: there is one such child per parent, and you
can insert it with its own children in one transaction. Say `duplicate: true` where several children
may have the same key; the server then names each by the key and an ordinal, which is known once the
insert has committed.

A `value(..)` class is stored as **one** value. A value of several parts, such as an amount with its
currency or a postal address, is not a field type: store its parts as fields and give the value back
from a getter, as `purchase.total` does below. Where a node has several of them, make them children.

An index on a child type lists the nodes of **all** parents. `listBy` names an index by its fields
and walks it in its order, so an index on `placed desc` gives the newest first. With
`(status, placed)` and one value, for `status`, it gives the nodes of that status, newest first. A
node in such a list does not say which parent it belongs to: keep the parent's key in a field. Give
a child that you list this way a key that is unique under its parent (`unique: true`), and grant the
index to the profile (`lookup <index> -> <aggregate>`).

`delete` removes a node with everything below it.

`domain.ts`:

<!-- test: guide-domain-ts/domain.ts -->
```ts
import { aggregate, child, f, k, schema, t } from "@olivia-db/client/schema";
import { Decimal, entity } from "@olivia-db/client/model";

/** Not a field type: the node stores its parts and gives the value back. */
export interface Money {
  amount: Decimal;
  currency: string;
}

const purchase = child("Purchase", {
  key: [k("number", t.string(36))],
  unique: true,
  fields: {
    status: f(t.enum({ OPEN: "OPEN", PAID: "PAID" })),
    placed: f(t.timestamp),
    buyerId: f(t.string(32)), // a listing shows the node, not its parent
    amount: f(t.decimal(12, 2)),
    currency: f(t.string(3)),
  },
});

const buyer = aggregate("Buyer", {
  key: [k("id", t.string(32))],
  fields: { name: f(t.string(120)) },
  children: { purchases: purchase },
});

export class Buyer extends entity(buyer) {}
export class Purchase extends entity(purchase) {
  get total(): Money {
    return { amount: this.amount, currency: this.currency };
  }
}
export const CLASSES = [Buyer, Purchase];

export default schema("orders", 1, {
  aggregates: [buyer],
  indexes: [
    { name: "purchase_by_status", on: purchase, fields: ["status", "placed desc"] },
    { name: "purchase_by_time", on: purchase, fields: ["placed desc"] },
  ],
  profiles: [
    {
      name: "app",
      service: "dev",
      settings: ["consistency strong", "idempotency keep 1d", "txn scope cross"],
      grants: [
        "get Buyer/{id}/**",
        "insert Buyer",
        "delete Buyer/{id}",
        "insert Buyer/{id}/Purchase",
        "lookup purchase_by_status -> Buyer",
        "lookup purchase_by_time -> Buyer",
      ],
    },
  ],
});
```

<!-- test: guide-domain-ts/01-server.sh -->
```sh
npx oliviadb-schema domain.ts --out domain.olv
oliviadb dev domain.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`newest.ts`:

<!-- test: guide-domain-ts/newest.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Decimal, EntityDb, Instant } from "@olivia-db/client/model";
import SCHEMA, { Buyer, CLASSES, Purchase } from "./domain.ts";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
});
const db = await EntityDb.open(client, SCHEMA, CLASSES);

await db.insert(new Buyer({ id: "b1", name: "Ann" }));
await db.insert(new Buyer({ id: "b2", name: "Bob" }));
for (const [number, buyerId, day] of [["p-1", "b1", "01"], ["p-2", "b2", "02"], ["p-3", "b1", "03"]] as const) {
  const placed = Instant.fromDate(new Date(`2026-01-${day}T10:00:00Z`));
  const values = { number, status: "OPEN" as const, placed, buyerId, amount: Decimal.parse("10.00"), currency: "EUR" };
  await db.insertUnder(db.ref(Buyer, buyerId), new Purchase(values));
}

const purchases = db.repository(Purchase);
for (const p of (await purchases.listBy((c) => c.placed).limit(2).page()).items) {
  console.log(p.number, "of", p.buyerId, p.total.amount.toString());
}
const open: string[] = [];
for await (const p of purchases.listBy([(c) => c.status, (c) => c.placed], ["OPEN"])) open.push(p.number);
console.log("open:", open.join(" "));

await db.delete(db.ref(Buyer, "b1"));
const left: string[] = [];
for await (const p of purchases.listBy((c) => c.placed)) left.push(p.number);
console.log("left:", left.join(" "));
```

<!-- test: guide-domain-ts/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node newest.ts
```

<!-- test: guide-domain-ts/02-run.out -->
```text
p-3 of b1 10.00
p-2 of b2 10.00
open: p-3 p-2 p-1
left: p-2
```

## Using it

<!-- test: guide-model-ts-classes/01-server.sh -->
```sh
npx oliviadb-schema shop.ts --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`try-model.ts`:

<!-- test: guide-model-ts-classes/try-model.ts -->
```ts
import { Decimal, Ref } from "@olivia-db/client/model";
import { db } from "./open.ts";
import { Customer, CustomerContact, Email, EmailTaken, Manager, Order } from "./shop.ts";

await db.insert(new Manager({ id: "m1", name: "Grace" }));
const grace = db.ref(Manager, "m1");
const zero = Decimal.parse("0");
const ann = new Customer({
  id: "c1",
  email: new Email("ann@example.com"),
  segment: "RETAIL",
  manager: new Ref(grace),
  owed: zero,
  credit: Decimal.parse("500.00"),
});
await db.insert(ann);
await db.insertUnder(ann, new Order({ number: "o-1", total: Decimal.parse("40.00") }));

const found = await db.repository(Customer).findBy((c) => c.email, new Email("ann@example.com"));
if (!found?.manager) throw new Error("not found");
console.log(found.id, found.segment, found.email.text);
console.log("manager:", (await db.repository(Manager).get(found.manager)).name);
console.log("contact:", (await db.repository(CustomerContact).get(db.ref(CustomerContact, "c1"))).email.text);

try {
  await db.insert(
    new Customer({ id: "c2", email: new Email("ann@example.com"), segment: "BUSINESS", owed: zero, credit: zero }),
  );
} catch (refused) {
  if (!(refused instanceof EmailTaken)) throw refused;
  console.log("refused:", refused.message);
}
```

<!-- test: guide-model-ts-classes/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node try-model.ts
```

<!-- test: guide-model-ts-classes/02-run.out -->
```text
c1 RETAIL ann@example.com
manager: Grace
contact: ann@example.com
refused: another customer has this email
```

## Arithmetic on money

A `decimal(p, s)` field is the library's `Decimal`, which is exact: `add`, `sub`, `mul`, `neg`,
`compare` and `rescale`. There is no conversion from a JavaScript number with a fraction: parse text.
Lowering the scale takes a rounding mode (`"half-up"`, `"half-even"`, `"down"` and the others):

<!-- test: guide-money-ts/money.ts -->
```ts
import { Decimal } from "@olivia-db/client/model";

const price = Decimal.parse("19.99");
const total = price.mul(Decimal.fromInt(3)).add(Decimal.parse("4.50"));
const net = total.mul(Decimal.parse("0.9")).rescale(2, "half-up"); // 10% off, to the cent
console.log(total.toString(), net.toString());
const credit = Decimal.parse("50.00");
if (net.compare(credit) > 0) console.log("over the credit of", credit.toString());
```

<!-- test: guide-money-ts/01-run.sh -->
```sh
node money.ts
```

<!-- test: guide-money-ts/01-run.out -->
```text
64.47 58.02
over the credit of 50.00
```

## What is read, and when

* A `Ref` loads nothing: `get(found.manager)` reads it. A target that is gone is the target's
  not-found error.
* `ref.keys` is the target's key as text, level by level with `/` between the levels and `,` between
  the parts of one key; a `/`, `,` or space inside a part is percent-encoded.
* The version of a node you read is the version of that read, not a counter of the node: it moves
  with writes anywhere. To refuse a later request's write when the node changed, see
  [transactions](transactions.md#if-version).
* Children are read when a fetch names them: `get(address, { fetch: (c) => [c.orders] })`.
  Iterating a collection that was not fetched throws `NotLoaded`.
* An object is built from the class's prototype, with no constructor run; an entity has no `#private`
  fields. A field that the answer does not have throws `NotLoaded` when used.
* Where your access profile hides an optional field, it reads as absent. A masked field reads as its
  mask and is never written.

Adding to or removing from a collection in memory changes nothing on the server, and a key cannot be
changed.

## Variants: cases as subclasses

A node whose fields depend on its kind has a `discriminator` and `cases`. The base class has the key
and the common fields, and `variant(Base, "case")` gives the class of a case. A read gives the object
of the right class, so `instanceof` tells them apart. A repository of a case class reads only that
case, and throws `OtherCase` for a node of another.

`try-variants.ts`:

<!-- test: guide-variants-ts/try-variants.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { EntityDb, entity, OtherCase, variant } from "@olivia-db/client/model";
import { aggregate, f, k, schema, t } from "@olivia-db/client/schema";

const partyNode = aggregate("Party", {
  key: [k("id", t.string(32))],
  fields: { name: f(t.string(80)) },
  discriminator: "kind",
  cases: {
    person: { code: "P", fields: { nick: f(t.string(20)) } },
    company: { code: "C", fields: { reg_no: f(t.string(20)) } },
  },
});
class Party extends entity(partyNode) {}
class Person extends variant(Party, "person") {}
class Company extends variant(Party, "company") {}

export const PARTIES = schema("parties", 1, {
  aggregates: [partyNode],
  profiles: [
    {
      name: "app",
      service: "dev",
      settings: ["consistency strong", "idempotency keep 1d", "txn scope cross"],
      grants: ["get Party/{id}", "insert Party", "update Party/{id}"],
    },
  ],
});

export default PARTIES; // for `npx oliviadb-schema`

if (process.env.OLIVIADB_API_KEY) {
  const client = new OliviaDbClient({
    baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
    apiKey: process.env.OLIVIADB_API_KEY,
  });
  const db = await EntityDb.open(client, PARTIES, [Party, Person, Company]);

  await db.insert(new Person({ id: "p1", name: "Ann Lee", nick: "ann" }));
  await db.insert(new Company({ id: "c1", name: "Acme", reg_no: "77-1" }));

  for (const id of ["p1", "c1"]) {
    const party = await db.repository(Party).get(db.ref(Party, id));
    if (party instanceof Person) console.log(id, "is a person,", party.nick);
    if (party instanceof Company) console.log(id, "is a company,", party.reg_no);
  }

  try {
    await db.repository(Person).get(db.ref(Person, "c1"));
  } catch (error) {
    if (!(error instanceof OtherCase)) throw error;
    console.log(error.message);
  }
}
```

<!-- test: guide-variants-ts/01-server.sh -->
```sh
npx oliviadb-schema try-variants.ts --out parties.olv
oliviadb dev parties.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-variants-ts/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node try-variants.ts
```

<!-- test: guide-variants-ts/02-run.out -->
```text
p1 is a person, ann
c1 is a company, 77-1
Party/c1: asked for a Person, the node is of case company
```

A case can hold several values (`variant(Party, "company", "trust")`), and `unknownCase(Party)` marks
the class that a value written by a newer schema is read as. A repository's `changeCase` turns a
stored node into another case ([API reference](reference.md)).

The rules of cases:

* Field numbers are one set for the whole aggregate: the common fields, the fields of every case and
  the discriminator each take one.
* A field that several cases have belongs to the common part, the base node's `fields`.
* A field of a case is required: it cannot be optional and takes no `backfill`. To add something that
  may be absent, add an optional field to the common part. A required field added to a case reads as
  the empty value of its type (`""`, 0) in the nodes written before, and code of the older version
  can no longer insert that case; `schema plan` says so.

## Objects as JSON

An entity is the database's object: besides its fields it holds its key, its version and its links to
other nodes. To answer a web request with JSON, copy the fields you publish into a type of your own (a
plain object type) and serialize that: your response then stays the same when the model grows, and a field that
must not leave the service is never copied. The guides for [Express](../frameworks/express.md), [Fastify](../frameworks/fastify.md), [NestJS](../frameworks/nestjs.md) and [Next.js](../frameworks/nextjs.md) do so.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, model our <domain> with entity() classes: one aggregate per
    thing that is changed together, a condition for each rule that must always hold, and a unique index
    for each business key. Write schema.olv, start `oliviadb dev` with it and show me the schema and the
    output of one insert and one read.
    ```
