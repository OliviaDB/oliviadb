<!-- SPDX-License-Identifier: Apache-2.0 -->
# NestJS

A NestJS application: a global module provides the `EntityDb`, controllers take it by token, and an exception filter maps the refusals.

```sh
npm pkg set type=module
npm install @olivia-db/client@^0.7.1 @nestjs/common @nestjs/core @nestjs/platform-express reflect-metadata rxjs
npm install --save-dev typescript @types/node
```

The configuration is three environment variables: `OLIVIADB_URL`, `OLIVIADB_API_KEY` and, for a
private certificate authority, `OLIVIADB_CA_FILE` ([every option](../typescript/connect.md)). Deploy
the schema of the classes first ([schema changes](../typescript/deploy.md)); the profile's `service`
is the principal of your key. The test needs `oliviadb-server` and `openssl`
([testing](../typescript/testing.md)).

<!-- test: guide-nestjs/packages.txt -->
```text
@nestjs/common@12.7.6 @nestjs/core@12.7.6 @nestjs/platform-express@12.7.6 reflect-metadata@0.2.2 rxjs@7.8.2 typescript @types/node
```

## The model, the use cases and the test

The same small bank in every TypeScript guide: accounts, postings, one rule
([the model](../typescript/model.md), [transactions](../typescript/transactions.md)). The use cases
in `service.ts` know nothing of the framework; `withdraw` takes the request's own key, so a repeated
request is done once. `flow.ts` holds the requests the test sends.

??? example "bank.ts, service.ts, flow.ts, server-for-tests.ts"

    `bank.ts`:

    <!-- test: guide-nestjs/bank.ts -->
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

    <!-- test: guide-nestjs/service.ts -->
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

    <!-- test: guide-nestjs/flow.ts -->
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

    <!-- test: guide-nestjs/server-for-tests.ts -->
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

## The module

Opening checks the classes against the deployed schema, so a wrong deployment does not start.
`enableShutdownHooks` lets the module close the client.

`nest-database.ts`:

<!-- test: guide-nestjs/nest-database.ts -->
```ts
import { Global, Inject, Module, type OnApplicationShutdown } from "@nestjs/common";
import type { OliviaDbClient } from "@olivia-db/client";
import { connect } from "./service.ts";

export const DATABASE = Symbol("EntityDb");
const CONNECTION = Symbol("connection");

/** One client and one EntityDb for the application, closed when it shuts down. */
@Global()
@Module({
  providers: [
    { provide: CONNECTION, useFactory: connect }, // the application does not start if they differ
    { provide: DATABASE, useFactory: (c: Awaited<ReturnType<typeof connect>>) => c.db, inject: [CONNECTION] },
  ],
  exports: [DATABASE],
})
export class DatabaseModule implements OnApplicationShutdown {
  private readonly connection: { client: OliviaDbClient };
  constructor(@Inject(CONNECTION) connection: { client: OliviaDbClient }) {
    this.connection = connection;
  }
  onApplicationShutdown(): void {
    this.connection.client.close();
  }
}
```

## The controller and the filter

`nest-app.ts`:

<!-- test: guide-nestjs/nest-app.ts -->
```ts
import {
  Body,
  Catch,
  Controller,
  Get,
  Headers,
  HttpException,
  Inject,
  Module,
  Header,
  Param,
  Post,
  Query,
  type ArgumentsHost,
  type MiddlewareConsumer,
  type NestModule,
} from "@nestjs/common";
import { APP_FILTER, BaseExceptionFilter } from "@nestjs/core";
import type { EntityDb } from "@olivia-db/client/model";
import { DATABASE, DatabaseModule } from "./nest-database.ts";
import * as service from "./service.ts";

@Controller("accounts")
class AccountsController {
  private readonly db: EntityDb;
  constructor(@Inject(DATABASE) db: EntityDb) {
    this.db = db;
  }

  @Post()
  async open(@Body() body: Record<string, unknown>) {
    await service.openAccount(this.db, body ?? {});
  }

  @Get(":number")
  read(@Param("number") number: string) {
    return service.account(this.db, number);
  }

  @Post(":number/withdrawals")
  async withdraw(
    @Param("number") number: string,
    @Body() body: { amount?: string },
    @Headers("idempotency-key") key: string,
  ) {
    await service.withdraw(this.db, number, body?.amount, key);
  }

  @Get(":number/postings")
  postings(@Param("number") number: string, @Query("after") after?: string, @Query("limit") limit?: string) {
    return service.postings(this.db, number, after, Number(limit));
  }
}

@Controller("metrics")
class MetricsController {
  @Get()
  @Header("content-type", "text/plain")
  read() {
    return service.metrics();
  }
}

/** The refusals as HTTP errors, for every controller. */
@Catch()
class Refusals extends BaseExceptionFilter {
  override catch(e: unknown, host: ArgumentsHost): void {
    const status = service.status(e);
    super.catch(status ? new HttpException({ detail: (e as Error).message }, status) : e, host);
  }
}

@Module({
  imports: [DatabaseModule],
  controllers: [AccountsController, MetricsController],
  providers: [{ provide: APP_FILTER, useClass: Refusals }],
})
export class AppModule implements NestModule {
  configure(consumer: MiddlewareConsumer): void {
    consumer
      .apply((req: { headers: Record<string, string | undefined> }, _res: unknown, next: () => void) =>
        service.traceparent.run(req.headers.traceparent, next),
      )
      .forRoutes("*path");
  }
}
```

`nest-main.ts`:

<!-- test: guide-nestjs/nest-main.ts -->
```ts
import "reflect-metadata";
import { NestFactory } from "@nestjs/core";
import { AppModule } from "./nest-app.ts";

const app = await NestFactory.create(AppModule);
app.enableShutdownHooks();
await app.listen(process.env.PORT ?? 3000);
```

## Compile and test

NestJS uses decorators, so the application is compiled; the model classes need none.

`tsconfig.json`:

<!-- test: guide-nestjs/tsconfig.json -->
```json
{
  "compilerOptions": {
    "strict": true,
    "target": "es2022",
    "module": "nodenext",
    "experimentalDecorators": true,
    "rewriteRelativeImportExtensions": true,
    "outDir": "dist",
    "skipLibCheck": true,
    "types": ["node"]
  },
  "files": ["nest-main.ts", "nest-test.ts"]
}
```

`nest-test.ts`:

<!-- test: guide-nestjs/nest-test.ts -->
```ts
import "reflect-metadata";
import assert from "node:assert/strict";
import type { AddressInfo } from "node:net";
import { test } from "node:test";
import { NestFactory } from "@nestjs/core";
import { flow } from "./flow.ts";
import { AppModule } from "./nest-app.ts";
import { http, testServer } from "./server-for-tests.ts";

test("the flow", async (context) => {
  const database = await testServer();
  context.after(() => database.stop());
  const app = await NestFactory.create(AppModule, { logger: false });
  context.after(() => app.close());
  await app.listen(0);
  const base = `http://127.0.0.1:${(app.getHttpServer().address() as AddressInfo).port}`;
  await flow(http(base));
  assert.match(await (await fetch(`${base}/metrics`)).text(), /oliviadb_requests_total\{status="200"\}/);
});
```

<!-- test: guide-nestjs/01-test.sh -->
```sh
export OLIVIADB_SERVER_BIN=$(command -v oliviadb-server)
npx tsc -p tsconfig.json
node --test dist/nest-test.js
```

## Run it

A development server with the schema of the classes, and the application against it
([ten minutes to a first object](../typescript/start.md) explains the first two lines):

The script starts both, calls the service and stops it; to keep the service up, run its line
without the lines after it.

<!-- test: guide-nestjs/02-run.sh -->
```sh
npx oliviadb-schema bank.ts --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
export OLIVIADB_URL=http://127.0.0.1:8443 OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
npx tsc -p tsconfig.json
node dist/nest-main.js > app.log 2>&1 &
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

<!-- test: guide-nestjs/follow.ts -->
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

<!-- test: guide-nestjs/write.ts -->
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

<!-- test: guide-nestjs/03-follow.sh -->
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

<!-- test: guide-nestjs/03-follow.out -->
```text
following
insert Account/F-1
following
replace Account/F-1
```

## Deploy it

Deploy the schema of the classes first ([schema changes](../typescript/deploy.md)). Compile with `tsc` and run `dist/nest-main.js`; each process has its own client, and the shutdown
hooks close it.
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
    Using the oliviadb-develop skill, add OliviaDB to our NestJS project as on the NestJS page of the
    SDK 2.0 guides: our classes as the model, one client per process, the refusals mapped to HTTP
    status codes in one place, and a test against OliviaDbServer. Run it and show me the output.
    ```
