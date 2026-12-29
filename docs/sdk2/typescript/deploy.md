<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: change and deploy the schema

The schema file comes from your classes. Keep the deployed one under version control: the next change
is planned against it.

```sh
npx oliviadb-schema shop.ts --out schema.olv
oliviadb schema check schema.olv
npx oliviadb-schema shop.ts --plan deployed.olv     # what a change does to the data
```

Then write the lock file and commit it with the schema ([field numbers](#commit-the-field-numbers)).
It keeps the number each field is stored under, the discriminator of a variant included:

```sh
oliviadb schema lock schema.olv
```

A change needs a higher version in `schema(..)`. Here a new optional field is added to the
[model](model.md) (made with `sed` so that the step can be run as it is):

<!-- test: guide-model-ts-classes/05-plan.sh -->
```sh
npx oliviadb-schema shop.ts --out deployed.olv
sed -e 's/credit: f(t.decimal(12, 2)),/& phone: f(t.string(20), { optional: true }),/' \
    -e 's/schema("shop", 1,/schema("shop", 2,/' shop.ts > shop-next.ts
npx oliviadb-schema shop-next.ts --plan deployed.olv --out next.olv
```

With Docker only, the image has the command:

```sh
docker run --rm -v "$PWD:/w:ro" -w /w --entrypoint oliviadb ghcr.io/oliviadb/oliviadb:0.7.1 \
  schema plan schema.olv --against deployed.olv
```

The plan says what each change costs and ends with `plan accepted`. A change that would break stored
data is refused with the reason, and the exit code is 3. Then deploy `next.olv` as
[any schema](../../schemas.md#check-it-and-deploy-it): name it in the server's configuration and
restart.

For a development server only, `deployDev(schema, path)` from `@olivia-db/client/schema/tools` writes
the file when `OLIVIADB_DEV_AUTO_DEPLOY=1` is set and the plan accepts it; restart the server.

## Rename a field

Say which name the field had, so that the stored data follows:

```ts
  fullName: f(t.string(120), { renamedFrom: "name" }),
```

Raise the version, plan against the deployed schema and deploy, as above. Records already stored
need no rewrite: a field keeps its number, and the server answers every record under the new name,
and filters, orders and finds records by it. Code that still uses the old name no longer sees the
field, so deploy it together with the schema. The change stream shows a version written before the
rename under the name it was written with. A server of release 0.7.0 or earlier answers older records under the
old name: renaming needs server 0.7.1, and on 0.7.0 do not rename a field of a type that has
records. After a rename, an index on the field is built again at the first start, and the requests
that need it answer 503 `index-building` until it is complete
([upgrading](../../upgrade-0.7.1.md#records-stored-before-a-field-was-renamed-or-removed)).

### Old records after a rename

A whole run: a product is stored, the field `name` is renamed, and the record is read, updated and
found through the index under the new name.

<!-- test: guide-rename-ts/v1.ts -->
```ts
import { aggregate, f, k, schema, t } from "@olivia-db/client/schema";
import { entity } from "@olivia-db/client/model";

const product = aggregate("Product", {
  key: [k("id", t.string(8))],
  fields: { name: f(t.string(80)), price: f(t.decimal(12, 2)) },
});

export class Product extends entity(product) {}
export const CLASSES = [Product];

export default schema("products", 1, {
  aggregates: [product],
  indexes: [{ name: "product_by_name", on: product, fields: ["name"], unique: true }],
  profiles: [
    {
      name: "app",
      service: "dev",
      settings: [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope aggregate",
      ],
      grants: [
        "get Product/{id}",
        "insert Product",
        "update Product/{id}",
        "lookup product_by_name -> Product",
      ],
    },
  ],
});
```

<!-- test: guide-rename-ts/seed.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Decimal, EntityDb } from "@olivia-db/client/model";
import SCHEMA, { CLASSES, Product } from "./v1.ts";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
});
const db = await EntityDb.open(client, SCHEMA, CLASSES);
await db.insert(new Product({ id: "p1", name: "Desk lamp", price: Decimal.parse("10.00") }));
```

<!-- test: guide-rename-ts/01-server.sh -->
```sh
npx oliviadb-schema v1.ts --out products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-ts/02-seed.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node seed.ts
```

Then the class says the new name, and the schema version goes up:

<!-- test: guide-rename-ts/v2.ts -->
```ts
import { aggregate, f, k, schema, t } from "@olivia-db/client/schema";
import { entity } from "@olivia-db/client/model";

const product = aggregate("Product", {
  key: [k("id", t.string(8))],
  fields: { fullName: f(t.string(80), { renamedFrom: "name" }), price: f(t.decimal(12, 2)) },
});

export class Product extends entity(product) {}
export const CLASSES = [Product];

export default schema("products", 2, {
  aggregates: [product],
  indexes: [{ name: "product_by_name", on: product, fields: ["fullName"], unique: true }],
  profiles: [
    {
      name: "app",
      service: "dev",
      settings: [
        "consistency strong",
        "idempotency keep 1d",
        "txn scope aggregate",
      ],
      grants: [
        "get Product/{id}",
        "insert Product",
        "update Product/{id}",
        "lookup product_by_name -> Product",
      ],
    },
  ],
});
```

<!-- test: guide-rename-ts/read.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Decimal, EntityDb } from "@olivia-db/client/model";
import SCHEMA, { CLASSES, Product } from "./v2.ts";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
});
const db = await EntityDb.open(client, SCHEMA, CLASSES);
const old = await db.repository(Product).get(db.ref(Product, "p1")); // written before the rename
console.log(old.fullName, old.price.toString());
old.price = Decimal.parse("12.00");
await db.save(old);
console.log("updated:", (await db.repository(Product).get(db.ref(Product, "p1"))).price.toString());
const found = await db.repository(Product).findBy((p) => p.fullName, "Desk lamp");
console.log("found by the new name:", found?.id);
```

<!-- test: guide-rename-ts/03-rename.sh -->
```sh
kill "$(cat oliviadb.pid)"
# the new server opens the store after the old one has ended
while kill -0 "$(cat oliviadb.pid)" 2>/dev/null; do sleep 0.2; done
npx oliviadb-schema v2.ts --out products.olv
oliviadb dev products.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-rename-ts/04-read.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node read.ts
```

<!-- test: guide-rename-ts/04-read.out -->
```text
Desk lamp 10.00
updated: 12.00
found by the new name: p1
```

## Commit the field numbers

`--out` writes the schema and no lock file. The lock file keeps the number each field is stored under;
write it from the schema and commit both (where `.gitignore` excludes `*.lock`, add `!schema.lock`):

```sh
oliviadb schema lock schema.olv     # writes or updates schema.lock
git add schema.olv schema.lock
```

Run it again after every change of the classes. Without it the server and the embedded database
report at each open that no lock file states the field numbers
([field numbers](../../schemas.md#field-numbers)).


!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add <field> to our <class>: raise the schema version, show me
    the output of the plan against the deployed schema, and tell me what old clients will see.
    ```
