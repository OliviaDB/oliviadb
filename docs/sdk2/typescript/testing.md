<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: testing

Test against a real server: conditions, guards and indexes run in the server, so a mock would test
nothing. `@olivia-db/client/testing` starts one.

| Way | Needs | Use it for |
|---|---|---|
| `OliviaDbServer.start(..)` | the `oliviadb-server` binary (`binary` or `OLIVIADB_SERVER_BIN`) and `openssl` | fast tests; the data are in memory |
| `new OliviaDbContainer(image)` | Docker | CI and tests of a released image |
| `oliviadb dev` | the `oliviadb` command | your own machine, by hand ([start](start.md)) |

`principal` must be the service your profile names. `test-orders.ts`, for the classes of
[the model](model.md):

<!-- test: guide-model-ts-classes/test-orders.ts -->
```ts
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { OliviaDbServer } from "@olivia-db/client/testing";
import { Decimal, EntityDb } from "@olivia-db/client/model";
import SHOP, { CLASSES, CreditExceeded, Customer, Email, Order } from "./shop.ts";

let server: OliviaDbServer;
let db: EntityDb;

before(async () => {
  writeFileSync("test-schema.olv", SHOP.olv());
  server = await OliviaDbServer.start({ schema: "test-schema.olv", principal: "dev" });
  db = await EntityDb.open(server.http(), SHOP, CLASSES);
});

after(() => server.stop());

test("an order over the limit changes nothing", async () => {
  const ann = db.ref(Customer, "c1");
  const zero = Decimal.parse("0");
  const email = new Email("ann@example.com");
  await db.insert(new Customer({ id: "c1", email, segment: "RETAIL", owed: zero, credit: Decimal.parse("50") }));

  const total = Decimal.parse("60");
  await assert.rejects(
    db.runTxn(async (tx) => {
      tx.increment(ann, (c) => c.owed, total);
      tx.require(ann, (c) => c.within_credit);
      tx.insertUnder(ann, new Order({ number: "o-1", total }));
    }),
    CreditExceeded,
  );
  const customer = await db.repository(Customer).get(ann, { fetch: (c) => [c.orders] });
  assert.equal(customer.owed.toString(), "0.00");
  for await (const order of customer.orders) assert.fail(`an order was written: ${order.number}`);
});
```

<!-- test: guide-model-ts-classes/06-test.sh -->
```sh
OLIVIADB_SERVER_BIN=$(command -v oliviadb-server) node --test test-orders.ts
```

One server per test file is enough: give each test keys of its own. [Testing](../../testing.md) has
the container's options.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add tests with OliviaDbServer for each rule our model must
    keep: one that breaks the rule and checks that nothing changed, and one with two writers at once.
    Run them and show me the output.
    ```

## With Docker only

`OliviaDbContainer` takes the place of `OliviaDbServer`: no binary and no `openssl`. The rest of the
test is the same.

```ts
import { OliviaDbContainer } from "@olivia-db/client/testing";

const server = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1", { schema: "test-schema.olv" });
server.addKey("dev");
await server.start();
const db = await EntityDb.open(server.http("dev"), SHOP, CLASSES);
```

## Options

| `OliviaDbServer.start` option | Default | Effect |
|---|---|---|
| `binary` | `OLIVIADB_SERVER_BIN` | the `oliviadb-server` file |
| `schema` | none | the `.olv` file the server loads |
| `name` | `oliviadb-test` | names the temporary directory and the log, so that a CI tells its servers apart |
| `portRange` | `{ from: 20000, to: 29999 }` | both ports are picked free in this range, both bounds included |
| `principal` | `tester` | the principal of the key: for a typed schema, the service its profile is written for |
| `scopes` | `["read", "write"]` | the scopes of the key: `read`, `write`, `admin`; `profiles` is the deprecated name |
| `readyTimeoutMs` | 20000 | how long `start` waits for the ports |

| `OliviaDbContainer` option | Default | Effect |
|---|---|---|
| `schema` | none | the `.olv` file the server enforces |
| `tenant` | `test` | the tenant of keys added without one |
| `startupTimeoutSeconds` | 120 | how long the server may take to be ready |
| `ephemeral` | `false` | a store that is not synced and is thrown away, for faster tests |
| `ports` | free ports | the host ports `{ http, native }` |
| `portRange` | `{ from: 20000, to: 29999 }` | both host ports are picked free in `[from, to)` |
| `name` | Docker's | the container's name |
