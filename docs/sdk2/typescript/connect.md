<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: connect and configure

The model uses the HTTPS client, `OliviaDbClient`. Make **one client and one `EntityDb` per process**
and share them; `close()` the client at shutdown. A transaction object belongs to the run that got
it. The client is for servers: never put a key into a browser bundle. It runs on Node.js 22.18 or later,
in long-running services and in serverless functions on Node.js.

`EntityDb.open` asks the server for its capabilities and layouts and fails when the classes and the
deployed schema differ. Open it at start-up.

## Every option

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `baseUrl` | required | the server, or a list with the nodes of a high-availability pair | list every node |
| `apiKey` or `token` | one is required | `Authorization`; `token` may be a function, asked again shortly before the token expires and after a 401 | OAuth or workload identity: give a function |
| `ca`, `caFile` | the platform's roots | trust this certificate authority instead | a private CA |
| `timeoutMs` | 30000 | how long one exchange may take | shorter than your request deadline |
| `retries` | 3 | rounds over the nodes for a request that was not done | |
| `retryForMs` | 15000 | how long such a request is retried at least; longer than a failover | 0 leaves the count alone |
| `traceparent` | none | a W3C `traceparent`, or a function asked per request | to join your traces |
| `onRequest` | none | told when a request ends: method, path, status, `durationMs`, error | logs, metrics, spans |
| `onRetry` | none | told before a request is sent again | count retries |
| `fetch` | the platform's | the function that sends | a proxy or an agent of your own |

**A token function belongs to the client, never to a request.** The client keeps the token it got until
shortly before it expires, or a 401, and sends it with every request of every request. A function that
returns the signed-in user's token would send one user's token with another user's request. Give it the
service's own token (a service account). Where the server must see each end user, make one client per
user; over plain HTTP one service key can also send each user's token [on behalf of](../../network-api.md#on-behalf-of-an-end-user).

A request that was not done is sent again by itself. A write whose answer did not come is another
matter: see [transactions](transactions.md#when-the-answer-is-lost).

## Over the native protocol

`NativeClient.connect` and `ReconnectingNativeClient.connect` take `token` or `apiKey`, `timeoutMs`
and:

| Option | Default | Effect | When to change it |
|---|---|---|---|
| `tls` | TLS, verified against the system's roots | the TLS options (`caFile`, `ca`); `false` is plain TCP | a private CA; `false` only for a server on this machine |
| `serverName` (in `tls`) | the host connected to | the name the server's certificate must carry | you connect by an address or through a tunnel |
| `signal` | none | an `AbortSignal` that gives up connecting (`NativeClient.connect`) | a deadline of your own |
| `retry` | the client's own | `retries` and `retryForMs` of the reconnecting client | as for HTTP above |

## Logs and metrics

A path names keys, so use `pathTemplate` as a metric label. `connect.ts`:

<!-- test: guide-model-ts-classes/connect.ts -->
```ts
import { OliviaDbClient, type RequestEvent } from "@olivia-db/client";
import { EntityDb } from "@olivia-db/client/model";
import SHOP, { CLASSES, Customer } from "./shop.ts";

function log(e: RequestEvent): void {
  if (e.path.startsWith("/v1/aggregates/")) console.log(e.method, e.status, e.pathTemplate);
}

const client = new OliviaDbClient({
  baseUrl: process.env.OLIVIADB_URL ?? "http://127.0.0.1:8443",
  apiKey: process.env.OLIVIADB_API_KEY!,
  timeoutMs: 5_000,
  retryForMs: 20_000,
  onRequest: log,
});
try {
  const db = await EntityDb.open(client, SHOP, CLASSES);
  console.log((await db.repository(Customer).find(db.ref(Customer, "c1"))) !== undefined);
} finally {
  client.close();
}
```

<!-- test: guide-model-ts-classes/07-connect.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) node connect.ts
```

[Connect](../../connect.md) covers keys, OAuth and TLS on the server's side.

**A warning at open.** With a 0.7.0 server `EntityDb.open` warns that the fields are not checked against
the key's profile, because the server has no capability `catalog.fields`. Everything works; a server
of 0.7.1 checks them.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, configure the OliviaDB client of our service: one client per
    process, the key from the environment, our timeouts, a metric per request with the path template,
    and close on shutdown. Show me the code and a run.
    ```
