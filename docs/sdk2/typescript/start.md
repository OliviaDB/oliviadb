<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: ten minutes to a first object

You write two classes, start a development server with the schema they give, and run a program that
saves an account, withdraws money in a transaction and is refused when the balance would go below
zero.

You need Node.js 22.18 or later (it runs TypeScript files as they are) and the OliviaDB binaries
`oliviadb` and `oliviadb-server` on your `PATH`
(from a release archive, Homebrew or a source build: [run the server](../../run.md)).

## 1. Install

```sh
npm init -y && npm pkg set type=module
npm install @olivia-db/client@^0.7.1
npm install --save-dev typescript @types/node
```

## 2. The classes

`bank.ts`. A **node** says what is stored: the key, the fields, the children and the conditions. A
class that extends `entity(node)` is what you read and write. The **profile** says what the program
may do; `dev` is the principal of the key below.

<!-- test: guide-model-ts/bank.ts -->
```ts
import { aggregate, child, condition, f, k, schema, t } from "@olivia-db/client/schema";
import { entity, type Refusal } from "@olivia-db/client/model";

/** What the condition `funds` raises when it refuses a write. */
export class InsufficientFunds extends Error {
  constructor(_refusal: Refusal) {
    super("insufficient funds");
  }
}

const posting = child("Posting", {
  key: [k("ref", t.string(36))],
  unique: true,
  fields: { amount: f(t.decimal(12, 2)) },
});

const account = aggregate("Account", {
  key: [k("number", t.string(12))],
  fields: { owner: f(t.string(80)), balance: f(t.decimal(12, 2)) },
  children: { postings: posting },
  conditions: { funds: condition("after balance >= 0", { raises: InsufficientFunds }) },
});

export class Account extends entity(account) {}
export class Posting extends entity(posting) {}
export const CLASSES = [Account, Posting];

export default schema("bank", 1, {
  aggregates: [account],
  profiles: [
    {
      name: "app",
      service: "dev",
      settings: ["consistency strong", "idempotency keep 1d"],
      grants: ["get Account/{id}/**", "insert Account", "update Account/{id}", "insert Account/{id}/Posting"],
    },
  ],
});
```

## 3. The server

The first command writes the schema from the classes. The second starts a server for this machine
only, with that schema and a key in `oliviadb-dev/api-key`. It runs in the background;
`kill $(cat oliviadb.pid)` stops it.

<!-- test: guide-model-ts/01-server.sh -->
```sh
npx oliviadb-schema bank.ts --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`oliviadb dev` is for your own machine: plain HTTP on the loopback address. For a server that others
reach, see [connect](../../connect.md) and [run the server](../../run.md).

### With Docker only

The image holds the server, so you need no `oliviadb` command. After `npx oliviadb-schema bank.ts --out schema.olv`, this starts a server
with your schema, a new key for the principal `dev`, and copies the certificate the server made.
`docker rm -f oliviadb` removes it with its data.

```sh
export OLIVIADB_API_KEY=$(openssl rand -hex 24)
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 \
  -e OLIVIADB_API_KEY -e OLIVIADB_PRINCIPAL=dev -e OLIVIADB_DEMO=0 \
  -e OLIVIADB_SCHEMA=/schema.olv -v "$PWD/schema.olv:/schema.olv:ro" \
  ghcr.io/oliviadb/oliviadb:0.7.1
until docker cp oliviadb:/data/tls/server.pem server.pem 2>/dev/null &&
  curl -fs --cacert server.pem -o /dev/null https://localhost:8443/readyz; do sleep 0.5; done
export OLIVIADB_URL=https://localhost:8443
```

The server speaks TLS, so give the client the certificate in `app.ts`, and run it in the same shell:

```ts
const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL!,
  apiKey: process.env.OLIVIADB_API_KEY!,
  caFile: "server.pem",
});
```

## 4. The program

`app.ts`:

<!-- test: guide-model-ts/app.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Decimal, EntityDb, type Tx } from "@olivia-db/client/model";
import SCHEMA, { Account, CLASSES, InsufficientFunds, Posting } from "./bank.ts";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
});
const db = await EntityDb.open(client, SCHEMA, CLASSES); // fails here if classes and schema differ
const accounts = db.repository(Account);
const ann = db.ref(Account, "A-1"); // an address: nothing is read yet

await db.insert(new Account({ number: "A-1", owner: "Ann", balance: Decimal.parse("100.00") }));

const account = await accounts.get(ann);
account.owner = "Ann Baker";
await db.save(account); // refused if somebody else changed the account since it was read

function withdraw(tx: Tx, amount: Decimal, ref: string): void {
  tx.increment(ann, (a) => a.balance, amount.neg());
  tx.require(ann, (a) => a.funds); // balance >= 0 after the transaction, or nothing is written
  tx.insertUnder(ann, new Posting({ ref, amount: amount.neg() }));
}

await db.runTxn(async (tx) => withdraw(tx, Decimal.parse("30.00"), "p-1"));
try {
  await db.runTxn(async (tx) => withdraw(tx, Decimal.parse("500.00"), "p-2"));
} catch (refused) {
  if (!(refused instanceof InsufficientFunds)) throw refused;
  console.log("refused:", refused.message);
}

const read = await accounts.get(ann, { fetch: (a) => [a.postings] });
const postings = [];
for await (const p of read.postings) postings.push(`${p.ref} ${p.amount}`);
console.log(read.owner, String(read.balance), postings);
```

<!-- test: guide-model-ts/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node app.ts
```

It prints:

<!-- test: guide-model-ts/02-run.out -->
```text
refused: insufficient funds
Ann Baker 70.00 [ 'p-1 -30.00' ]
```

What happened:

* `insert` created the account. A second run is refused as "already exists": the development server
  keeps its data in `oliviadb-dev/data`.
* `save` sent the one field that changed, on the condition that the node was as read.
* `runTxn` sent the balance change, the condition and the new posting as one request. The second
  withdrawal broke `funds`, so nothing of it was written.
* The last read fetched the account with its postings.

Node runs the files without checking the types. To check them, add this `tsconfig.json` and run
`npx tsc --noEmit --strict`:

```json
{ "compilerOptions": { "module": "nodenext", "target": "esnext", "types": ["node"], "allowImportingTsExtensions": true } }
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to this TypeScript project: model our <entity> and
    its children with @olivia-db/client/schema and entity() classes, write schema.olv from them, start
    `oliviadb dev` with it, and add a test that inserts, saves and reads one object against that
    server. Run the test and show me its output.
    ```
