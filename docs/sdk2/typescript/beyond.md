<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: changes, history and agent memory

The same client that the model uses also follows changes, reads the past and keeps an agent's memory
and state. These are calls of the client, beside your classes.

| You want | Call | Needs |
|---|---|---|
| to hear of each change | the change stream under a path | a `watch` grant for the path |
| the data as they were | a read with `as_of`, a version or an RFC 3339 time | `as_of allowed` in the profile; versions are kept for the schema's `history` |
| what an agent was told about somebody | `remember`, `recall` | a key with `write`, `read` |
| a document an agent keeps between runs | state: put, get, search | a key with `write`, `read` |

The classes are those of [the first ten minutes](start.md), with `as_of allowed` and one more grant,
`watch Account/{id}/**`.

??? example "bank.ts"

    <!-- test: guide-beyond-ts/bank.ts -->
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
          settings: ["consistency strong, as_of allowed", "idempotency keep 1d"],
          grants: [
            "get Account/{id}/**",
            "insert Account",
            "update Account/{id}",
            "insert Account/{id}/Posting",
            "watch Account/{id}/**",
          ],
        },
      ],
    });
    ```

## The server

<!-- test: guide-beyond-ts/01-server.sh -->
```sh
npx oliviadb-schema bank.ts --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

## The program

`beyond.ts`:

<!-- test: guide-beyond-ts/beyond.ts -->
```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Decimal, EntityDb } from "@olivia-db/client/model";
import SCHEMA, { Account, CLASSES } from "./bank.ts";

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
});
const db = await EntityDb.open(client, SCHEMA, CLASSES);
const ann = db.ref(Account, "A-1");

// Changes: open the stream, then write. Each event is one committed change.
const stream = await client.changeStream(["Account/A-1"], "now");
const opened = await db.insert(new Account({ number: "A-1", owner: "Ann", balance: Decimal.parse("100.00") }));
for await (const change of stream.events) {
  const data = change.data as { op: string; path: string };
  console.log("changed:", data.op, data.path);
  break;
}
await stream.close();

// History: the version of a write reads the state at that moment.
const account = await db.repository(Account).get(ann);
account.balance = Decimal.parse("70.00");
await db.save(account);
const then = await client.request<{ fields: { balance: string } }>(
  "GET",
  `/v1/aggregates/Account/A-1?as_of=${opened.version}`,
);
console.log("balance then:", then.fields.balance, "now:", String((await db.repository(Account).get(ann)).balance));

// Agent memory: what was said about a person, recalled within a token budget.
await client.remember({
  thread: "support-1",
  step_id: "support-1-1",
  text: "Ann prefers email.",
  facts: [{ entity: "Ann", attr: "contact", value: "email" }],
});
const recalled = await client.recall({ query: "How should we contact Ann?", budget: 200 });
console.log("recalled:", recalled.text.includes("email"));

// Agent state: a document an agent keeps between runs.
await client.statePut({ namespace: ["support", "ann"], key: "case", value: { step: "waiting for the customer" } });
const state = await client.stateGet(["support", "ann"], "case");
console.log("state:", (state?.value as { step: string }).step);
```

<!-- test: guide-beyond-ts/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node beyond.ts
```

<!-- test: guide-beyond-ts/02-run.out -->
```text
changed: insert Account/A-1
balance then: 100.00 now: 70.00
recalled: true
state: waiting for the customer
```

## More of each

* **Changes.** An event carries the change (`op`, `path`, the values the profile lets you see) and its
  position: keep the position and open the stream there to miss nothing
  ([the change stream](../../network-api.md)). Events are those of committed transactions.
* **History.** `repo.list(parent)` takes `as_of` too, with the version of any receipt
  ([reads as of a version](../../network-api.md)). A version older than the history kept is a 410.
* **Memory** has corrections, recall as of a moment, erasure of a person, teams and more
  ([agent memory](../../agent-memory.md)); **state** has lists, search, expiry and revisions
  ([agent state](../../agent-memory.md)).
  Where you have a private and a tenant document of one key, `stateDelete(ns, key, false, "tenant")` deletes that one.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add to our service: a worker that follows the changes under
    <path> and keeps its position, and a read of <entity> as it was at a given time. Grant exactly
    what they need in the profile, and show me the output of a run.
    ```
