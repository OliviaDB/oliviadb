<!-- SPDX-License-Identifier: Apache-2.0 -->
# Next.js

Route handlers of the App Router. The client is for the server: the key must never reach the browser, so import these files only from server code. They run on the Node.js runtime, which is the default.

In a Next.js project (`npx create-next-app@latest` makes one, with TypeScript and the App Router):

```sh
npm pkg set type=module
npm install @olivia-db/client@^0.7.1
```

`create-next-app` installs these; a project of another origin needs them too:

<!-- test: guide-nextjs/packages.txt -->
```text
next@16 react@19 react-dom@19 typescript@5 @types/react@19 @types/node@24
```

The configuration is three environment variables: `OLIVIADB_URL`, `OLIVIADB_API_KEY` and, for a
private certificate authority, `OLIVIADB_CA_FILE` ([every option](../typescript/connect.md)). Deploy
the schema of the classes first ([schema changes](../typescript/deploy.md)); the profile's `service`
is the principal of your key. The test needs `oliviadb-server` and `openssl`
([testing](../typescript/testing.md)).

## The model, the use cases and the test

The same small bank in every TypeScript guide: accounts, postings, one rule
([the model](../typescript/model.md), [transactions](../typescript/transactions.md)). The use cases
in `service.ts` know nothing of the framework; `withdraw` takes the request's own key, so a repeated
request is done once. `flow.ts` holds the requests the test sends.

??? example "bank.ts, service.ts, flow.ts, server-for-tests.ts"

    `bank.ts`:

    <!-- test: guide-nextjs/bank.ts -->
    ```ts
    import { aggregate, child, condition, f, k, schema, t } from "@olivia-db/client/schema";
    import { entity, type Refusal } from "@olivia-db/client/model";

    export class AccountNotFound extends Error {
      constructor(_refusal: Refusal) {
        super("no such account");
      }
    }
    export class AccountExists extends Error {
      constructor(_refusal: Refusal) {
        super("the account exists already");
      }
    }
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
      notFound: AccountNotFound,
      alreadyExists: AccountExists,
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
          grants: [
            "get Account/{id}/**",
            "insert Account",
            "update Account/{id}",
            "insert Account/{id}/Posting",
            "list Account/{id}/Posting limit 100",
            "watch Account/{id}/**",
          ],
        },
      ],
    });
    ```

    `service.ts`:

    <!-- test: guide-nextjs/service.ts -->
    ```ts
    // The use cases, with no web framework in them.
    import { AsyncLocalStorage } from "node:async_hooks";
    import { InvalidRequestError, OliviaDbClient, UnavailableError } from "@olivia-db/client";
    import { AlreadyCommitted, ConcurrentUpdate, Cursor, Decimal, EntityDb, InvalidCursorError, OutcomeUnknown, type Tx } from "@olivia-db/client/model";
    import SCHEMA, { Account, AccountExists, AccountNotFound, CLASSES, InsufficientFunds, Posting } from "./bank.ts";

    /** The `traceparent` of the request being served: the client sends it on to the database. */
    export const traceparent = new AsyncLocalStorage<string | undefined>();

    const counts = new Map<string, number>();
    const count = (name: string) => counts.set(name, (counts.get(name) ?? 0) + 1);

    /** What was asked of the database, in the Prometheus text format. */
    export const metrics = () => [...counts].map(([name, n]) => `${name} ${n}\n`).join("");

    /** One client and one EntityDb for the process. Fails if the classes and the deployed schema differ. */
    export async function connect(): Promise<{ client: OliviaDbClient; db: EntityDb }> {
      const client = new OliviaDbClient({
        baseUrl: process.env.OLIVIADB_URL!,
        apiKey: process.env.OLIVIADB_API_KEY!,
        caFile: process.env.OLIVIADB_CA_FILE,
        timeoutMs: 5_000,
        traceparent: () => traceparent.getStore(),
        onRequest: (e) => count(`oliviadb_requests_total{status="${e.status}"}`),
        onRetry: () => count("oliviadb_retries_total"),
      });
      return { client, db: await EntityDb.open(client, SCHEMA, CLASSES) };
    }

    export class BadRequest extends Error {}

    /** A non-negative amount with at most two decimals, sent as text so that no digit is lost. */
    function money(text: unknown): Decimal {
      if (typeof text !== "string" || !/^\d{1,10}(\.\d{1,2})?$/.test(text)) throw new BadRequest("not an amount");
      return Decimal.parse(text);
    }

    function text(value: unknown, name: string): string {
      if (typeof value !== "string" || !value) throw new BadRequest(`${name}: a non-empty text is required`);
      return value;
    }

    export async function openAccount(db: EntityDb, body: Record<string, unknown>): Promise<void> {
      const number = text(body.number, "number");
      await db.insert(new Account({ number, owner: text(body.owner, "owner"), balance: money(body.balance) }));
    }

    export async function account(db: EntityDb, number: string) {
      const a = await db.repository(Account).get(db.ref(Account, number));
      return { number: a.number, owner: a.owner, balance: String(a.balance) };
    }

    export async function withdraw(db: EntityDb, number: string, amount: unknown, ref: unknown): Promise<void> {
      const address = db.ref(Account, number);
      const value = money(amount).neg();
      const request = text(ref, "Idempotency-Key");
      const work = async (tx: Tx) => {
        tx.increment(address, (a) => a.balance, value);
        tx.require(address, (a) => a.funds);
        tx.insertUnder(address, new Posting({ ref: request, amount: value }));
      };
      try {
        await db.runTxn(work, { key: `withdraw:${number}:${request}` });
      } catch (e) {
        if (!(e instanceof AlreadyCommitted)) throw e; // the same request again: it was done
      }
    }

    export async function postings(db: EntityDb, number: string, after: string | undefined, limit: number) {
      let listing = db.repository(Posting).list(db.ref(Account, number)).limit(Math.min(limit || 20, 100));
      if (after) listing = listing.after(new Cursor(after));
      const page = await listing.page();
      return {
        items: page.items.map((p) => ({ ref: p.ref, amount: String(p.amount) })),
        next: page.cursor ? String(page.cursor) : null,
      };
    }

    /** The refusals as HTTP status codes, in one place; undefined for anything else. */
    export function status(e: unknown): number | undefined {
      if (e instanceof BadRequest || e instanceof InvalidCursorError || e instanceof InvalidRequestError) return 400;
      if (e instanceof AccountNotFound) return 404;
      if (e instanceof AccountExists || e instanceof ConcurrentUpdate) return 409;
      if (e instanceof InsufficientFunds) return 422;
      if (e instanceof UnavailableError) return 503;
      if (e instanceof OutcomeUnknown) return 504;
      return undefined;
    }
    ```

    `flow.ts`:

    <!-- test: guide-nextjs/flow.ts -->
    ```ts
    // The same requests for every framework: `call` sends one and gives the status and the body.
    import assert from "node:assert/strict";

    export type Call = (method: string, path: string, body?: object, headers?: Record<string, string>) => Promise<[number, any]>;

    export async function flow(call: Call): Promise<void> {
      const account = { number: "A-1", owner: "Ann", balance: "100.00" };
      assert.equal((await call("POST", "/accounts", account))[0], 201);
      assert.equal((await call("POST", "/accounts", account))[0], 409);
      assert.equal((await call("GET", "/accounts/none"))[0], 404);
      const withdrawals = "/accounts/A-1/withdrawals";
      for (let i = 0; i < 2; i++) {
        // The second call is the same request: it is done once.
        assert.equal((await call("POST", withdrawals, { amount: "30.00" }, { "idempotency-key": "w-1" }))[0], 201);
      }
      assert.equal((await call("POST", withdrawals, { amount: "500.00" }, { "idempotency-key": "w-2" }))[0], 422);
      assert.equal((await call("GET", "/accounts/A-1"))[1].balance, "70.00");
      assert.deepEqual((await call("GET", "/accounts/A-1/postings"))[1].items, [{ ref: "w-1", amount: "-30.00" }]);
      assert.equal((await call("GET", "/accounts/A-1/postings?after=junk"))[0], 400);
    }
    ```

    `server-for-tests.ts`:

    <!-- test: guide-nextjs/server-for-tests.ts -->
    ```ts
    import { writeFileSync } from "node:fs";
    import { OliviaDbServer } from "@olivia-db/client/testing";
    import SCHEMA from "./bank.ts";

    /** A server of the test's own, and the environment the application reads it from. */
    export async function testServer(): Promise<OliviaDbServer> {
      writeFileSync("test-schema.olv", SCHEMA.olv());
      const server = await OliviaDbServer.start({ schema: "test-schema.olv", principal: "dev" });
      Object.assign(process.env, {
        OLIVIADB_URL: server.httpUrl,
        OLIVIADB_API_KEY: server.key,
        OLIVIADB_CA_FILE: server.caFile,
      });
      return server;
    }

    /** `call` over HTTP, for an application that listens at `base`. */
    export function http(base: string) {
      return async (method: string, path: string, body?: object, headers: Record<string, string> = {}) => {
        const r = await fetch(base + path, {
          method,
          headers: body ? { "content-type": "application/json", ...headers } : headers,
          body: body && JSON.stringify(body),
        });
        const text = await r.text();
        return [r.status, text ? JSON.parse(text) : null] as [number, any];
      };
    }
    ```

## One connection

`lib/db.ts` opens the database at the first request, not at import: `next build` runs without your
settings. The files import each other with the `.ts` ending, so set `"allowImportingTsExtensions":
true` in `tsconfig.json`.

`lib/db.ts`:

<!-- test: guide-nextjs/lib/db.ts -->
```ts
// Server only: the key must never reach the browser.
import type { EntityDb } from "@olivia-db/client/model";
import { connect, status, traceparent } from "../service.ts";

let connection: Promise<EntityDb> | undefined;

/** One EntityDb per process, made at the first request: `next build` runs without the settings. */
export function database(): Promise<EntityDb> {
  connection ??= connect().then(
    (c) => c.db,
    (e: unknown) => {
      connection = undefined; // the next request tries again
      throw e;
    },
  );
  return connection;
}

/** Runs a use case and turns its refusals into responses. */
export async function respond(
  request: Request,
  code: number,
  run: (db: EntityDb) => Promise<unknown>,
): Promise<Response> {
  try {
    const db = await database();
    const result = await traceparent.run(request.headers.get("traceparent") ?? undefined, () => run(db));
    return result === undefined ? new Response(null, { status: code }) : Response.json(result, { status: code });
  } catch (e) {
    const s = status(e);
    if (!s) throw e;
    return Response.json({ detail: (e as Error).message }, { status: s });
  }
}
```

## The route handlers

`app/accounts/route.ts`:

<!-- test: guide-nextjs/app/accounts/route.ts -->
```ts
import { respond } from "../../lib/db.ts";
import { openAccount } from "../../service.ts";

export const POST = (request: Request) => respond(request, 201, async (db) => openAccount(db, (await request.json()) as Record<string, unknown>));
```

`app/accounts/[number]/route.ts`:

<!-- test: guide-nextjs/app/accounts/[number]/route.ts -->
```ts
import { respond } from "../../../lib/db.ts";
import { account } from "../../../service.ts";

type Context = { params: Promise<{ number: string }> };

export const GET = async (request: Request, { params }: Context) => {
  const { number } = await params;
  return respond(request, 200, (db) => account(db, number));
};
```

`app/accounts/[number]/withdrawals/route.ts`:

<!-- test: guide-nextjs/app/accounts/[number]/withdrawals/route.ts -->
```ts
import { respond } from "../../../../lib/db.ts";
import { withdraw } from "../../../../service.ts";

type Context = { params: Promise<{ number: string }> };

export const POST = async (request: Request, { params }: Context) => {
  const { number } = await params;
  const { amount } = (await request.json()) as { amount?: string };
  return respond(request, 201, (db) => withdraw(db, number, amount, request.headers.get("idempotency-key")));
};
```

`app/accounts/[number]/postings/route.ts`:

<!-- test: guide-nextjs/app/accounts/[number]/postings/route.ts -->
```ts
import { respond } from "../../../../lib/db.ts";
import { postings } from "../../../../service.ts";

type Context = { params: Promise<{ number: string }> };

export const GET = async (request: Request, { params }: Context) => {
  const { number } = await params;
  const query = new URL(request.url).searchParams;
  const after = query.get("after") ?? undefined;
  return respond(request, 200, (db) => postings(db, number, after, Number(query.get("limit"))));
};
```

Server components and server actions use the same `database()`.

`app/metrics/route.ts` gives the counts of the database requests:

<!-- test: guide-nextjs/app/metrics/route.ts -->
```ts
import { metrics } from "../../service.ts";

export const dynamic = "force-dynamic";
export const GET = () => new Response(metrics(), { headers: { "content-type": "text/plain" } });
```

## Run it

The script starts both, calls the service and stops it; to keep the service up, run its line
without the lines after it.

<!-- test: guide-nextjs/02-run.sh -->
```sh
npx oliviadb-schema bank.ts --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
export OLIVIADB_URL=http://127.0.0.1:8443 OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
npx next dev > app.log 2>&1 &
app=$!
trap 'kill $app' EXIT
until curl -s -o /dev/null http://127.0.0.1:3000/accounts/none; do kill -0 $app; sleep 0.5; done
curl -fsS -X POST http://127.0.0.1:3000/accounts -H 'Content-Type: application/json' \
  -d '{"number":"A-1","owner":"Ann","balance":"100.00"}'
echo
curl -fsS http://127.0.0.1:3000/accounts/A-1
echo
curl -fsS http://127.0.0.1:3000/metrics | grep -q '^oliviadb_requests_total{status="200"}'
```

## Test them

A route handler is a function of a `Request`, so the test calls it without starting Next.js:

`next-test.ts`:

<!-- test: guide-nextjs/next-test.ts -->
```ts
// The route handlers are functions of a Request: they are tested without starting Next.js.
import { test } from "node:test";
import * as accounts from "./app/accounts/route.ts";
import * as one from "./app/accounts/[number]/route.ts";
import * as postings from "./app/accounts/[number]/postings/route.ts";
import * as withdrawals from "./app/accounts/[number]/withdrawals/route.ts";
import { flow } from "./flow.ts";
import { testServer } from "./server-for-tests.ts";

test("the flow", async (context) => {
  const database = await testServer();
  context.after(() => database.stop());
  await flow(async (method, path, body, headers = {}) => {
    const request = new Request(`http://app${path}`, { method, headers, body: body && JSON.stringify(body) });
    const [, , number, part] = new URL(request.url).pathname.split("/");
    const params = Promise.resolve({ number: number! });
    const response = !number
      ? await accounts.POST(request)
      : part === "withdrawals"
        ? await withdrawals.POST(request, { params })
        : part === "postings"
          ? await postings.GET(request, { params })
          : await one.GET(request, { params });
    const text = await response.text();
    return [response.status, text ? JSON.parse(text) : null];
  });
});
```

<!-- test: guide-nextjs/01-test.sh -->
```sh
export OLIVIADB_SERVER_BIN=$(command -v oliviadb-server)
node --test next-test.ts
```

A complete Next.js application with a server in containers is in [templates](../../templates.md).

## A later request: ETag and If-Match

A client reads in one request and writes in a later one. Send the version of what you showed as the
`ETag` of the `GET` (the node's `version` in double quotes), take it back from the `If-Match` header of
the write, and give it to the write:

```ts
await db.save(customer, { ifVersion: ifMatch.replaceAll('"', "") });
```

Answer 412 to the concurrent update that follows when the node was written since, and 400 to a text
that is not a version. The rules, and a program that runs them:
[transactions](../typescript/transactions.md#if-version).

## Settings

| Variable | Default | What it is |
|---|---|---|
| `OLIVIADB_URL` | none | the server |
| `OLIVIADB_API_KEY` | none | the service's key |
| `OLIVIADB_CA_FILE` | the system's trust | the certificate authority of a private server certificate |

Timeouts, retries and the other options of the client are on [connect and configure](../typescript/connect.md).

## Validation

`service.ts` checks what comes in before it reaches the database: texts must be present and an amount
is a text with at most two decimals, so no digit is lost. What does not pass is a 400. The database
checks the sizes and the rule again.

## Metrics and traces

`service.ts` counts the requests to the database and those sent again, and hands the caller's W3C
`traceparent` on with each of them, so the server's spans join your trace.
The application serves the counts at `/metrics`; keep that route away from your users. The server has its own [metrics](../../observability.md).

## Follow the changes

A worker of its own reads the [change stream](../typescript/beyond.md). Its key needs the `watch`
grant of the profile.

`follow.ts`:

<!-- test: guide-nextjs/follow.ts -->
```ts
// Follows the changes of one account. The position is kept after each change is handled, so
// that a restart misses nothing; a change may then be seen twice, never lost.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { OliviaDbClient } from "@olivia-db/client";

const client = new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: process.env.OLIVIADB_API_KEY! });
const from = existsSync("follow.position") ? readFileSync("follow.position", "utf8") : "now";
const stream = await client.changeStream([`Account/${process.argv[2]}`], from);
console.log("following");
for await (const event of stream.events) {
  const change = event.data as { op: string; path: string };
  console.log(change.op, change.path); // your handler
  writeFileSync("follow.position", event.id);
}
```

`write.ts` makes something to follow:

<!-- test: guide-nextjs/write.ts -->
```ts
import { Decimal } from "@olivia-db/client/model";
import { Account } from "./bank.ts";
import { connect } from "./service.ts";

const { client, db } = await connect();
const [number, what] = process.argv.slice(2);
if (what === "open") {
  await db.insert(new Account({ number: number!, owner: "Ann", balance: Decimal.parse("1.00") }));
} else {
  const account = await db.repository(Account).get(db.ref(Account, number!));
  account.balance = Decimal.parse("2.00");
  await db.save(account);
}
client.close();
```

With the server of the run above: the follower is stopped, a change is made, and the next start gets it.

<!-- test: guide-nextjs/03-follow.sh -->
```sh
export OLIVIADB_URL=http://127.0.0.1:8443 OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
lines() { until [ "$(wc -l < follow.log)" -ge $1 ]; do sleep 0.2; done; sleep 0.5; }

node follow.ts F-1 > follow.log &
follower=$!
lines 1
node write.ts F-1 open
lines 2
kill $follower
node write.ts F-1 change    # nobody is following
node follow.ts F-1 >> follow.log &
follower=$!
lines 4
kill $follower
cat follow.log
```

<!-- test: guide-nextjs/03-follow.out -->
```text
following
insert Account/F-1
following
replace Account/F-1
```

## Deploy it

Deploy the schema of the classes first ([schema changes](../typescript/deploy.md)). `next build` needs no database; give the settings to the server at run time. Each server process has its
own client. Keep the key on the server: nothing of it may reach the browser.
Use a readiness probe that fails while the database is not reachable, and pass the caller's
`Idempotency-Key` through, so that a retried request is recognised.

## Users and permissions

The service talks to OliviaDB with its own key, so the server sees the service's principal and its
profile. Your application authenticates its users and decides what each may do before it calls a use
case. To have the database itself limit what a user's request can touch, see
[identity and access](../../identity-access.md). Change streams, totals and search are read with the
client's own methods or the generated client beside the model ([queries](../../queries.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Next.js project as on the Next.js page of the
    SDK 2.0 guides: our classes as the model, one client per process, the refusals mapped to HTTP
    status codes in one place, and a test against OliviaDbServer. Run it and show me the output.
    ```
