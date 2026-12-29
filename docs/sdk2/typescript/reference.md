<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: API reference

Every public name of `@olivia-db/client`, by entry point, made from its JSDoc (your editor shows the same
text). Start with the [guide](start.md); this page is for looking a name up. The DL/I package is in
[DL/I by language](../../dli-api-by-language.md), the framework adapters on
[their pages](../../framework-adapters.md).

## `@olivia-db/client`

### `asVersion`

```ts
function asVersion(v: unknown): bigint
```

A version as a bigint (exact); throws `TypeError` for a `number` and `RangeError` for text that is
not a non-negative decimal integer.

### `AuthenticationError`

```ts
class AuthenticationError extends OliviaDbError
```

401: the credential does not authenticate. Sending it again fails again.

#### `AuthenticationError.name`

```ts
override readonly name: string
```

Standard error name (`"AuthenticationError"`).

### `ClientOptions`

```ts
interface ClientOptions {
    baseUrl: string | string[];
    token?: string | TokenFunction;
    apiKey?: string;
    retries?: number;
    retryForMs?: number;
    traceparent?: TraceparentSource;
    onRequest?: RequestHook;
    onRetry?: RetryHook;
    fetch?: typeof fetch;
    timeoutMs?: number;
    ca?: string | Buffer;
    caFile?: string;
}
```

Configuration options for {@link OliviaDbClient}.

### `ConditionFailedError`

```ts
class ConditionFailedError extends PreconditionFailedError
```

412 `condition-failed`: a `where` or `after` condition did not hold (`conditionName`, `phase`, `path`).

#### `ConditionFailedError.name`

```ts
override readonly name: string
```

Standard error name (`"ConditionFailedError"`).

#### `ConditionFailedError.failedCondition`

```ts
failedCondition: { readonly name?: string | undefined; readonly cond: unknown; } | undefined
```

The condition of the request that did not hold, set by the version 2 handle.

#### `ConditionFailedError.failed`

```ts
failed(c: { readonly name?: string; readonly cond: unknown }): boolean
```

Whether `c` is the condition of the version 2 write that did not hold: matched by what it says, so the
application keeps a condition as a value and writes no name (OliviaDB/oliviadb#321).

### `Conflict`

```ts
interface Conflict {
    readonly op_index: number;
    readonly reason: "exists" | "unique-index";
    readonly path: string;
    readonly existing: string;
    readonly index?: string;
}
```

One conflict of a refused transaction (spec `native-protocol.md` 4.11).

### `ConflictError`

```ts
class ConflictError extends OliviaDbError
```

409: the node exists already, a unique index holds the key, a reference blocks the delete.

#### `ConflictError.name`

```ts
override readonly name: string
```

Standard error name (`"ConflictError"`).

#### `ConflictError.conflicts`

```ts
get conflicts(): Conflict[]
```

Every `exists` and `unique-index` conflict of the refused transaction, in the order of its
operations, at most 32; empty when the server does not send them (capability
`errors.conflicts`). `index` and `existing` are those of the first.

#### `ConflictError.expectedRevision`

```ts
get expectedRevision(): number | undefined
```

On a version conflict of a state write: the revision the write named.

#### `ConflictError.actualRevision`

```ts
get actualRevision(): number | undefined
```

On a version conflict of a state write: the revision the document has.

### `ConnectionClosedError`

```ts
class ConnectionClosedError extends UnavailableError
```

This client or connection is closed: no later request on it can succeed, so `retryable` is
false. The request was not done. Connect again, or use `ReconnectingNativeClient`, which does
that itself.

#### `ConnectionClosedError.name`

```ts
override readonly name: string
```

Standard error name (`"ConnectionClosedError"`).

### `DuplicateKeyError`

```ts
class DuplicateKeyError extends ConflictError
```

409 `exists`: the node to insert is already there (`existing`).

#### `DuplicateKeyError.name`

```ts
override readonly name: string
```

Standard error name (`"DuplicateKeyError"`).

### `Fact`

```ts
interface Fact {
    entity: string;
    attr: string;
    value: string;
    valid_from?: number;
}
```

A structured fact asserted with an episode in {@link RememberArgs}.

### `ForbiddenError`

```ts
class ForbiddenError extends OliviaDbError
```

403: no grant covers the request.

#### `ForbiddenError.name`

```ts
override readonly name: string
```

Standard error name (`"ForbiddenError"`).

### `GoneError`

```ts
class GoneError extends OliviaDbError
```

410: the version asked for is older than the versions kept.

#### `GoneError.name`

```ts
override readonly name: string
```

Standard error name (`"GoneError"`).

### `IdempotencyConflictError`

```ts
class IdempotencyConflictError extends ConflictError
```

409 `idempotency-conflict`: the idempotency key was used for another request.

#### `IdempotencyConflictError.name`

```ts
override readonly name: string
```

Standard error name (`"IdempotencyConflictError"`).

### `InvalidRequestError`

```ts
class InvalidRequestError extends OliviaDbError
```

400 or 422: the request is not valid.

#### `InvalidRequestError.name`

```ts
override readonly name: string
```

Standard error name (`"InvalidRequestError"`).

### `isTlsFailure`

```ts
function isTlsFailure(err: unknown): boolean
```

A certificate the client does not trust (Node's TLS error codes): the TLS handshake failed, so no
request reached the server, and sending it again cannot help (OliviaDB/oliviadb#400).

### `Json`

```ts
type Json = Record<string, unknown>;
```

A JSON object map used for wire payloads and problem documents.

### `newTraceparent`

```ts
function newTraceparent(sampled = false): string
```

A fresh W3C `traceparent` (`00-<trace id>-<parent id>-<flags>`, W3C Trace Context 3.2): a random
16-byte trace id and 8-byte parent id, never all zero. `sampled` sets the flag that asks the
server to record the trace.

### `newTxnId`

```ts
function newTxnId(...paths: (string | { readonly path: unknown })[]): string
```

A fresh transaction handle, to store before the write is sent (the `txnId` option). `paths`: the
typed paths (or path texts) the write is about, in the order of its operations; the first one with
a literal type and key is the handle's route.

### `NotFoundError`

```ts
class NotFoundError extends OliviaDbError
```

404: no such node, index entry or route.

Example:

```ts
import { OliviaDbClient, NotFoundError, ConflictError, OutcomeUnknownError } from "@olivia-db/client";

async function readOrHandle(client: OliviaDbClient): Promise<void> {
  try {
    await client.stateGet(["demo"], "missing");
  } catch (err) {
    if (err instanceof NotFoundError) console.log("missing", err.status);
    else if (err instanceof ConflictError) console.log("conflicts", err.conflicts.length);
    else if (err instanceof OutcomeUnknownError) console.log("check txn", err.txnId);
    else throw err;
  }
}
```

#### `NotFoundError.name`

```ts
override readonly name: string
```

Standard error name (`"NotFoundError"`).

### `NotSupportedError`

```ts
class NotSupportedError extends InvalidRequestError
```

The server is older than the call needs; nothing was written.

#### `NotSupportedError.name`

```ts
override readonly name: string
```

Standard error name (`"NotSupportedError"`).

### `NotYetVisibleError`

```ts
class NotYetVisibleError extends PreconditionFailedError
```

412 `not-yet-visible`: a version or time this transaction cannot read yet.

#### `NotYetVisibleError.name`

```ts
override readonly name: string
```

Standard error name (`"NotYetVisibleError"`).

### `OliviaDbClient`

```ts
class OliviaDbClient
```

HTTP/HTTPS client for OliviaDB's network API (agent memory, agent state, and layer-1 reads/writes).

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";
const client = new OliviaDbClient({
  baseUrl: "https://localhost:8443",
  apiKey: "dev-key",
  timeoutMs: 10_000,
  retries: 2,
});
await client.statePut({ namespace: ["demo"], key: "k1", value: { n: 1 } });
const item = await client.stateGet(["demo"], "k1");
console.log(item?.value);
client.close();
```

#### `OliviaDbClient.close`

```ts
close(): void
```

Ends the client: connections kept open are closed (when it has its own, with `ca` or
`caFile`), and later requests fail with {@link UnavailableError}. Also `using client = ..`
and `Symbol.dispose`. Nothing else needs closing: `fetch` makes connections when needed.

#### `OliviaDbClient.outcome`

```ts
async outcome(txnId: string, o?: RequestOptions): Promise<Outcome>
```

What became of the write with this handle (spec `native-protocol.md` 4.15). `never` closes the
handle: a first request still on its way is then refused. A retryable `ConflictError`
(`in-progress`), a 503 or a 504 is no outcome: ask again.

#### `OliviaDbClient.request`

```ts
request<T = Json>(method: string, path: string, body?: object, o?: RequestOptions): Promise<T>
```

Any route of the network API: `path` from `/v1`, with its query, already encoded. The
answer's JSON; a failure throws OliviaDbError after the client's retries and failover.
The typed models and queries (`@olivia-db/client/dsl`) send their requests through it.

#### `OliviaDbClient.requestText`

```ts
async requestText(
    method: string,
    path: string,
    body?: object,
    headers?: Record<string, string>,
    resend?: boolean,
  ): Promise<string>
```

`request` that gives the answer's text, for a caller that parses it itself (the model keeps
64-bit numbers); `headers` and `resend` as of a write under an idempotency key.

#### `OliviaDbClient.requestKeyed`

```ts
requestKeyed<T = Json>(method: string, path: string, body: object, key: string, o?: RequestOptions): Promise<T>
```

A write under an idempotency key (header `Idempotency-Key`, spec `schema.md` 6.4).

#### `OliviaDbClient.requestHandled`

```ts
requestHandled<T = Json>(method: string, path: string, body: object, txnId: string, o?: RequestOptions): Promise<T>
```

A write under a transaction handle the caller made (header `OliviaDB-Txn-Id`).

#### `OliviaDbClient.find`

```ts
find<T = Json>(
    type: string,
    by: string[],
    key: string[],
    params: Record<string, string> = {},
    o?: RequestOptions,
  ): Promise<T>
```

`GET /v1/find/{type}`: ask a node type (its path, `Customer/Card`) by the value of the fields
`by`; the server chooses the index (no synchronous index of the type that starts with those
fields: 422 `no-index`, never a scan). The answer of a lookup, whose `index` names the index
used; `params` are those of a lookup (`limit`, `after`, `from`, `to`, `prefix`, `count`).

#### `OliviaDbClient.requestRead`

```ts
requestRead<T = Json>(path: string, body: object, o?: RequestOptions): Promise<T>
```

A route that reads with a POST (`/v1/aggregates:batchGet`): like `request`, but a request
that was sent and got no answer is sent again, as a GET would be.

#### `OliviaDbClient.remember`

```ts
remember(a: RememberArgs): Promise<Json>
```

Write an episode and optional structured facts (`POST /v1/memory/remember`).
Idempotent per `step_id`; throws {@link InvalidRequestError} if `step_id` is missing.

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";
const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey: "dev-key" });
await client.remember({ thread: "chat-1", text: "User prefers dark mode", step_id: "s1" });
const ctx = await client.recall({ query: "theme preference", thread: "chat-1", budget: 200 });
console.log(ctx.text);
```

#### `OliviaDbClient.recall`

```ts
recall(a: RecallArgs): Promise<RecallResult>
```

Recall ranked memory context for `a.query` within `a.budget` tokens (`POST /v1/memory/recall`).

#### `OliviaDbClient.expand`

```ts
expand(pack: string, ref: string): Promise<Json>
```

Expand one item reference from a previous {@link recall} pack (`POST /v1/memory/expand`).

#### `OliviaDbClient.feedback`

```ts
feedback(a: {
    pack: string;
    used_refs?: string[];
    answer?: string;
    outcome?: "success" | "failure" | "unknown";
  }): Promise<Json>
```

Record which recalled references were used and the call outcome (`POST /v1/memory/feedback`).

#### `OliviaDbClient.assertFact`

```ts
assertFact(a: {
    entity: string;
    attr: string;
    value: string;
    evidence?: string;
    expected_version?: U64;
  }): Promise<Json>
```

Assert a fact `(entity, attr, value)` in agent memory (`POST /v1/memory/facts`).
Throws {@link PreconditionFailedError} (412) if `expected_version` does not match.

#### `OliviaDbClient.retract`

```ts
retract(fact_id: U64, reason?: string): Promise<Json>
```

Retract a previously asserted fact by id (`POST /v1/memory/facts/retract`).

#### `OliviaDbClient.consolidate`

```ts
consolidate(cool_after_days?: number): Promise<Json>
```

Consolidate older episodes into digests (`POST /v1/memory/consolidate`).

#### `OliviaDbClient.exportSubject`

```ts
exportSubject(entity: string): Promise<Json>
```

Export every episode and fact stored for `entity` (`POST /v1/admin/subjects/export`, admin scope).

#### `OliviaDbClient.eraseSubject`

```ts
eraseSubject(entity: string, request_state?: string): Promise<Json>
```

First call: {input_required, request_state}; after the confirmation, call again with request_state.

#### `OliviaDbClient.layoutGet`

```ts
layoutGet(id: string): Promise<Json>
```

The numbered fields of a registered writer layout (read scope).

#### `OliviaDbClient.adminLayouts`

```ts
adminLayouts(id?: string): Promise<Json>
```

List registered layouts, or retrieve one and its sources by id (admin).

#### `OliviaDbClient.aggEraseSubject`

```ts
aggEraseSubject(aggregate: string, subject: string): Promise<Json>
```

Irreversibly erase an aggregate subject (admin).

#### `OliviaDbClient.adminReport`

```ts
async adminReport(which: "stats" | "check"): Promise<Json>
```

The operator report (stats or check; admin).

#### `OliviaDbClient.memoryIndexPurge`

```ts
memoryIndexPurge(): Promise<Json>
```

Compact deleted recall-index entries out of the live files (admin).

#### `OliviaDbClient.path`

```ts
path(p: string): Promise<Json>
```

Evaluate a path-language expression (`GET /v1/path`).

#### `OliviaDbClient.catalog`

```ts
catalog(): Promise<Json>
```

Return the server's data catalog (`GET /v1/data/catalog`) of collections and readable node types.

#### `OliviaDbClient.dataRecall`

```ts
dataRecall(query: string, budget = 1000, collection?: string): Promise<Json>
```

Recall ranked snippets from layer-1 data within `budget` tokens (default `1000`, `POST /v1/data/recall`).

#### `OliviaDbClient.statePut`

```ts
async statePut(a: {
    namespace: string[];
    key: string;
    value: unknown;
    ttl_ms?: number;
    /** Only if the document is at this revision (0: only if absent). */
    expected_revision?: number;
    /** @deprecated since 0.6.0: use `expected_revision`; giving both is an error. */
    expected_version?: number;
    index?: string[] | false;
    vector?: number[];
    visibility?: "private" | "tenant";
  }): Promise<{
    revision: number;
    /** @deprecated since 0.6.0: use `revision`. */
    version: number;
  }>
```

Write one agent-state document (`POST /v1/state/put`).
Throws `TypeError` if both `expected_revision` and deprecated `expected_version` are given,
and {@link ConflictError} (409) when the revision guard does not match.

#### `OliviaDbClient.statePutMany`

```ts
async statePutMany(a: {
    namespace: string[];
    items: Array<{ key?: string; value: unknown; ttl_ms?: number; index?: string[] | false; vector?: number[] }>;
    visibility?: "private" | "tenant";
  }): Promise<Array<{ key: string; version: number }>>
```

Write up to 1000 documents of one namespace in one transaction: all are stored or none (a server of
0.6.4 or later; an earlier one answers 422 `unknown argument`). An item without `key` is appended
under a fresh increasing key, as `stateAppend` does. The answer has one `{key, version}` per item,
in the order given.

#### `OliviaDbClient.stateUpdate`

```ts
stateUpdate(a: {
    namespace: string[];
    key: string;
    ops: Array<{ op: "inc" | "set" | "remove" | "merge"; path?: string; by?: number; value?: unknown }>;
    create?: boolean;
    visibility?: "private" | "tenant";
  }): Promise<{ value: unknown; version: number; attempts: number; pessimistic: boolean }>
```

Change one document atomically (an optimistic transaction on the server): inc, set, remove, merge.

#### `OliviaDbClient.stateAppend`

```ts
stateAppend(a: { namespace: string[]; value: unknown; ttl_ms?: number }): Promise<{ key: string; version: number }>
```

Append a document under a fresh increasing key in `a.namespace` (`POST /v1/state/append`).

#### `OliviaDbClient.stateGet`

```ts
async stateGet(namespace: string[], key: string): Promise<StateItem | null>
```

Read one agent-state document at `(namespace, key)`, returning `null` on 404.

#### `OliviaDbClient.stateGetMany`

```ts
async stateGetMany(namespace: string[], keys: string[]): Promise<(StateItem | null)[]>
```

The documents at `keys` of one namespace, one entry per key in the order given (`null` where there
is none): one request per 100 keys. A server without the route (404 or 405: the route itself never
answers 404) is read key by key, and the refusal is paid once per client.

#### `OliviaDbClient.stateDelete`

```ts
async stateDelete(
    namespace: string[],
    key?: string,
    prefix = false,
    visibility?: "private" | "tenant",
  ): Promise<number>
```

Delete one document (`key`), or with `prefix` every document under the namespace path; returns how
many were deleted. `visibility` says which of your two documents of one key to delete; without it
the private one goes first. A server before 0.7.1 refuses it with a 422 and deletes nothing.

#### `OliviaDbClient.stateClear`

```ts
async stateClear(namespace: string[]): Promise<number>
```

Delete every document of this namespace and of no other (`stateDelete(..., true)` also deletes the
namespaces below it). One request and all or nothing on a 0.6.4 server (`state_delete` with `all`);
resolves to how many were deleted. A server that refuses the argument (422, `unknown argument`)
gets one request per document instead, which is not atomic.

#### `OliviaDbClient.stateList`

```ts
async stateList(
    namespace: string[],
    o: { after?: string; limit?: number; reverse?: boolean } = {},
  ): Promise<StateItem[]>
```

One page of a namespace's documents; `after` is the previous page's `next` (or a key).

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";

const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey: "dev-key" });
const items = await client.stateList(["demo"], { limit: 50, reverse: true });
for await (const item of client.iterStateList(["demo"])) {
  console.log(item.key, item.revision);
}
client.close();
```

#### `OliviaDbClient.stateListPage`

```ts
async stateListPage(
    namespace: string[],
    o: { after?: string; limit?: number; reverse?: boolean } = {},
  ): Promise<StatePage<StateItem>>
```

One page of documents in `namespace` together with its `next` cursor (`null` on the last page).

#### `OliviaDbClient.iterStateList`

```ts
iterStateList(namespace: string[], o: { reverse?: boolean; page?: number } = {}): AsyncGenerator<StateItem>
```

Every document of a namespace, `page` at a time (1 to 1000), following the server's cursors.

#### `OliviaDbClient.stateNamespaces`

```ts
async stateNamespaces(
    o: {
      prefix?: string[];
      suffix?: string[];
      max_depth?: number;
      limit?: number;
      offset?: number;
      after?: string;
    } = {},
  ): Promise<string[][]>
```

One page of namespaces matching optional `prefix`, `suffix`, and `max_depth` filters.

#### `OliviaDbClient.stateNamespacesPage`

```ts
async stateNamespacesPage(
    o: {
      prefix?: string[];
      suffix?: string[];
      max_depth?: number;
      limit?: number;
      offset?: number;
      after?: string;
    } = {},
  ): Promise<StatePage<string[]>>
```

One page of namespaces together with its `next` cursor (`POST /v1/state/namespaces`).

#### `OliviaDbClient.iterStateNamespaces`

```ts
iterStateNamespaces(
    o: { prefix?: string[]; suffix?: string[]; max_depth?: number; page?: number } = {},
  ): AsyncGenerator<string[]>
```

Every namespace under `prefix` (sorted), following the server's cursors.

#### `OliviaDbClient.stateSearch`

```ts
async stateSearch(
    namespace_prefix: string[],
    o: {
      query?: string;
      vector?: number[];
      filter?: Json;
      limit?: number;
      offset?: number;
      semantic?: boolean;
      /** BM25 word matching only, no embedder (servers from 0.6; scores are BM25 scores). */
      lexical?: boolean;
      only_matches?: boolean;
      min_score?: number;
      after?: string;
    } = {},
  ): Promise<StateItem[]>
```

Search documents under `namespace_prefix` by text, vector, or metadata filter; returns one page of items.

#### `OliviaDbClient.stateSearchPage`

```ts
async stateSearchPage(
    namespace_prefix: string[],
    o: {
      query?: string;
      vector?: number[];
      filter?: Json;
      limit?: number;
      offset?: number;
      semantic?: boolean;
      /** BM25 word matching only, no embedder (servers from 0.6; scores are BM25 scores). */
      lexical?: boolean;
      only_matches?: boolean;
      min_score?: number;
      after?: string;
    } = {},
  ): Promise<StatePage<StateItem>>
```

Search documents under `namespace_prefix` and return items together with the `next` cursor (`POST /v1/state/search`).

#### `OliviaDbClient.iterStateSearch`

```ts
iterStateSearch(
    namespace_prefix: string[],
    o: { query?: string; vector?: number[]; filter?: Json; semantic?: boolean; page?: number } = {},
  ): AsyncGenerator<StateItem>
```

Every hit of a search, in its order, following the server's cursors.

#### `OliviaDbClient.watch`

```ts
async watch(w: { entities?: string[]; paths?: string[] }): Promise<string>
```

Create a watch on memory entities or layer-1 paths (`POST /v1/watches`); returns the watch id.

#### `OliviaDbClient.watchRead`

```ts
watchRead(id: string): Promise<Json>
```

Poll pending events of watch `id` (`GET /v1/watches/{id}`).

#### `OliviaDbClient.changeStream`

```ts
async changeStream(
    paths: string[],
    from: string,
    o: { signal?: AbortSignal; startedWaitMs?: number } = {},
  ): Promise<{
    start: string | null;
    startConfirmed: boolean;
    events: AsyncGenerator<{ id: string; event: string; data: Json }>;
    close: () => Promise<void>;
  }>
```

The change stream under `paths` as server-sent events (`GET /v1/changes`,
`Accept: text/event-stream`), opened now: it resolves when the server has fixed the stream's
start (the `started` event, spec native-protocol.md 4), so a write made after it resolves is
on the stream. `start` is the position the stream starts after. A server older than 0.6 sends
no such event and nothing at all until the first change: after `startedWaitMs` (default 3000)
the stream is returned with `start` null and `startConfirmed` false, and a write made right
after may fall before the start. `events` yields the records (kind `change`, `id` the
position); stop with `close()`, the signal, or by leaving a `for await`. A change stream never
ends by itself: a connection that is lost, or closed by anything else, throws a retryable
`UnavailableError`; open the stream again after the last position.

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";

const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey: "dev-key" });
const stream = await client.changeStream(["Shelf/*"], "now");
console.log(stream.start, stream.startConfirmed);
for await (const ev of stream.events) {
  console.log(ev.id, ev.data);
  break;
}
await stream.close();
client.close();
```

#### `OliviaDbClient.events`

```ts
async *events(id: string, o: { lastEventId?: string; signal?: AbortSignal } = {}): AsyncGenerator<WatchEvent>
```

Server-sent events of a watch; stop with the signal or by breaking the loop.

### `OliviaDbError`

```ts
class OliviaDbError extends Error
```

Base error for RFC 9457 problem responses and client transport failures.

#### `OliviaDbError.name`

```ts
override readonly name: string
```

Standard error name for this error class.

#### `OliviaDbError.status`

```ts
readonly status: number
```

HTTP status code, or `0` for client-side transport and protocol errors.

#### `OliviaDbError.type`

```ts
readonly type: string
```

RFC 9457 problem type URI or short error kind.

#### `OliviaDbError.detail`

```ts
readonly detail: string
```

Human-readable explanation of the failure.

#### `OliviaDbError.retryable`

```ts
readonly retryable: boolean
```

Whether sending the same request again is safe according to the server or transport.

#### `OliviaDbError.problem`

```ts
readonly problem: Json
```

Full parsed RFC 9457 problem object returned by the server or synthesized by the client.

#### `OliviaDbError.of`

```ts
static of(status: number, problem: Json, options?: { cause?: unknown }): OliviaDbError
```

The error of an answer, of the subclass its status and type say (what a caller handles
apart): `NotFoundError`, `ConflictError`, `PreconditionFailedError`, `ForbiddenError`,
`AuthenticationError` (401),
`InvalidRequestError`, `UnavailableError`, `OutcomeUnknownError`; else this class.

#### `OliviaDbError.refusesAsOf`

```ts
get refusesAsOf(): boolean
```

Whether this is the 403 of a read as of a version (or time) on a profile that does not say
`as_of allowed`: the read can be made again without `asOf` and sees the current data
(OliviaDB/oliviadb#252).

#### `OliviaDbError.index`

```ts
get index(): string | undefined
```

The index the problem names (a unique index that holds the key, an unknown index).

#### `OliviaDbError.existing`

```ts
get existing(): string | undefined
```

The node that already holds the key (a conflict on insert).

#### `OliviaDbError.grant`

```ts
get grant(): string | undefined
```

The grant that refused the request (403).

#### `OliviaDbError.limit`

```ts
get limit(): number | undefined
```

The limit that was exceeded (a listing above the grant's `limit`).

#### `OliviaDbError.field`

```ts
get field(): string | undefined
```

The field a validation failure is about.

#### `OliviaDbError.target`

```ts
get target(): string | undefined
```

The target a reference points to that does not exist, or that blocks a delete.

#### `OliviaDbError.opIndex`

```ts
get opIndex(): number | undefined
```

Where the refusal came from: the place of the operation in the transaction's `ops` (a single
write is operation 0), `undefined` when the problem does not name one. Not the member `op` of
a failed `check`, which is the comparison (spec `native-protocol.md` 4.11).

#### `OliviaDbError.reason`

```ts
get reason(): string | undefined
```

Why, in the server's stable word (`node-missing`, `exists`, `unique-index`, `referenced`,
`changed`, `alias`, ...); a word this client does not know is returned as it is. Branch on the
type and this, never on `detail`.

#### `OliviaDbError.path`

```ts
get path(): string | undefined
```

The node the problem is about (a missing node, a node that exists, the node a condition or version guard refused).

#### `OliviaDbError.conditionName`

```ts
get conditionName(): string | undefined
```

The name the caller gave the condition that failed (`ConditionFailedError`).

#### `OliviaDbError.phase`

```ts
get phase(): string | undefined
```

`where` or `after`: which condition list of the operation failed.

### `otelTraceparent`

```ts
function otelTraceparent(api: {
  context: { active(): unknown };
  propagation: { inject(context: never, carrier: Record<string, string>): void };
}): () => string | undefined
```

A `traceparent` source for the current OpenTelemetry context (OliviaDB/oliviadb#111), given the
`@opentelemetry/api` module: `traceparent: otelTraceparent(await import("@opentelemetry/api"))`.
The configured propagator writes the active context (W3C Trace Context by default), so the
server's spans are children of the caller's current span; no header when there is no valid span.

### `Outcome`

```ts
interface Outcome {
    readonly txn_id: string;
    readonly state: "committed" | "refused" | "never";
    readonly results?: Json[];
    readonly version?: string;
    readonly replayed?: boolean;
    readonly results_omitted?: boolean;
    readonly problem?: Json;
}
```

The answer of `outcome(txnId)`.

### `OutcomeUnknownError`

```ts
class OutcomeUnknownError extends OliviaDbError
```

504, or a write that was sent and whose answer did not come (timeout, connection lost): it may
or may not have been applied. Read before sending it again.

#### `OutcomeUnknownError.name`

```ts
override readonly name: string
```

Standard error name (`"OutcomeUnknownError"`).

#### `OutcomeUnknownError.txnId`

```ts
get txnId(): string | undefined
```

The write's transaction handle (capability `txn.id`): `outcome(txnId)` says what became of it.

#### `OutcomeUnknownError.version`

```ts
get version(): bigint | undefined
```

The version the write is in on the node that answered, when the server said.

### `pathTemplate`

```ts
function pathTemplate(path: string): string
```

A request path without its keys (OliviaDB/oliviadb#111): in an aggregate path
(`/v1/aggregates/Customer/C1/Account/A2`, or a native request's `/Customer/C1`) the type names
stay and each key becomes `{key}`; of any other route the first two segments stay and the rest is
`{...}`. The query string is dropped.

### `PositionExpired`

```ts
class PositionExpired extends GoneError
```

410 `position-expired`: the changes after a stream's position are no longer kept (spec
sdk-dsl.md 8). Read the data again and open a new stream; it is never retried.

#### `PositionExpired.name`

```ts
override readonly name: string
```

Standard error name (`"PositionExpired"`).

#### `PositionExpired.position`

```ts
get position(): string | undefined
```

The position that was refused.

#### `PositionExpired.oldestPosition`

```ts
get oldestPosition(): string | undefined
```

The oldest position the server accepts; undefined from a server older than 0.7.

### `PreconditionFailedError`

```ts
class PreconditionFailedError extends OliviaDbError
```

412: the node changed since the version the write named (`expected_version`).

#### `PreconditionFailedError.name`

```ts
override readonly name: string
```

Standard error name (`"PreconditionFailedError"`).

### `RateLimitedError`

```ts
class RateLimitedError extends UnavailableError
```

429: too many requests; not applied.

#### `RateLimitedError.name`

```ts
override readonly name: string
```

Standard error name (`"RateLimitedError"`).

### `RecallArgs`

```ts
interface RecallArgs {
    query: string;
    budget?: number;
    thread?: string;
    thread_only?: boolean;
    valid_at?: U64;
    known_at?: U64;
    min_ts?: U64;
    already?: string[];
}
```

Arguments for {@link OliviaDbClient.recall}.

### `RecallItem`

```ts
interface RecallItem {
    ref: string;
    kind: string;
    tokens: number;
}
```

One recalled episode, fact, or digest entry inside {@link RecallResult.items}.

### `RecallResult`

```ts
interface RecallResult {
    text: string;
    pack: string;
    tokens: number;
    prefix_hash?: string;
    items: RecallItem[];
}
```

Response returned by {@link OliviaDbClient.recall}.

### `ReconnectEvent`

```ts
interface ReconnectEvent {
    failures: number;
    error?: OliviaDbError;
}
```

A native connection made again, or an attempt to that failed (OliviaDB/oliviadb#111).

### `ReconnectHook`

```ts
type ReconnectHook = ((e: ReconnectEvent) => void) | readonly ((e: ReconnectEvent) => void)[];
```

One hook, or several, notified on each native reconnect attempt.

### `ReferencedError`

```ts
class ReferencedError extends ConflictError
```

409 `referenced`: a `restrict` rule keeps the node (`target`, `field`).

#### `ReferencedError.name`

```ts
override readonly name: string
```

Standard error name (`"ReferencedError"`).

### `RememberArgs`

```ts
interface RememberArgs {
    thread: string;
    text: string;
    step_id: string;
    entities?: string[];
    facts?: Fact[];
    durability?: "durable" | "session";
    visibility?: "private" | "tenant";
}
```

Arguments for {@link OliviaDbClient.remember}.

### `RequestEvent`

```ts
interface RequestEvent {
    protocol: "http" | "native";
    method: string;
    path: string;
    status: number;
    durationMs: number;
    traceparent?: string;
    error?: OliviaDbError;
    pathTemplate?: string;
    outcomeUnknown?: boolean;
}
```

What a request did, given to the `onRequest` hook of a client when the call ends
(OliviaDB/oliviadb#111). `status` is the HTTP status of the answer (200 for a native answer that
carried rows), `error` the {@link OliviaDbError} it ended with, if any (`status` is then the
error's; 0 when the error has none). `traceparent` is the W3C Trace Context header the request
carried, the one the server's own spans are children of.

### `RequestHook`

```ts
type RequestHook = ((e: RequestEvent) => void) | readonly ((e: RequestEvent) => void)[];
```

One hook, or several: each hears every request in order (OliviaDB/oliviadb#111).

### `RequestOptions`

```ts
interface RequestOptions {
    signal?: AbortSignal;
    timeoutMs?: number;
}
```

Per-request limits (`Db.with`, and the `o` argument of `request`): the caller's `signal` ends the
wait (a read throws the signal's reason; a write that was already sent is an
{@link OutcomeUnknownError}: it may have been applied) and `timeoutMs` replaces the client's
timeout for the request (0: none).

### `RETRY_FOR_MS`

```ts
const RETRY_FOR_MS: 15000
```

The default of `retryForMs`: longer than a failover takes (5.7 s measured).

### `RetryEvent`

```ts
interface RetryEvent {
    protocol: "http" | "native";
    method: string;
    path: string;
    attempt: number;
    error: OliviaDbError;
    waitMs: number;
    pathTemplate: string;
}
```

A request that was not done and is sent again (OliviaDB/oliviadb#111): a node that answered
`retryable: true`, a node that could not be reached, a read that got no answer. A write that was
sent and got no answer is not retried: it ends as {@link OutcomeUnknownError}, no event.

### `RetryHook`

```ts
type RetryHook = ((e: RetryEvent) => void) | readonly ((e: RetryEvent) => void)[];
```

One hook, or several, notified on each retry before waiting.

### `StaleRecordError`

```ts
class StaleRecordError extends PreconditionFailedError
```

412 `changed`: the node changed since the version the request guarded (`path`).

#### `StaleRecordError.name`

```ts
override readonly name: string
```

Standard error name (`"StaleRecordError"`).

### `StateItem`

```ts
interface StateItem {
    namespace: string[];
    key: string;
    value: unknown;
    revision?: number;
    version: number;
    created_ms: number;
    updated_ms: number;
    expires_ms?: number;
    visibility: "private" | "tenant";
    score?: number;
}
```

One document stored in agent state (`/v1/state/*`).

### `StatePage`

```ts
interface StatePage<T> {
    items: T[];
    next: string | null;
}
```

One page of a state listing: `next` is the cursor of the following page, `null` on the last.

### `TokenFunction`

```ts
type TokenFunction = () => string | Promise<string>;
```

A function that gives the current access token.

### `TooLargeError`

```ts
class TooLargeError extends OliviaDbError
```

413: the request is over a limit of the server (`limit`): split it.

#### `TooLargeError.name`

```ts
override readonly name: string
```

Standard error name (`"TooLargeError"`).

### `TraceparentSource`

```ts
type TraceparentSource = string | (() => string | undefined);
```

A `traceparent` string, or a function asked for each request (`undefined`: none).

### `txnRoute`

```ts
function txnRoute(paths: readonly (string | { readonly path: unknown })[]): string
```

`/TYPE/KEY` of the first path whose first two segments are written literally (not empty, no `+`,
`$` or `*`) and give at most 2048 bytes; empty when there is none.

### `u64`

```ts
function u64(v: U64): bigint
```

A U64 from a result as a bigint (exact).

### `U64`

```ts
type U64 = number | string | bigint;
```

A transaction time, fact id or cursor. The server sends values above 2^53 - 1 as decimal
strings (a JavaScript number would round them); pass them back as received, as a
string or a bigint (sent as a string), never through Number().

### `UnavailableError`

```ts
class UnavailableError extends OliviaDbError
```

429 or 503, or a request that never left (no connection): not done, sending it again is safe.

#### `UnavailableError.name`

```ts
override readonly name: string
```

Standard error name (`"UnavailableError"`).

### `UniqueViolationError`

```ts
class UniqueViolationError extends ConflictError
```

409 `unique-index`: another node holds the key of a unique index (`index`, `existing`).

#### `UniqueViolationError.name`

```ts
override readonly name: string
```

Standard error name (`"UniqueViolationError"`).

### `Version`

```ts
type Version = bigint | string | {
    readonly isOliviaDbVersion: true;
    toString(): string;
};
```

A version (a hybrid logical clock value, about 1.2e17): a `bigint`, or its decimal text. Never a
`number`: every version is above 2^53 - 1 and a number would round it, so `Number(etag)` and
`Date.now()` are refused by the type and, for a caller without types, by {@link asVersion}
(OliviaDB/oliviadb#349). The `Version` of the version 2 types (`v2.ts`) is taken as it is
(OliviaDB/oliviadb#262).

### `WatchEvent`

```ts
interface WatchEvent {
    id: string;
    data: Json;
}
```

One server-sent event delivered by {@link OliviaDbClient.events}.

## `@olivia-db/client/model`

### `Address`

```ts
class Address<T extends object = object>
```

The chain of types and keys from the root: `db.ref(Customer, "C1").child(Order, "o-1")`.

#### `Address.path`

```ts
readonly path: string
```

Canonical slash-separated path string for this node address.

#### `Address.keyText`

```ts
keyText(): string
```

The keys alone, level by level, as a stored reference holds them.

#### `Address.child`

```ts
child<C extends object>(cls: Class<C>, key: unknown): Address<C>
```

Address of a child node of class `cls` with `key` under this parent. Throws `TypeError` on invalid child or key parts.

#### `Address.equals`

```ts
equals(other: unknown): boolean
```

Return `true` when `other` is an {@link Address} pointing to the same path.

#### `Address.toString`

```ts
toString(): string
```

Return the canonical slash-separated path string.

### `AlreadyCommitted`

```ts
class AlreadyCommitted extends Error
```

`runTxn` under a key whose result is stored: `work` was not run. After a restart this is the success
path, and `result` says what was committed.

#### `AlreadyCommitted.name`

```ts
override readonly name: string
```

Standard error name (`"AlreadyCommitted"`).

#### `AlreadyCommitted.key`

```ts
readonly key: string
```

Idempotency key whose stored commit result was found.

#### `AlreadyCommitted.result`

```ts
readonly result: TxnResult
```

Stored commit version and receipts returned by the server for {@link key}.

### `ChildHandle`

```ts
class ChildHandle<C>
```

Child collection proxy passed to `fetch` lambdas (`(c) => [c.orders]`) in {@link Repository.get} and {@link Tx.get}.

### `Children`

```ts
class Children<T>
```

The children of one type that a fetch gave. Iterating one that was not fetched throws `NotLoaded`;
one that the fetch cut goes on with pages at the same version.

### `Class`

```ts
type Class<T extends object = object> = abstract new (...args: never[]) => T;
```

A class of a schema.

### `ConcurrentUpdate`

```ts
class ConcurrentUpdate extends StaleRecordError
```

A node under a guard of `save`, `update`, `delete` or a read changed.

#### `ConcurrentUpdate.name`

```ts
override readonly name: string
```

Standard error name (`"ConcurrentUpdate"`).

### `Cond`

```ts
class Cond
```

A condition on a node's fields: `c.balance.ge(total)`, joined with `and`, `or`, `not`.

#### `Cond.and`

```ts
and(other: Cond): Cond
```

Combine this condition with `other` using logical AND.

#### `Cond.or`

```ts
or(other: Cond): Cond
```

Combine this condition with `other` using logical OR.

#### `Cond.not`

```ts
not(): Cond
```

Negate this condition using logical NOT.

### `Cursor`

```ts
class Cursor
```

Where a listing goes on: opaque text, to be stored and given back to `after`.

#### `Cursor.text`

```ts
readonly text: string
```

Opaque hex-encoded cursor token carrying listing identity, order, snapshot version, and key.

#### `Cursor.toString`

```ts
toString(): string
```

Return the opaque cursor text string.

### `Decimal`

```ts
class Decimal
```

An exact decimal: `unscaled` times ten to the power of minus `scale`. A `number` is never accepted.

Example:

```ts
import { Decimal } from "@olivia-db/client/v2";
const price = Decimal.parse("19.95").add(Decimal.fromInt(2));
console.log(price.toString());
```

#### `Decimal.parse`

```ts
static parse(text: string): Decimal
```

`[-]digits[.digits]`; the length is checked before any conversion. `-0.00` is zero.

#### `Decimal.fromInt`

```ts
static fromInt(v: number | bigint): Decimal
```

Create an exact decimal from a safe JS integer or `bigint` with scale 0. Throws `RangeError` if `v` is not a safe integer.

#### `Decimal.fromDigits`

```ts
static fromDigits(negative: boolean, magnitude: string, scale: number): Decimal
```

Create an exact decimal from sign, unsigned digit string, and fractional `scale`. Throws {@link DecodeError} on invalid digits or overflow.

#### `Decimal.scale`

```ts
get scale(): number
```

Number of fractional decimal places.

#### `Decimal.isZero`

```ts
isZero(): boolean
```

Return `true` when this decimal equals zero (regardless of scale).

#### `Decimal.compare`

```ts
compare(o: Decimal): -1 | 0 | 1
```

Numeric order: `1.0` and `1.00` compare equal.

#### `Decimal.eq`

```ts
eq(o: Decimal): boolean
```

Return `true` when `o` has the same numeric value (ignoring scale).

#### `Decimal.add`

```ts
add(o: Decimal): Decimal
```

Add `o` with exact decimal arithmetic; throws {@link DecodeError} on digit overflow.

#### `Decimal.sub`

```ts
sub(o: Decimal): Decimal
```

Subtract `o` with exact decimal arithmetic; throws {@link DecodeError} on digit overflow.

#### `Decimal.neg`

```ts
neg(): Decimal
```

Negate this decimal, keeping zero unsigned.

#### `Decimal.mul`

```ts
mul(o: Decimal): Decimal
```

The product; the scales add.

#### `Decimal.rescale`

```ts
rescale(scale: number, mode: RoundingMode): Decimal
```

The same value at `scale`. Raising it is exact. Lowering it needs a mode: `exact` refuses to
drop a non-zero digit, the others round as their names say (no mode is chosen for the caller).

#### `Decimal.hashKey`

```ts
hashKey(): string
```

A string equal for equal values, whatever the scale (`1.0` and `1.00`): the key of a map or set.

#### `Decimal.toString`

```ts
toString(): string
```

The text with its own scale kept.

#### `Decimal.toJSON`

```ts
toJSON(): string
```

Serialize as exact decimal text for `JSON.stringify`.

### `DeclaredHandle`

```ts
class DeclaredHandle
```

A declared condition, named like a field: `c.funds`.

### `DuplicateWrite`

```ts
class DuplicateWrite extends Error
```

A second `save` or `update` of one node in one run.

#### `DuplicateWrite.name`

```ts
override readonly name: string
```

Standard error name (`"DuplicateWrite"`).

### `entity`

```ts
function entity<const N extends Node<never> | Node>(node: N): EntityClass<N>
```

The base of a class of `node`. The constructor only takes the application's values: an object the
SDK reads is built from the class's prototype, with no constructor run.

### `EntityClass`

```ts
interface EntityClass<N> {
    new (values?: Values<N>): Instance<N>;
    readonly node: N;
}
```

A class bound to a node: `class Customer extends entity(customerNode) {}`.

### `EntityDb`

```ts
class EntityDb
```

Reads and writes the application's own classes bound to an OliviaDB {@link Schema}.

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";
import { EntityDb } from "@olivia-db/client/model";
import { schema } from "@olivia-db/client/schema";
const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey: "dev-key" });
const s = schema("app", 1, { aggregates: [] });
const db = await EntityDb.open(client, s, []);
console.log(db);
```

#### `EntityDb.open`

```ts
static async open(client: ModelClient, schema: Schema, classes: readonly Class[]): Promise<EntityDb>
```

Checks the classes against the deployed schema, the server's capabilities and what the key's
profile reads and writes: a class with a field that the profile neither reads nor writes, or
one that cannot hold the mask the profile shows, is a `SchemaError`.

#### `EntityDb.repository`

```ts
repository<T extends object>(cls: Class<T>): Repository<T>
```

Return a typed {@link Repository} for reading, writing, and listing instances of `cls`.

#### `EntityDb.ref`

```ts
ref<T extends object>(cls: Class<T>, key: unknown): Address<T>
```

Build a root {@link Address} for entity class `cls` and key value(s) `key`. Throws `TypeError` for child classes.

#### `EntityDb.changeCase`

```ts
async changeCase<T extends object>(loaded: object, next: T): Promise<Receipt<T>>
```

Changes the case of a stored node; `loaded` is stale afterwards, `next` is the node.

#### `EntityDb.insert`

```ts
async insert<T extends object>(obj: T): Promise<Receipt<T>>
```

Insert a new root aggregate `obj` and begin tracking it. Throws on 409 duplicate key.

#### `EntityDb.insertUnder`

```ts
async insertUnder<T extends object>(parent: Address | object, obj: T): Promise<Receipt<T>>
```

Insert a new child `obj` under `parent` (an {@link Address}, {@link Ref}, or tracked entity).

#### `EntityDb.save`

```ts
save<T extends object>(obj: T): Promise<Receipt<T>>
```

Persist modified fields of tracked `obj`, guarded by its loaded version. Throws {@link ConcurrentUpdate} on conflict.

#### `EntityDb.update`

```ts
update<T extends object>(before: T, after: T): Promise<Receipt<T>>
```

Persist the diff from tracked `before` to `after`, guarded by `before`'s version.

#### `EntityDb.saveByField`

```ts
saveByField<T extends object>(obj: T): Promise<Receipt<T>>
```

Persist modified fields of tracked `obj`, guarding only the changed fields instead of the whole version.

#### `EntityDb.updateByField`

```ts
updateByField<T extends object>(before: T, after: T): Promise<Receipt<T>>
```

Persist the diff from tracked `before` to `after`, guarding only the changed fields.

#### `EntityDb.delete`

```ts
async delete<T extends object>(target: Address<T> | T): Promise<Receipt<T>>
```

Delete a node by {@link Address} (unconditional) or tracked entity (guarded by its loaded version).

#### `EntityDb.transaction`

```ts
transaction<R>(work: (tx: Tx) => Promise<R> | R, o: { key?: string } = {}): Promise<R>
```

Runs `work` once and commits it.

#### `EntityDb.runTxn`

```ts
async runTxn<R>(work: (tx: Tx) => Promise<R> | R, o: TxnOptions = {}): Promise<R>
```

Runs `work(tx)` and commits it, again when a node it read changed. `work` may run more than once:
mail and payments that must happen once go after the commit. With a `key` of the application,
`AlreadyCommitted` says the transaction of this key is done.

#### `EntityDb.txnResult`

```ts
async txnResult(key: string): Promise<TxnResult | undefined>
```

The stored result of the write under this idempotency key; `undefined` when the server keeps none
(never committed, or older than the profile keeps).

### `FieldHandle`

```ts
class FieldHandle<V>
```

Typed field proxy passed to condition lambdas (`where`, `check`) in {@link EntityDb} and {@link Tx}.

#### `FieldHandle.eq`

```ts
eq(other: V): Cond
```

Field equals `other`.

#### `FieldHandle.ne`

```ts
ne(other: V): Cond
```

Field does not equal `other`.

#### `FieldHandle.gt`

```ts
gt(other: V): Cond
```

Field is strictly greater than `other`.

#### `FieldHandle.ge`

```ts
ge(other: V): Cond
```

Field is greater than or equal to `other`.

#### `FieldHandle.lt`

```ts
lt(other: V): Cond
```

Field is strictly less than `other`.

#### `FieldHandle.le`

```ts
le(other: V): Cond
```

Field is less than or equal to `other`.

#### `FieldHandle.isAbsent`

```ts
isAbsent(): Cond
```

Optional field has no stored value.

### `Fields`

```ts
type Fields<T> = {
    readonly [K in keyof T as K extends symbol ? never : K]-?: T[K] extends Children<infer C> ? ChildHandle<C> : FieldHandle<NonNullable<T[K]>>;
} & {
    readonly [K in ConditionNames<T>]: DeclaredHandle;
};
```

What a field lambda gets: typed handles of the fields, collections and declared conditions.

### `GetOptions`

```ts
interface GetOptions<T> {
    fetch?: (c: Fields<T>) => readonly unknown[];
}
```

Options for {@link Repository.get} and {@link Tx.get}.

### `Instance`

```ts
type Instance<N> = N extends Node<infer O> ? KeyValues<O> & FieldValues<O> & ChildValues<O> & VersionValue<O> & Discriminator<O> & {
    readonly [CONDITION_NAMES]?: NamesOfConditions<O>;
} : never;
```

The object of a node's class.

### `Instant`

```ts
class Instant
```

An instant in UTC (`timestamp`): microseconds since 1970-01-01T00:00:00Z.

Example:

```ts
import { Instant } from "@olivia-db/client/dsl";
const ts = Instant.parse("2026-12-26T10:00:00Z");
console.log(ts.toString());
```

#### `Instant.micros`

```ts
readonly micros: bigint
```

Microseconds since `1970-01-01T00:00:00Z`.

#### `Instant.now`

```ts
static now(): Instant
```

The current instant (system clock), at millisecond precision from `Date.now()`.

#### `Instant.fromDate`

```ts
static fromDate(d: Date): Instant
```

From a JavaScript `Date` (millisecond precision); an invalid `Date` throws `RangeError`.

#### `Instant.parse`

```ts
static parse(s: string): Instant
```

`YYYY-MM-DDTHH:MM:SS[.f+]Z` (digits past the sixth are cut off), the form the network API shows (it writes six digits), or an
RFC 3339 offset in place of `Z` (`2026-12-16T10:00:00+02:00`): the instant is normalised to
UTC (OliviaDB/oliviadb#341). Offsets run from `-23:59` to `+23:59`. `t` and `z` in lower case are
accepted as RFC 3339 section 5.6 allows; `toString` always writes the upper-case form.

#### `Instant.equals`

```ts
equals(o: Instant): boolean
```

Return `true` when `o` represents the exact same UTC microsecond instant.

#### `Instant.toString`

```ts
toString(): string
```

Format as canonical UTC RFC 3339 timestamp with 6 fractional digits (`YYYY-MM-DDTHH:MM:SS.ffffffZ`).

#### `Instant.toJSON`

```ts
toJSON(): string
```

Serialize as canonical UTC RFC 3339 text for `JSON.stringify`.

### `InvalidCursorError`

```ts
class InvalidCursorError extends DecodeError
```

A page cursor that is not one, or is of another listing: an invalid request (status 400). It is
a `DecodeError`, so a handler of that keeps working.

#### `InvalidCursorError.name`

```ts
override readonly name: string
```

Standard error name (`"InvalidCursorError"`).

#### `InvalidCursorError.status`

```ts
override readonly status: number
```

400: the request that carried the cursor is at fault.

#### `InvalidCursorError.type`

```ts
override readonly type: string
```

`"invalid-request"`.

### `Listing`

```ts
class Listing<T extends object> implements AsyncIterable<T>
```

Entities of one type, read page by page as they are iterated. The options are those of an
`sdk-dsl.md` 3.2 listing; each returns a new listing.

Example:

```ts
import type { EntityDb, Repository } from "@olivia-db/client/model";

class Shelf {
  id = "";
  label = "";
}
async function pageShelves(db: EntityDb, repo: Repository<Shelf>): Promise<void> {
  const first = await repo.list().from("A").to("Z").descending().limit(25).page();
  console.log(first.items.length, first.hasMore, first.cursor?.text);
  if (first.cursor) {
    const second = await repo.list().after(first.cursor).limit(25).page();
    console.log(second.items.length);
  }
  for await (const shelf of repo.list().limit(50)) {
    console.log(shelf.id, db.ref(Shelf, shelf.id).path);
  }
}
```

#### `Listing.from`

```ts
from(key: unknown): Listing<T>
```

Starts at this key, or these leading parts of it (inclusive): the lower end, in either order.

#### `Listing.to`

```ts
to(key: unknown): Listing<T>
```

Ends at this key, or these leading parts of it (inclusive).

#### `Listing.after`

```ts
after(cursor: Cursor): Listing<T>
```

Goes on behind a page's `cursor`.

#### `Listing.limit`

```ts
limit(n: number): Listing<T>
```

The most items of one page.

#### `Listing.descending`

```ts
descending(): Listing<T>
```

Reverse key order.

#### `Listing.where`

```ts
where(condition: (c: Fields<T>) => Cond): Listing<T>
```

Only the entities the condition on fields holds for.

#### `Listing.asOf`

```ts
asOf(at: Version | Date | Instant): Listing<T>
```

The state at a version or a moment (the profile must say `as_of allowed`).

#### `Listing.snapshot`

```ts
snapshot(snapshot: "required" | "any"): Listing<T>
```

`"required"`: all pages from one state, or the server's refusal. `"any"`, the default: a profile
without `as_of allowed` is read over the data as they change.

#### `Listing.page`

```ts
async page(): Promise<Page<T>>
```

One page.

### `ModelClient`

```ts
interface ModelClient {
    requestText(method: string, path: string, body?: object, headers?: Record<string, string>, resend?: boolean): Promise<string>;
}
```

What the model needs of a client: `OliviaDbClient`.

### `NotLoaded`

```ts
class NotLoaded extends Error
```

A declared field or collection that the read did not give was used, or a receipt of a transaction
was read before the commit.

Example:

```ts
import { NotLoaded, StaleEntity, ConcurrentUpdate, OutcomeUnknown } from "@olivia-db/client/model";

function handleModelError(err: unknown): string {
  if (err instanceof NotLoaded) return "fetch the missing collection first";
  if (err instanceof StaleEntity) return "re-read before saving";
  if (err instanceof ConcurrentUpdate) return "retry transaction";
  if (err instanceof OutcomeUnknown) return `check txnResult(${err.key ?? "none"})`;
  throw err;
}
```

#### `NotLoaded.name`

```ts
override readonly name: string
```

Standard error name (`"NotLoaded"`).

### `OtherCase`

```ts
class OtherCase extends Error
```

A read through the repository of one case found a node of another (1.5).

#### `OtherCase.path`

```ts
readonly path: string
```

Canonical path of the node that matched a different variant case.

#### `OtherCase.member`

```ts
readonly member: string
```

Actual discriminator member name stored on the node.

### `Outcome`

```ts
type Outcome = "inserted" | "updated" | "deleted" | "checked" | "read" | "moved" | "copied" | (string & {});
```

Open: a newer server's value keeps its text.

### `OutcomeUnknown`

```ts
class OutcomeUnknown extends OutcomeUnknownError
```

No answer came, also not to the same request under the same key: `db.txnResult(key)` says what
happened.

#### `OutcomeUnknown.name`

```ts
override readonly name: string
```

Standard error name (`"OutcomeUnknown"`).

#### `OutcomeUnknown.key`

```ts
readonly key: string | undefined
```

Idempotency key supplied for the ambiguous transaction, or `undefined` if unkeyed.

### `Page`

```ts
class Page<T>
```

One page of a listing.

#### `Page.items`

```ts
readonly items: T[]
```

Decoded entities returned in this page.

#### `Page.cursor`

```ts
readonly cursor: Cursor | undefined
```

Where the listing goes on (`after`); absent after the last page.

#### `Page.oneState`

```ts
readonly oneState: boolean
```

Whether everything this listing read up to and including this page came from one state.

#### `Page.version`

```ts
readonly version: Version
```

Store version at which this page was read.

#### `Page.hasMore`

```ts
get hasMore(): boolean
```

`true` when another page may follow (`cursor !== undefined`).

### `PlainDate`

```ts
class PlainDate
```

A calendar date (`date`): days since 1970-01-01. Made with `PlainDate.of`, `parse` or
`fromEpochDays`; the constructor is private (it took raw days, so `new PlainDate(2026)` was
1975-07-20; OliviaDB/oliviadb#341).

Example:

```ts
import { PlainDate } from "@olivia-db/client/dsl";
const d = PlainDate.of(2026, 12, 26);
console.log(d.toString());
```

#### `PlainDate.days`

```ts
readonly days: number
```

Whole days since `1970-01-01`.

#### `PlainDate.fromEpochDays`

```ts
static fromEpochDays(days: number): PlainDate
```

A date from a count of days since 1970-01-01 (what `days` holds). Prefer `of` and `parse`.

#### `PlainDate.of`

```ts
static of(y: number, m: number, d: number): PlainDate
```

A checked date: an impossible one (`2026-02-31`, month 13) throws `RangeError`; it is never
rolled over to another date (OliviaDB/oliviadb#341). Years 0 to 9999.

#### `PlainDate.parse`

```ts
static parse(s: string): PlainDate
```

`YYYY-MM-DD`; a date the calendar does not have is a DecodeError.

#### `PlainDate.equals`

```ts
equals(o: PlainDate): boolean
```

Return `true` when `o` represents the same calendar date.

#### `PlainDate.toString`

```ts
toString(): string
```

Format as `YYYY-MM-DD`.

#### `PlainDate.toJSON`

```ts
toJSON(): string
```

Serialize as `YYYY-MM-DD` for `JSON.stringify`.

### `projection`

```ts
function projection<const N extends Node, const F extends string>(
  node: N,
  fields: readonly F[],
): EntityClass<N>
```

The base of a read only class that declares some fields of `node` (a projection).

### `ReadAfterWrite`

```ts
class ReadAfterWrite extends Error
```

A read after the first queued write of a transaction: first read, then write.

#### `ReadAfterWrite.name`

```ts
override readonly name: string
```

Standard error name (`"ReadAfterWrite"`).

### `Receipt`

```ts
class Receipt<T extends object = object>
```

What a write answers. A receipt of a write in a transaction is filled when it commits.

Example:

```ts
import type { Receipt } from "@olivia-db/client/model";

function inspectReceipt<T extends object>(r: Receipt<T>): void {
  console.log(r.address.path, r.outcome, r.replayed, r.version?.toString(), r.value);
}
```

#### `Receipt.address`

```ts
readonly address: Address<T>
```

Canonical address of the node created, updated, or deleted by this write.

#### `Receipt.version`

```ts
get version(): Version | undefined
```

Commit version assigned to this write, or `undefined` if unreported. Throws {@link NotLoaded} before commit.

#### `Receipt.outcome`

```ts
get outcome(): Outcome
```

Server outcome for this write (`inserted`, `updated`, `deleted`, ...). Throws {@link NotLoaded} before commit.

#### `Receipt.replayed`

```ts
get replayed(): boolean
```

`true` when the server replayed a previously committed idempotent write. Throws {@link NotLoaded} before commit.

#### `Receipt.value`

```ts
get value(): T | undefined
```

The node as the write left it, when the server returned it whole.

### `Ref`

```ts
class Ref<T = unknown>
```

A stored reference: compares by address and loads nothing by itself; `get(ref)` reads it.

#### `Ref.keys`

```ts
readonly keys: string
```

The keys, level by level.

#### `Ref.equals`

```ts
equals(other: unknown): boolean
```

Return `true` when `other` is a {@link Ref} pointing to the same target node type and keys.

### `Refusal`

```ts
interface Refusal {
    readonly kind: "not_found" | "already_exists" | "unique_index" | "condition" | "check";
    readonly address: Address<object> | undefined;
    readonly index: string | undefined;
    readonly condition: string | undefined;
    readonly cause: OliviaDbError;
}
```

What the application's exception is built from.

### `Repository`

```ts
class Repository<T extends object>
```

The reads of one class. The application's repository class holds or extends one.

Example:

```ts
import type { EntityDb } from "@olivia-db/client/model";

class Customer {
  id = "";
  email = "";
}
async function loadCustomer(db: EntityDb): Promise<void> {
  const repo = db.repository(Customer);
  const addr = db.ref(Customer, "C1");
  const maybe = await repo.find(addr);
  const one = await repo.get(addr);
  const many = await repo.getAll([addr]);
  console.log(maybe?.id, one.email, many.length);
}
```

#### `Repository.find`

```ts
async find(at: Address<T> | Ref<T>): Promise<T | undefined>
```

Read the node at `at`, returning `undefined` when absent.

#### `Repository.get`

```ts
async get(at: Address<T> | Ref<T>, o: GetOptions<T> = {}): Promise<T>
```

Read the node at `at` (optionally fetching child collections via `o.fetch`). Throws on 404.

#### `Repository.getAll`

```ts
async getAll(ats: readonly (Address<T> | Ref<T>)[]): Promise<T[]>
```

Batch-read all `ats` in order (100 paths per request). Throws on 404 if any node is absent.

#### `Repository.list`

```ts
list(parent?: Address | object): Listing<T>
```

Start a {@link Listing} of nodes of this type (pass `parent` for a child type, omit for a root).

#### `Repository.findBy`

```ts
async findBy(fields: Member<T> | readonly Member<T>[], values: unknown): Promise<T | undefined>
```

By a unique index, named by its fields in order, and all its values.

#### `Repository.listBy`

```ts
listBy(fields: Member<T> | readonly Member<T>[], values: unknown = []): Listing<T>
```

By an index that is not unique: equal values for all its parts, or for all but the last.

### `StaleEntity`

```ts
class StaleEntity extends Error
```

The object is stale, or this `EntityDb` never read or inserted it: read it again.

#### `StaleEntity.name`

```ts
override readonly name: string
```

Standard error name (`"StaleEntity"`).

### `Tx`

```ts
class Tx
```

One attempt of a transaction: first read, then write.

Example:

```ts
import type { EntityDb } from "@olivia-db/client/model";

class Account {
  id = "";
  balance = 0;
}
async function deposit(db: EntityDb, id: string, delta: number): Promise<void> {
  const addr = db.ref(Account, id);
  const res = await db.transaction(
    async (tx) => {
      const acc = await tx.get(addr);
      acc.balance += delta;
      return tx.save(acc);
    },
    { key: `deposit:${id}:${delta}` },
  );
  console.log(res.outcome, res.replayed, res.value?.balance);
}
```

#### `Tx.ref`

```ts
ref<T extends object>(cls: Class<T>, key: unknown): Address<T>
```

Build the {@link Address} of a root aggregate `cls` with `key`.

#### `Tx.find`

```ts
find<T extends object>(at: Address<T> | Ref<T>): Promise<T | undefined>
```

Read `at` inside the transaction and record a dependency (including absence); returns `undefined` if absent.

#### `Tx.get`

```ts
get<T extends object>(at: Address<T> | Ref<T>, o: GetOptions<T> = {}): Promise<T>
```

Read `at` inside the transaction (optionally with `o.fetch`) and record a dependency; throws on 404.

#### `Tx.getAll`

```ts
getAll<T extends object>(ats: readonly (Address<T> | Ref<T>)[]): Promise<T[]>
```

Batch-read all `ats` inside the transaction and record dependencies; throws on 404 if any is absent.

#### `Tx.peek`

```ts
peek<T extends object>(at: Address<T> | Ref<T>): Promise<T>
```

Reads at once, like `get`, and adds no dependency.

#### `Tx.list`

```ts
list<T extends object>(cls: Class<T>, parent: Address | object): Listing<T>
```

Start a guarded {@link Listing} of child type `cls` under `parent`, adding a subtree dependency.

#### `Tx.listUnguarded`

```ts
listUnguarded<T extends object>(cls: Class<T>): Listing<T>
```

Start an unguarded {@link Listing} of root aggregate `cls`.

#### `Tx.findByUnguarded`

```ts
findByUnguarded<T extends object>(
    cls: Class<T>,
    fields: Member<T> | readonly Member<T>[],
    values: unknown,
  ): Promise<T | undefined>
```

Look up one node by a unique index without adding an index-level dependency.

#### `Tx.listByUnguarded`

```ts
listByUnguarded<T extends object>(
    cls: Class<T>,
    fields: Member<T> | readonly Member<T>[],
    values: unknown = [],
  ): Listing<T>
```

Start an unguarded {@link Listing} over a non-unique secondary index.

#### `Tx.insert`

```ts
insert<T extends object>(obj: T): Receipt<T>
```

Queue an insert of root aggregate `obj` for commit.

#### `Tx.insertUnder`

```ts
insertUnder<T extends object>(parent: Address | object, obj: T): Receipt<T>
```

Queue an insert of child `obj` under `parent` for commit.

#### `Tx.changeCase`

```ts
changeCase<T extends object>(loaded: object, next: T): Receipt<T>
```

Queue a variant case change from tracked `loaded` to `next`.

#### `Tx.save`

```ts
save<T extends object>(obj: T): Receipt<T>
```

Queue modified fields of `obj` read by this attempt.

#### `Tx.update`

```ts
update<T extends object>(before: T, after: T): Receipt<T>
```

Queue the diff from `before` (read by this attempt) to `after`.

#### `Tx.saveByField`

```ts
saveByField<T extends object>(obj: T): Receipt<T>
```

Queue modified fields of `obj` guarded only on the changed fields.

#### `Tx.updateByField`

```ts
updateByField<T extends object>(before: T, after: T): Receipt<T>
```

Queue the diff from `before` to `after` guarded only on the changed fields.

#### `Tx.delete`

```ts
delete<T extends object>(target: Address<T> | T): Receipt<T>
```

Queue a delete of `target` (an {@link Address} or an entity read by this attempt).

#### `Tx.increment`

```ts
increment<T extends object>(target: Address<T> | T, field: (c: Fields<T>) => unknown, amount: unknown): Receipt<T>
```

Queue an atomic server-side addition of `amount` to numeric `field` on `target`.

#### `Tx.set`

```ts
set<T extends object>(target: Address<T> | T, field: (c: Fields<T>) => unknown, value: unknown): Receipt<T>
```

Queue an atomic server-side assignment of `field` to `value` (`null` clears an optional field).

#### `Tx.check`

```ts
check<T extends object>(
    target: Address<T> | T,
    condition: (c: Fields<T>) => Cond,
    o: { raises?: ExceptionClass } = {},
  ): void
```

Queue a server-side field condition check on `target`; throws `o.raises` or 412 on refusal.

#### `Tx.require`

```ts
require<T extends object>(target: Address<T> | T, condition: (c: Fields<T>) => DeclaredHandle): void
```

Queue a named schema condition declared with `condition()` on `target`.

### `TxnClosedError`

```ts
class TxnClosedError extends Error
```

Raised when a {@link Txn} method is called after `Db.txn` has already sealed and sent the transaction.

### `TxnOptions`

```ts
interface TxnOptions {
    key?: string;
    maxAttempts?: number;
}
```

Options for {@link EntityDb.transaction} and {@link EntityDb.runTxn}.

### `TxnResult`

```ts
interface TxnResult {
    readonly version: Version | undefined;
    readonly receipts: Receipt[];
}
```

The stored result of a write made under an idempotency key (5.5): one receipt for each stored write,
in order, each `replayed`. A transaction's `unchanged`, `check` and `read` have none.

### `unknownCase`

```ts
function unknownCase<B extends Class & { readonly node: Node }>(
  base: B,
): { new (values?: object): InstanceType<B>; readonly node: B["node"] }
```

The class a node is read as when its member has no case class (a newer schema): the common fields
and, in the discriminator, the member's name.

### `Values`

```ts
type Values<N> = N extends Node<infer O> ? Given<KeyValues<O> & FieldValues<O>> : never;
```

What `new Customer({...})` takes: the key and the fields, the optional ones at will.

### `variant`

```ts
function variant<B extends Class & { readonly node: Node }, const M extends Members<OptionsOf<B>>>(
  base: B,
  ...members: M[]
): {
  new (values?: CaseValuesGiven<OptionsOf<B>, M>): InstanceType<B> & CaseFields<OptionsOf<B>, M>;
  readonly node: B["node"];
}
```

The class of one or more members of `base`'s `variant on`:
`class Person extends variant(Party, "person") {}`. A class of several members holds which one it is in
the discriminator.

### `Version`

```ts
class Version
```

A commit's read snapshot: an unsigned 64-bit value, opaque, no default, read from the wire
losslessly. Canonical decimal text, strict equality, unsigned order.

Example:

```ts
import { Version } from "@olivia-db/client/v2";

const v1 = Version.parse("42");
const v2 = Version.fromJson("9007199254740993");
console.log(v1.compare(v2), v1.equals(v2), v2.toJSON());
```

#### `Version.isOliviaDbVersion`

```ts
readonly isOliviaDbVersion: true
```

Says to the version 1 client that this is a version (it is passed as it is).

#### `Version.parse`

```ts
static parse(text: string): Version
```

Canonical unsigned decimal text: digits only, no leading zero (except `0`), at most 2^64 - 1.

#### `Version.fromJson`

```ts
static fromJson(v: unknown): Version
```

A version of a parsed JSON answer: a string is parsed as text; a `bigint` (what `parseJson`
makes of an integer token beyond 2^53) is range-checked; a number is accepted only when it is
a safe integer below 2^53 (2^53 itself is rejected: `9007199254740993` parses to
`9007199254740992`, and a rounded-up observation could weaken a guard).

#### `Version.member`

```ts
static member(obj: unknown, name: string): Version
```

The version member `name` of a parsed object; a missing one is an error, never 0.

#### `Version.equals`

```ts
equals(o: Version): boolean
```

Return `true` when `o` represents the exact same unsigned 64-bit version.

#### `Version.compare`

```ts
compare(o: Version): -1 | 0 | 1
```

Unsigned order: negative, zero or positive.

#### `Version.toString`

```ts
toString(): string
```

Return the decimal string representation of this version.

#### `Version.toJSON`

```ts
toJSON(): string
```

Serialize this version as a decimal string to avoid IEEE 754 precision loss.

## `@olivia-db/client/v2`

### `Attempt`

```ts
class Attempt
```

Permission to send once. Only the controller makes one; a transport takes it before any I/O.

#### `Attempt.number`

```ts
readonly number: number
```

One-based sequence number of this send attempt.

### `AttemptFailed`

```ts
class AttemptFailed<E> extends Error
```

What a transport throws when an attempt fails: the failure and what it means for a retry.

#### `AttemptFailed.failure`

```ts
readonly failure: AttemptFailure<E>
```

Classified failure outcome reported by the transport for this attempt.

### `AttemptFailure`

```ts
type AttemptFailure<E> = {
    kind: "unsent";
    error: E;
} | {
    kind: "refused";
    error: E;
    retryAfterMs?: number;
} | {
    kind: "lost";
    error: E;
} | {
    kind: "failed";
    error: E;
};
```

What one attempt came to, as the transport knows it.

### `BatchAnswer`

```ts
interface BatchAnswer<T> {
    readonly items: readonly BatchItem<T>[];
    readonly version: Version;
}
```

The answer of `Db2.getMany`: one item per path, in the order asked, read at one version.

### `BatchItem`

```ts
interface BatchItem<T> {
    readonly path: string;
    readonly value: T | undefined;
    readonly error: OliviaDbError | undefined;
}
```

One path of `Db2.getMany`: the node, or this path's own refusal (403 not granted, 404 not there).

### `Bound`

```ts
class Bound
```

A value `Txn2.updateAs` bound to a name; `valueIn` reads it from the answer.

#### `Bound.name`

```ts
readonly name: string
```

Variable name bound by `Txn2.updateAs` for later operations in the same transaction.

#### `Bound.op`

```ts
readonly op: number
```

Zero-based index of the `updateAs` operation in the transaction.

#### `Bound.field`

```ts
readonly field: string
```

Wire field name whose updated value was bound.

#### `Bound.valueIn`

```ts
valueIn(w: Written2): unknown
```

The new value of the field, as the server sent it.

### `CallKind`

```ts
type CallKind = "read" | "write";
```

Whether a retryable call is a `"read"` or a `"write"` (lost writes are never retried).

### `CanDelete`

```ts
interface CanDelete {
    readonly [canDelete]: true;
}
```

A key of a node type the code may delete, with what is under the node.

### `CanInsert`

```ts
interface CanInsert {
    readonly [canInsert]: true;
}
```

A key (or key type) of a node type the code may insert.

### `CanPut`

```ts
interface CanPut {
    readonly [canPut]: true;
}
```

A key of a node type the code may `put`: insert it and update every field a new node sets.

### `CanUpdate`

```ts
interface CanUpdate {
    readonly [canUpdate]: true;
}
```

A key of a node type the code may update.

### `CanWatch`

```ts
interface CanWatch<C> {
    readonly [WATCH]: C;
    readonly path: Path;
    watchTypes(): WatchTypes;
}
```

A path whose changes the profile lets watch; `C` is the union of its changes' nodes
(`{ type, node }`: the watched type and the types under it).

### `Change`

```ts
type Change<T> = {
    kind: "keep";
} | {
    kind: "set";
    value: T;
} | {
    kind: "clear";
};
const Change: { keep: { readonly kind: "keep"; }; clear: { readonly kind: "clear"; }; set: <T>(value: T) => Change<T>; }
```

A cell of a patch: leave the field, set it, or clear it (an optional field only).

Constructors for {@link Change} patch cells (`keep`, `clear`, `set`).

### `Clock`

```ts
interface Clock {
    now(): number;
    sleep(ms: number): Promise<void>;
}
```

Monotonic clock and sleep abstraction for {@link runRetry}.

### `Cmp`

```ts
interface Cmp<T> {
    readonly eq?: T;
    readonly ne?: T;
    readonly gt?: T;
    readonly ge?: T;
    readonly lt?: T;
    readonly le?: T;
}
```

A comparison in a condition: at least one of `eq`, `ne`, `gt`, `ge`, `lt`, `le`.

### `Codec`

```ts
interface Codec<T> {
    readonly name: string;
    decode(v: unknown): T;
    encode(t: T): unknown;
}
```

A decoder reads a JSON value, an encoder makes one.

### `Condition`

```ts
interface Condition {
    readonly cond: Record<string, unknown>;
    readonly name?: string;
}
```

One condition of `where` or `after` (4.11): the node's field values (a value, or a comparison such as
`{ ge: "0" }`), with a name a refusal reports as `conditionName`.

### `condValue`

```ts
function condValue<T>(x: NoInfer<T | Cmp<T>>, c: Codec<T>): unknown
```

A condition member on the wire: a value (equal) or the comparisons of a `Cmp`, encoded (used by generated `XCond`).

### `day`

```ts
function day<R>(f: Dated<R>): GroupField<R, LegacyPlainDate>
```

The group key `day(field)`.

### `Db2`

```ts
class Db2
```

Typed v2 database facade over HTTP ({@link OliviaDbClient}) or the native protocol ({@link NativeClient}),
working with code generated by `oliviadb codegen --api 2 --lang ts`.

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Db2 } from "@olivia-db/client/v2";
const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey: "dev-key" });
const db = new Db2(client);
console.log(db);
```

#### `Db2.changes`

```ts
changes<C>(paths: CanWatch<C> | CanWatch<C>[], o: WatchOptions = {}): Promise<WatchStream<C>>
```

The changes under the watched paths, the stream of `Db.watchStarted` (spec sdk-dsl.md 8): it
resolves when the server has fixed the start, so a write made after it is on the stream.

#### `Db2.get`

```ts
async get<T>(read: ReadOf<T>, ...keys: NodeKey[]): Promise<T>
```

The node `keys` name, as the generated read class `read` shows it.

#### `Db2.getVersioned`

```ts
async getVersioned<T>(read: ReadOf<T>, ...keys: NodeKey[]): Promise<Versioned<T>>
```

`get` and the version the node was read at: `ifVersion` of a later write refuses it (412) when the node
changed since (spec native-protocol.md 4.11).

#### `Db2.getTree`

```ts
async getTree<T>(
    read: ReadOf<T>,
    keys: readonly NodeKey[],
    o: { each?: number; asOf?: Version | Date } = {},
  ): Promise<Tree<T>>
```

The node `keys` name (an array, root first) with what is under it, as the generated subtree `read` holds
it, from one state (`?tree=true`; the profile must `get` the node's `**`). `each` keeps the first children
of every listing under the node; what is left out is in `Tree.cuts` (`Tree.rest`).

#### `Db2.getAsOf`

```ts
async getAsOf<T>(read: ReadOf<T>, asOf: Version | Date, ...keys: NodeKey[]): Promise<T>
```

`get` of the state at a version or a moment (`written.version`, a `Date`): a time reads the newest state at
or before it (spec native-protocol.md 4.10; the profile must say `as_of allowed`; OliviaDB/oliviadb#325).

#### `Db2.count`

```ts
async count<T, B, C>(listing: Listing<T, B, C>): Promise<bigint>
```

How many items the listing has.

#### `Db2.sum`

```ts
async sum<R, B, C, T>(
    listing: Listing<R, B, C>,
    field: SumField<R, T>,
  ): Promise<(T extends Decimal ? Decimal : bigint) | undefined>
```

The exact sum of a field: a `bigint` for an integer field, a `Decimal` for a decimal one, `undefined` for
no value.

#### `Db2.avg`

```ts
async avg<R, B, C>(
    listing: Listing<R, B, C>,
    field: SumField<R, unknown>,
    scale: number,
    rounding: RoundingMode,
  ): Promise<Decimal | undefined>
```

The sum divided by the number of values, at `scale` places; `undefined` for no value.

#### `Db2.min`

```ts
min<R, B, C, T>(listing: Listing<R, B, C>, field: OrderField<R, T>): Promise<T | undefined>
```

The least value of a field, `undefined` for no value.

#### `Db2.max`

```ts
max<R, B, C, T>(listing: Listing<R, B, C>, field: OrderField<R, T>): Promise<T | undefined>
```

The greatest value of a field, `undefined` for no value.

#### `Db2.groupBy`

```ts
async groupBy<R, B, C>(
    listing: Listing<R, B, C>,
    keys: readonly GroupField<R, unknown>[],
    o: { sum?: SumField<R, unknown> } = {},
  ): Promise<Group[]>
```

One group per distinct value of one to four keys (fields, or `year`, `month`, `day` of one), with its
count and, with `sum`, its exact sum. In the order the server gave the groups first.

#### `Db2.list`

```ts
list<T, B, C>(listing: Listing<T, B, C>): Promise<Page<T>>
```

One page of a listing (the generated `list...` functions).

#### `Db2.next`

```ts
async next<T>(page: Page<T>): Promise<Page<T> | undefined>
```

The page after `page`, or `undefined` after the last.

#### `Db2.all`

```ts
all<T, B, C>(listing: Listing<T, B, C>): Walk<T>
```

Every item of the listing, a page at a time, to the end; a page that cannot be read throws. `oneState`
of the answer says whether everything read came from one state.

#### `Db2.include`

```ts
async include<T, R>(page: Page<T>, include: Include<T, R>): Promise<Included<T, R>>
```

The nodes the field of `include` names in the items of `page`, each read once
(`POST /v1/aggregates:batchGet`, 100 in a request), at the page's version when the profile says
`as_of allowed` (spec sdk-dsl.md 3.7).

#### `Db2.send`

```ts
async send(txn: Txn2): Promise<Written2>
```

Send all queued operations in `txn` as a single atomic transaction; throws {@link DecodeError} if `txn` is empty.

#### `Db2.outcome`

```ts
outcome(txnId: string): Promise<Outcome>
```

What became of the write with this transaction handle: `state` `committed`, `refused` or `never`
(`OliviaDbClient.outcome`). `never` closes the handle.

#### `Db2.txnResult`

```ts
async txnResult(idempotencyKey: string): Promise<Written2 | null>
```

The stored result of the transaction sent under `idempotencyKey`, without writing (spec `schema.md`
6.4): `null` when no request with the key has committed, so sending it is safe; `ConflictError` (409
`in-progress`, retryable) while one is running. Ask before building a transaction from data you read.
Needs a server of 0.7 or later: an older one is `NotSupportedError`.

#### `Db2.transaction`

```ts
async transaction(
    build: (t: Txn2) => unknown,
    o: { idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written2>
```

`build` collects operations on a new `Txn2`; they are sent once, as one transaction.

#### `Db2.runTxn`

```ts
async runTxn(
    f: (t: Txn2) => unknown,
    o: { retries?: number; idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written2>
```

`transaction` that runs `f` again after a 412 for a version this run read itself (`t.read`,
`t.updateChecked`, or `t.peek` with its version given to `t.unchangedSince`), at most `retries` times
(default 3; with a `txnId` it runs once: a handle names one request). A stale version the caller gave, or
one read outside `t`, and a failed `check` or condition are thrown at once.

**`f` may run more than once**, each time with a new `Txn2` (`t.attempt` is the number of the run): it
must not do anything that cannot be repeated; do that after `runTxn` returns.

#### `Db2.insert`

```ts
insert<D, T = unknown>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    keys: Target<CanInsert>,
    o: { idempotencyKey?: string; txnId?: string; returning?: ReadOf<T> } = {},
  ): Promise<{ written: Written2; value: T | undefined }>
```

One insert; with `returning` a read class, `value` of the answer is the node as that type.

#### `Db2.insertMany`

```ts
insertMany<D>(
    rows: Iterable<readonly [D, Target<CanInsert>]>,
    toFields: (d: D) => Record<string, unknown>,
    o: InsertManyOptions = {},
  ): Promise<InsertedMany>
```

Insert many nodes, each row a draft and the keys of its node. **Not one transaction**: the rows are cut
into transactions of at most `chunk`, each all or none, sent one after another; the first that fails stops
the rest. With `concurrency` above 1 that many are in flight, every one is sent and the order is not kept.
For all or nothing use `transaction`.

With `idempotencyKey` the call can be repeated: the same key, rows and `chunk` replay what committed and
run the rest; other rows or another `chunk` are a 409 `idempotency-conflict`. The rows are then also cut
where the root changes, and a transaction refused as too large is not cut again (`advice`). Without it a
transaction refused for its size or for writing several aggregates is sent again in smaller ones
(spec sdk-dsl.md 3.9).

#### `Db2.insertManyAuto`

```ts
insertManyAuto<D>(
    drafts: Iterable<D>,
    toFields: (d: D) => Record<string, unknown>,
    type: { readonly tpath: string; readonly names: readonly string[] } & CanInsert,
    parents: NodeKey[],
    o: InsertManyOptions = {},
  ): Promise<InsertedMany>
```

`insertMany` of nodes of one collection whose last key part the server assigns: `type` and `parents` as
for `insertAuto`. Without `idempotencyKey` a repeat after a failure stores the committed rows twice.

#### `Db2.insertAuto`

```ts
insertAuto<D, T = unknown>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    type: { readonly tpath: string; readonly names: readonly string[] } & CanInsert,
    parents: NodeKey[],
    o: { idempotencyKey?: string; txnId?: string; returning?: ReadOf<T> } = {},
  ): Promise<{ written: Written2; value: T | undefined }>
```

One insert of a node whose last key part the server assigns (`Txn2.insertAuto`).

#### `Db2.put`

```ts
put<D, T = unknown>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    keys: Target<CanPut>,
    g: Guards<T> & { idempotencyKey?: string; txnId?: string } = {},
  ): Promise<{ written: Written2; value: T | undefined }>
```

One `put` (`Txn2.put`).

#### `Db2.update`

```ts
async update<P, T = unknown>(
    patch: P,
    toFields: PatchCodec<P>,
    keys: Target<CanUpdate>,
    g: Guards<T> & { idempotencyKey?: string; txnId?: string } = {},
  ): Promise<{ written: Written2; value: T | undefined }>
```

One update; with `returning` a read class, `value` of the answer is the node as that type.

#### `Db2.delete`

```ts
delete(
    keys: Target<CanDelete>,
    g: Guards<unknown> & { ifExists?: boolean; idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written2>
```

Delete the node at `keys` in a single-operation transaction (`ifExists: true` ignores 404).

#### `Db2.getMany`

```ts
async getMany<T>(read: ReadOf<T>, nodes: NodeKey[][]): Promise<BatchAnswer<T>>
```

Several nodes in one request and one snapshot (`POST /v1/aggregates:batchGet`), at most 100: each node is
named by its keys, and one that is not there or not granted fails alone.

#### `Db2.lookup`

```ts
async lookup<T>(read: ReadOf<T>, index: string, key: string[]): Promise<FindHit<T>[]>
```

Every hit of an index's key (`GET /v1/lookup/{index}`; the pages are followed to the end): `key` has the text
of each key value, not encoded. `find` asks by the fields and lets the server choose the index.

#### `Db2.search`

```ts
async search<T>(
    read: ReadOf<T>,
    aggregate: string,
    query: string,
    o: { limit?: number; budget?: number } = {},
  ): Promise<Scored<T>[]>
```

Ranked text search over an aggregate (`POST /v1/search/{aggregate}`): at most `limit` roots, within `budget`
tokens.

#### `Db2.vectorSearch`

```ts
async vectorSearch<T>(
    read: ReadOf<T>,
    index: string,
    near: string | readonly number[],
    o: { limit?: number } = {},
  ): Promise<Scored<T>[]>
```

The nodes of a vector index nearest to a text (the server embeds it with the index's model) or to a vector
(`POST /v1/vector-search/{index}`), at most `limit` (the server's default is 10).

#### `Db2.find`

```ts
async find<T>(f: Find<T>, o: { limit?: number; after?: string } = {}): Promise<FindAnswer<T>>
```

One page of a `find` (`GET /v1/find/{type}`): the hits and `next`.

### `declaredCondition`

```ts
function declaredCondition<C extends DeclaredCondition>(
  e: unknown,
  set: Readonly<Record<string, C>>,
): C | undefined
```

The condition of `set` (a generated `AccountCondition`) that `e` refused: 412 `condition-failed`,
`declared`. Undefined for another error, an ad-hoc condition, a condition of another node type and a
name this code does not know.

### `DeclaredCondition`

```ts
type DeclaredCondition = `${string}:${string}`;
```

A condition the schema declares on a node type (`condition NAME`, spec `schema.md` 4.21), as the
generated code writes it: the type path and the name (`Customer/Account:open`).

### `decodeKeyPart`

```ts
function decodeKeyPart(text: string): string
```

The inverse of `encodeKeyPart`; refuses anything the encoder would not have written.

### `encodeKey`

```ts
function encodeKey(levels: readonly (readonly string[])[]): string
```

Levels of parts to text: parts joined by `,`, levels by `/`.

### `encodeKeyPart`

```ts
function encodeKeyPart(part: string): string
```

One part, UTF-8 percent-encoded once, upper-case hex; everything but the unreserved set is encoded.

### `field`

```ts
function field<T>(fields: unknown, name: string, c: Codec<T>): T | undefined
```

The value of `name` in the `fields` object of a node, decoded; `undefined` when absent or null.

### `Find`

```ts
class Find<T>
```

One question of a typed `find` (OliviaDB/oliviadb#114), built by generated v2 code for each
index a profile may use: the node type, the fields asked by and their values (as the text the
request carries). The server chooses the index and refuses (422 `no-index`) a question no
synchronous index serves. Send `typePath`, `by` and `key` with `NativeClient.find` (or
`GET /v1/find`) and give the answer to `answer`.

Example:

```ts
import { Find } from "@olivia-db/client/v2";

const q = new Find("Customer", ["email"], ["ann@example.com"], (n) => (n as { key: { id: string } }).key.id);
const ans = q.answer({
  index: "customer_by_email",
  items: [{ path: "Customer/C1", record: "Customer/C1", node: { key: { id: "C1" } } }],
});
console.log(ans.index, ans.hits[0].root);
```

#### `Find.typePath`

```ts
readonly typePath: string
```

Schema type path of the indexed node type being searched.

#### `Find.by`

```ts
readonly by: readonly string[]
```

Ordered field names matched by the find query.

#### `Find.key`

```ts
readonly key: readonly string[]
```

Encoded string values corresponding to each field in {@link by}.

#### `Find.answer`

```ts
answer(v: unknown): FindAnswer<T>
```

Reads the JSON answer of the request, in either the canonical `shape=v2` form
(`items`/`node`) or the deprecated v1 form (`results`/`root`).

### `FindAnswer`

```ts
interface FindAnswer<T> {
    readonly index: string;
    readonly hits: readonly FindHit<T>[];
    readonly next: string | undefined;
}
```

The answer of a `find`: the index the server chose, the hits, and `next` (the `after` of the next page).

### `FindHit`

```ts
interface FindHit<T> {
    readonly path: string;
    readonly record: string;
    readonly root: T | undefined;
}
```

One hit of a `find`: the node the index leads to and the record's root as the profile shows it.

### `Group`

```ts
interface Group {
    key: Record<string, unknown>;
    count: bigint;
    sum?: bigint | Decimal;
}
```

One group of `Db2.groupBy`: the key (field name, or `month(posted)`, to value; `undefined` for no value),
the number of items and the exact sum of the field given.

### `GroupField`

```ts
class GroupField<R, T>
```

A field of the read type `R` that the profile shows as stored: `Db2.groupBy` takes it.

#### `GroupField.name`

```ts
readonly name: string
```

Wire field name or grouping expression (`year(f)`, `month(f)`, `day(f)`).

#### `GroupField.codec`

```ts
readonly codec: Codec<T>
```

Wire codec used to decode values of this field in aggregate results.

### `Guards`

```ts
interface Guards<T = unknown> {
    readonly where?: readonly Condition[];
    readonly require?: readonly DeclaredCondition[];
    readonly after?: readonly Condition[];
    readonly ifVersion?: Version;
    readonly aggregate?: boolean;
    readonly returning?: ReadOf<T> | true | readonly string[];
}
```

The conditions of a write. `returning`: a read class (the node comes back as that type), `true`, or field names.

### `Handle`

```ts
interface Handle<T> {
    readonly index: number;
    readonly read: ReadOf<T>;
    readonly keys: readonly NodeKey[];
}
```

An operation of a transaction whose `returning` values are read as `T` after the commit: `w.get(handle)`.

### `idempotencyKey`

```ts
function idempotencyKey(scope: string, value: string): string
```

A key of a transaction that is sent again safely (OliviaDB/oliviadb#322): the operation it is for (a member of a
constant object or string enum, `LedgerOp.Post`, whose value names it) and the value that tells one such operation from another. The wire key is
`post:r1` in every SDK: the name in lower case without underscores, `:`, the value.

### `Include`

```ts
class Include<T, R>
```

A `ref` field of the items of a page, made by the generated `...Include` objects: `Db2.include` reads the
nodes it names (spec sdk-dsl.md 3.7).

#### `Include.target`

```ts
readonly target: string
```

The type path of the target (`Account/Txn`).

#### `Include.ref`

```ts
readonly ref: (item: T) => string | undefined
```

The reference's text of one item; `undefined` when unset.

#### `Include.read`

```ts
readonly read: ReadOf<R>
```

Generated reader used to decode each referenced target node.

### `Included`

```ts
class Included<T, R>
```

A page and the nodes a reference field of its items names (`Db2.include`).

#### `Included.page`

```ts
readonly page: Page<T>
```

Source page whose reference fields were resolved.

#### `Included.targets`

```ts
readonly targets: ReadonlyMap<string, R>
```

The targets that were read, by the reference's text.

#### `Included.failed`

```ts
readonly failed: ReadonlyMap<string, OliviaDbError>
```

The targets whose own read failed (forbidden, not found), by the reference's text.

#### `Included.oneState`

```ts
readonly oneState: boolean
```

Whether the page and the targets are of one state.

#### `Included.get`

```ts
get(ref: Ref<unknown> | undefined): R | undefined
```

The target a reference names; `undefined` when it is unset or in `failed`.

### `InsertedMany`

```ts
interface InsertedMany {
    items: ItemOutcome[];
    transactions: InsertedPart[];
    inserted: number;
    allInserted: boolean;
    advice: string | undefined;
}
```

The answer of `db.insertMany`: an outcome per row in the order given, one entry per transaction, and
`advice` when a keyed load stopped because a transaction was too large.

### `InsertedPart`

```ts
interface InsertedPart {
    first: number;
    last: number;
    state: "committed" | "replayed" | "refused" | "unknown" | "not sent";
    version?: Version;
    error?: unknown;
}
```

One transaction of `db.insertMany`: the rows `first` to `last` (counted from 0), what became of them,
the version they were committed at, and the error of a part that failed.

### `InsertManyOptions`

```ts
interface InsertManyOptions {
    chunk?: number;
    concurrency?: number;
    idempotencyKey?: string;
}
```

How `db.insertMany` sends: `chunk` rows at most in a transaction (100, at most 1000), `concurrency`
transactions in flight (1), and the key under which the call can be repeated.

### `keyBound`

```ts
function keyBound(wire: Record<string, unknown>, names: readonly string[]): string
```

The text of a `from`/`to` bound: the leading key parts that are given, in the key's order.

### `KeyClass`

```ts
interface KeyClass<K> {
    readonly tpath: string;
    readonly names: readonly string[];
    fromWire(key: unknown): K;
}
```

A generated key class of API 2, as far as reading a key back needs it.

### `Listing`

```ts
class Listing<T, B, C>
```

One listing a profile grants, made by the generated `list...` function: the options are methods that each
return a new listing; `Db2.list` reads a page, `Db2.all` every item. `B` is what `from` and `to` take, `C`
the condition `where` takes (`never`: the listing has none).

Example:

```ts
import { Cursor, Version } from "@olivia-db/client/v2";
import type { Db2, Listing } from "@olivia-db/client/v2";

async function readPages<T>(db: Db2, base: Listing<T, string, never>): Promise<void> {
  const first = await db.list(base.from("A").to("Z").descending().limit(25).asOf(Version.parse("7")));
  console.log(first.items.length, first.hasMore);
  if (first.cursor) {
    const next = await db.list(base.after(new Cursor(first.cursor.text)).limit(25));
    console.log(next.items.length);
  }
}
```

#### `Listing.nodes`

```ts
static nodes<T, B, C>(
    path: string,
    read: ReadOf<T>,
    bound: ((b: B) => string) | undefined,
    cond: ((c: C) => Record<string, unknown>) | undefined,
    stateAllowed: boolean,
    grantLimit?: number,
  ): Listing<T, B, C>
```

Used by generated code: the nodes under a collection path.

#### `Listing.hits`

```ts
static hits<R, B, C>(
    index: string,
    key: readonly string[],
    read: ReadOf<R>,
    bound: (b: B) => string,
    cond: ((c: C) => Record<string, unknown>) | undefined,
    stateAllowed: boolean,
  ): Listing<FindHit<R>, B, C>
```

Used by generated code: the entries of an index, `key` its leading parts.

#### `Listing.from`

```ts
from(bound: B): Listing<T, B, C>
```

Starts at these leading key parts (inclusive): the lower end, in either order.

#### `Listing.to`

```ts
to(bound: B): Listing<T, B, C>
```

Ends at these leading key parts (inclusive).

#### `Listing.after`

```ts
after(cursor: Cursor): Listing<T, B, C>
```

Goes on behind a page's `cursor`.

#### `Listing.limit`

```ts
limit(n: number): Listing<T, B, C>
```

The most items of one page.

#### `Listing.descending`

```ts
descending(): Listing<T, B, C>
```

Reverse key order (not of an index listing).

#### `Listing.where`

```ts
where(condition: C): Listing<T, B, C>
```

Only the items the condition holds for (the generated `...Cond`).

#### `Listing.asOf`

```ts
asOf(at: Version | Date): Listing<T, B, C>
```

The state at a version or a moment (the profile must say `as_of allowed`).

#### `Listing.snapshot`

```ts
snapshot(snapshot: Snapshot): Listing<T, B, C>
```

`"required"`: every page from one state, or the server's `ForbiddenError` (the profile does not say
`as_of allowed`). `"any"`: such a profile is read over the data as they change. Without it a page read is
`"any"` and a total (`Db2.sum`, ...) is `"required"`.

### `Masked`

```ts
class Masked
```

A value the profile shows masked (`pii masked`, `mask`): display text the server made. It is
never a value of the plain type and cannot be written back (12).

#### `Masked.display`

```ts
display(): string
```

Return the server-masked display text.

#### `Masked.toString`

```ts
toString(): string
```

Return the server-masked display text.

#### `Masked.toJSON`

```ts
toJSON(): string
```

`JSON.stringify` writes the text the server sent.

#### `Masked.equals`

```ts
equals(other: Masked): boolean
```

Whether another masked value shows the same text.

#### `Masked.codec`

```ts
static readonly codec: Codec<Masked>
```

Read-only wire codec for masked display strings (refuses encoding back to the server).

### `MAX_DIGITS`

```ts
const MAX_DIGITS: 63
```

At most 63 digits, the widest `decimal(p, s)` of the schema language.

### `month`

```ts
function month<R>(f: Dated<R>): GroupField<R, LegacyPlainDate>
```

The group key `month(field)`.

### `NodeKey`

```ts
interface NodeKey {
    readonly tpath: string;
    readonly wire: Record<string, unknown>;
    readonly names?: readonly string[];
}
```

A key of one level of a path, as the generated `XKey.at(...)` makes it: the node type's path (`Customer/Account`)
and the `key` object.

### `nodePath`

```ts
function nodePath(...keys: NodeKey[]): string
```

The path of the node the keys name, root first (`Customer/C1/Account/A1`).

### `OrderField`

```ts
class OrderField<R, T> extends GroupField<R, T>
```

A field with an order: `Db2.min` and `Db2.max` take it.

### `Page`

```ts
class Page<T>
```

One page of a listing.

#### `Page.items`

```ts
readonly items: T[]
```

The page's values, or the hits of an index listing.

#### `Page.cursor`

```ts
readonly cursor: Cursor | undefined
```

Where the listing goes on; absent after the last page. A page may hold no item and still have one.

#### `Page.oneState`

```ts
readonly oneState: boolean
```

Whether everything the listing read up to and including this page came from one state.

#### `Page.version`

```ts
readonly version: Version
```

The version the page was read at.

#### `Page.hasMore`

```ts
get hasMore(): boolean
```

`true` when another page may follow (`cursor !== undefined`).

### `parseJson`

```ts
function parseJson(text: string): unknown
```

`JSON.parse` that keeps an integer token beyond 2^53 as a `bigint` instead of rounding it to
a double (the token text is read through the reviver's `source`). Every JSON boundary of a v2
call reads through this, never through `JSON.parse` (6.1).

### `parseKey`

```ts
function parseKey(text: string): string[][]
```

Text to levels of parts; the inverse of `encodeKey`.

### `PatchCodec`

```ts
type PatchCodec<P> = ((p: P) => Record<string, unknown>) | {
    toFields(p: P): Record<string, unknown>;
    toAdd?(p: P): Record<string, unknown>;
};
```

What turns a generated patch into the members of an update: the function `toFields`, or the generated patch
object itself (`CustomerPatch`), which also has `toAdd` when the type has numeric fields.

### `PlainDate`

```ts
type PlainDate = LegacyPlainDate;
const PlainDate: { readonly of: (y: number, m: number, d: number) => PlainDate; readonly parse: (s: string) => PlainDate; readonly fromEpochDays: (n: number) => PlainDate; }
```

A calendar date. v2 has only checked factories (`of`, `parse`) and `fromEpochDays`; there is no
public constructor taking a raw day count (`new PlainDate(2026)` is 1975-07-20, not a year).

Checked {@link PlainDate} factories (`of`, `parse`, `fromEpochDays`).

### `ReadOf`

```ts
interface ReadOf<T> {
    fromWire(node: unknown): T;
}
```

A read class a handle returns the node as: generated `Customer`.

### `Ref`

```ts
class Ref<T = unknown>
```

A reference to a node, as the server wrote it (7.1).

#### `Ref.text`

```ts
text(): string
```

Return the raw wire key text of this reference.

#### `Ref.key`

```ts
key(): string[]
```

The key parts of the target, one per level, decoded (OliviaDB/oliviadb#344).

#### `Ref.equals`

```ts
equals(o: Ref<T>): boolean
```

Return `true` when `o` points to the exact same wire reference text.

#### `Ref.toString`

```ts
toString(): string
```

Return the raw wire key text of this reference.

#### `Ref.codec`

```ts
static readonly codec: Codec<Ref<unknown>>
```

Wire codec for encoding and decoding untyped {@link Ref} values.

#### `Ref.codecOf`

```ts
static codecOf<T = unknown>(): Codec<Ref<T>>
```

The reference codec typed to its target: `Ref.codecOf<User>()` is a `Codec<Ref<User>>`.

### `refuseClear`

```ts
function refuseClear(what: string): never
```

What a patch of a field with no value may not do.

### `Reported`

```ts
type Reported<T> = {
    kind: "value";
    value: T;
} | {
    kind: "omitted";
} | {
    kind: "undecodable";
    reason: string;
} | {
    kind: "unreported";
};
const Reported: { value: <T>(value: T) => Reported<T>; omitted: { readonly kind: "omitted"; }; unreported: { readonly kind: "unreported"; }; valueOf: <T>(r: Reported<T>) => T | undefined; }
```

What a write result holds when a value may not be available; never an error by itself.

Constructors and helpers for {@link Reported} write-result values.

### `required`

```ts
function required<T>(fields: unknown, name: string, c: Codec<T>): T
```

As `field`, for a field the read must show.

### `Result`

```ts
interface Result {
    readonly op: string;
    readonly outcome: NodeOutcome;
    readonly path: string | undefined;
    readonly values: Record<string, unknown> | undefined;
}
```

What one operation of a write did.

### `RetryBudget`

```ts
interface RetryBudget {
    readonly deadlineMs: number;
    readonly maxSends: number;
}
```

Send budget of one logical call. The default is one send and no wait.

Deprecated: since 0.7.0: no client call uses it (a v2 call is sent once, a keyed one again under its key); it goes in 0.8.

### `RetryBudgets`

```ts
const RetryBudgets: { single: RetryBudget; background: RetryBudget; }
```

Preset retry budgets for {@link runRetry}.

Deprecated: since 0.7.0: no client call uses it (a v2 call is sent once, a keyed one again under its key); it goes in 0.8.

### `RetryError`

```ts
class RetryError<E> extends Error
```

What the controller ends with.

#### `RetryError.reason`

```ts
readonly reason: "outcome-unknown" | "rate-limited" | "exhausted" | "failed"
```

Why retrying stopped (`"outcome-unknown"`, `"rate-limited"`, `"exhausted"`, or `"failed"`).

#### `RetryError.error`

```ts
readonly error: E
```

Underlying transport or server error from the last attempt.

#### `RetryError.retryAfterMs`

```ts
readonly retryAfterMs: number | undefined
```

Optional server-suggested retry delay in milliseconds when rate-limited.

### `RetryEvent`

```ts
interface RetryEvent {
    readonly afterSend: number;
    readonly waitMs: number;
}
```

Event emitted before sleeping between retry attempts in {@link runRetry}.

### `RetryStats`

```ts
interface RetryStats {
    sends: number;
    retries: number;
    waitedMs: number;
}
```

Counters accumulated across attempts by {@link runRetry}.

### `RoundingMode`

```ts
type RoundingMode = "exact" | "down" | "up" | "floor" | "ceiling" | "half-up" | "half-even";
```

Rounding policy accepted by {@link Decimal.round}, {@link Decimal.mul}, and {@link Decimal.div}.

### `runRetry`

```ts
async function runRetry<T, E>(
  kind: CallKind,
  budget: RetryBudget,
  f: (a: Attempt) => Promise<T>,
  opts: { clock?: Clock; observe?: (e: RetryEvent) => void; stats?: RetryStats } = {},
): Promise<T>
```

Runs `f` under `budget`. `f` receives the `Attempt` it must spend on exactly one send and
throws `AttemptFailed` when it fails; any other error passes through. Lost writes are never sent again.

Deprecated: since 0.7.0: no client call uses it (a v2 call is sent once, a keyed one again under its key); it goes in 0.8.

### `RUNTIME_ABI`

```ts
const RUNTIME_ABI: 2
```

The API 2 runtime interface number checked by generated TypeScript code when it loads.

### `Scored`

```ts
interface Scored<T> {
    readonly score: number;
    readonly value: T;
}
```

One hit of a search, the best first.

### `SumField`

```ts
class SumField<R, T> extends OrderField<R, T>
```

An integer or decimal field: `Db2.sum` and `Db2.avg` take it.

### `systemClock`

```ts
const systemClock: Clock
```

Default {@link Clock} backed by `process.hrtime.bigint()` and `setTimeout`.

### `Target`

```ts
type Target<G> = readonly [
    ...NodeKey[],
    NodeKey & G
];
```

The keys of a node's levels, root first; the last one, the node written, carries the grant `G`.

### `Tree`

```ts
class Tree<T>
```

A node and what is under it, read from one state (`Db2.getTree`, spec sdk-dsl.md 3.6).

#### `Tree.value`

```ts
readonly value: T
```

Root node of the fetched subtree, including its loaded children.

#### `Tree.version`

```ts
readonly version: Version
```

The version of the state the whole tree was read from.

#### `Tree.cuts`

```ts
readonly cuts: Readonly<Record<string, string>>
```

The listings the server cut (`each`, or more than 1000 nodes): the listing's path and where it goes on.

#### `Tree.complete`

```ts
get complete(): boolean
```

`true` when the server returned the entire subtree with no truncated child listings.

#### `Tree.rest`

```ts
rest<M, B, C>(listing: Listing<M, B, C>): Listing<M, B, C> | undefined
```

What the tree left out of `listing` (a generated `list...` under a node of the tree), as a listing that
starts behind the last node the tree holds; `undefined` when the tree holds all of it. It is read at the
tree's state; without `as_of allowed` as the data are now, and its page says so.

### `Txn2`

```ts
class Txn2
```

The operations of one transaction.

Example:

```ts
import { idempotencyKey } from "@olivia-db/client/v2";
import type { Db2, Txn2 } from "@olivia-db/client/v2";

async function runKeyed(db: Db2): Promise<void> {
  const key = idempotencyKey("post_entry", "ref-42");
  const written = await db.transaction(
    async (tx: Txn2) => {
      tx.idempotencyKey = key;
    },
    { idempotencyKey: key },
  );
  console.log(written.version.toString(), written.replayed);
}
```

#### `Txn2.idempotencyKey`

```ts
idempotencyKey: string | undefined
```

Optional idempotency key making transaction retries safe across transient failures.

#### `Txn2.txnId`

```ts
txnId: string | undefined
```

The transaction handle the caller gave (`transaction(.., { txnId })`).

#### `Txn2.attempt`

```ts
readonly attempt: number
```

The number of the run of the function in `Db2.runTxn` (1, 2, ... after each 412).

#### `Txn2.pending`

```ts
get pending(): number
```

Operations of this transaction that are still reading (an `updateChecked` nobody awaited).

#### `Txn2.peek`

```ts
async peek<T>(read: ReadOf<T>, ...keys: NodeKey[]): Promise<Versioned<T>>
```

Read a node now, with its version. The read is **not part of the transaction**: the commit does not
depend on it unless the version is given to `unchangedSince` or `ifVersion`. For a read the commit checks
use `read`.

#### `Txn2.read`

```ts
async read<T>(read: ReadOf<T>, ...keys: NodeKey[]): Promise<Versioned<T>>
```

`peek` whose node is part of the transaction: the commit fails with a 412 when the node changed after this
read (spec `sdk-dsl.md` 3), and `Db2.runTxn` then runs the function again. What is under the node is not
covered: `unchangedSinceAggregate` covers it.

#### `Txn2.lastStep`

```ts
lastStep(): number
```

The number of the step just made: the place of its result in `Written2.results`.

#### `Txn2.unchangedSince`

```ts
unchangedSince(keys: NodeKey[], version: Version): void
```

The transaction applies only if the node is as it was at `version` (412 otherwise).

#### `Txn2.unchangedSinceAggregate`

```ts
unchangedSinceAggregate(keys: NodeKey[], version: Version): void
```

The transaction applies only if the node **and everything under it** is as it was at `version`: a child
added, changed or removed since is a change (412). The server refuses it under a profile with `rows`
rules in the aggregate and above 100,000 nodes.

#### `Txn2.updateChecked`

```ts
async updateChecked<T, P>(
    read: ReadOf<T>,
    codec: PatchCodec<P>,
    keys: Target<CanUpdate>,
    f: (model: T) => P | undefined,
  ): Promise<void>
```

Read the node, give its model to `f`, and write the patch `f` returns on the condition that the node is
unchanged since the read. `undefined` writes nothing, and the transaction still depends on the read.

#### `Txn2.check`

```ts
check<C>(keys: NodeKey[], codec: { toCond(c: C): Record<string, unknown> }, where: C): void
```

A precondition on field values (`check(keys, LedgerCond, { status: "open" })`): the transaction fails with
412, and `runTxn` does not run it again, when a field differs. Changes of other fields do not count.

#### `Txn2.updateAs`

```ts
updateAs<P>(patch: P, codec: PatchCodec<P>, keys: Target<CanUpdate>, name: string, field: string): Bound
```

An update whose `add` of `field` (the wire name) is bound to `name` (letters, digits, `_`): a later
`insertBound` of this transaction uses the new value as its key, without a read.

#### `Txn2.insertBound`

```ts
insertBound<D>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    bound: Bound,
    type: { readonly tpath: string; readonly names: readonly string[] } & CanInsert,
    parents: NodeKey[],
  ): void
```

`draft` as a new node whose last key part (one integer or decimal) is the value `bound` by `updateAs`
earlier in this transaction. `type` and `parents` as for `insertAuto`.

#### `Txn2.mayRunAgain`

```ts
mayRunAgain(e: OliviaDbError): boolean
```

Whether another run can succeed: the version the refused operation states was read by this run. A version
the caller gave is the same in every run (OliviaDB/oliviadb#351).

#### `Txn2.insert`

```ts
insert<D, T = unknown>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    keys: Target<CanInsert>,
    returning?: ReadOf<T>,
  ): Handle<T> | undefined
```

Queue an insert of `draft` at `keys` in this transaction; with `returning`, returns a typed handle.

#### `Txn2.insertAuto`

```ts
insertAuto<D, T = unknown>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    type: { readonly tpath: string; readonly names: readonly string[] } & CanInsert,
    parents: NodeKey[],
    returning?: ReadOf<T>,
  ): Handle<T> | undefined
```

An insert of a node whose last key part the server assigns (`auto per_parent`): `type` is the generated key
object (`AccountKey`, with `tpath` and `names`), `parents` the keys of the levels above, root first. The new
key is in the answer's path (`Written2.results[i].path`); with `returning` the handle reads it back typed.

#### `Txn2.put`

```ts
put<D, T = unknown>(
    draft: D,
    toFields: (d: D) => Record<string, unknown>,
    keys: Target<CanPut>,
    g: Guards<T> = {},
  ): Handle<T> | undefined
```

`draft` as the node `keys` name, updating it when it is there and inserting it when it is not (`put`,
native-protocol.md 4.11): the answer's op says which.

#### `Txn2.update`

```ts
update<P, T = unknown>(
    patch: P,
    codec: PatchCodec<P>,
    keys: Target<CanUpdate>,
    g: Guards<T> = {},
  ): Handle<T> | undefined
```

`patch` on the node `keys` name; with `returning` a read class the handle gives the node back as that type.

#### `Txn2.delete`

```ts
delete(keys: Target<CanDelete>, g: Guards<unknown> & { ifExists?: boolean } = {}): void
```

Queue a delete of the node at `keys` with optional guards (`ifExists: true` ignores 404).

### `valueBound`

```ts
function valueBound(wire: unknown): string
```

The text of one key or index part, from its wire value.

### `VERSION`

```ts
const VERSION: "0.7.1"
```

The package version of

### `Versioned`

```ts
interface Versioned<T> {
    model: T;
    version: Version;
}
```

A node and the version it was read at; `ifVersion` of a write takes it.

### `W`

```ts
const W: { string: Codec<string>; bool: Codec<boolean>; f64: Codec<number>; int: (bits: 8 | 16 | 32, signed: boolean) => Codec<number>; big: (signed: boolean) => Codec<...>; ... 4 more ...; oneOf<const M extends readonly string[]>(members: M): Codec<...>; }
```

Codecs of the scalar types. Integers of 64 bits are `bigint`, narrower ones `number`.

### `watching`

```ts
function watching<C>(
  levels: readonly (readonly [string, NodeKey | undefined])[],
  reads: Readonly<Record<string, ReadOf<unknown>>>,
): CanWatch<C>
```

Used by the generated `watch...` functions (spec sdk-dsl.md 3.8): the path of the levels (a level's type
name and its key, `undefined` for any node of the level) and the reads of the types a change may be of.
`Db2.changes` takes what it gives; a change's node is `{ type, node }`.

### `Written2`

```ts
class Written2
```

A write's answer: the version it was committed at, one result per operation, and `replayed`.

#### `Written2.version`

```ts
readonly version: Version
```

Store version at which this transaction committed.

#### `Written2.results`

```ts
readonly results: readonly Result[]
```

Per-operation commit results in transaction order.

#### `Written2.replayed`

```ts
readonly replayed: boolean | undefined
```

`true` when the server replayed a previously committed idempotent transaction, else `false` or `undefined`.

#### `Written2.nodeKey`

```ts
nodeKey<K>(step: number, key: KeyClass<K>): K
```

The typed key of the node of the step `step` (`Txn2.lastStep`): its own key parts, also the one the
server assigned, and a twin's identity.

#### `Written2.get`

```ts
get<T>(h: Handle<T>): T
```

The node an operation answered (`returning`), as the generated read class the handle names.

### `year`

```ts
function year<R>(f: Dated<R>): GroupField<R, LegacyPlainDate>
```

The group key `year(field)`: the value cut to the first day of its year.

Also exported here, listed above: `Cursor` (`@olivia-db/client/model`), `Decimal` (`@olivia-db/client/model`), `Instant` (`@olivia-db/client/model`), `InvalidCursorError` (`@olivia-db/client/model`), `TxnClosedError` (`@olivia-db/client/model`), `Version` (`@olivia-db/client/model`).

## `@olivia-db/client/dsl`

### `adapt`

```ts
function adapt(mt: ModelType<unknown>, v: Json, layouts?: Layouts): Json
```

The node as the model's layout shows it (`spec/sdk-dsl.md` 1): as it is when written with that
layout; else its fields read by field number from the writer layout's fields: a field the
writer's layout lacks gets the value the server showed for it or its declared default, a field
the model lacks is left out, a field under another name is renamed. A field whose written type
conflicts with the model's is a SchemaMismatchError naming it and both types.

### `Batch`

```ts
interface Batch<M> {
    items: BatchItem<M>[];
    version: bigint;
    found(): M[];
}
```

The answer of `Db.getMany`: one item per path asked, in that order, all read at `version`.

### `BatchItem`

```ts
type BatchItem<M> = {
    path: string;
    node: M;
    error?: undefined;
} | {
    path: string;
    node?: undefined;
    error: OliviaDbError;
};
```

One path of a `getMany`: the node, or the error of that path's own read.

### `Bound`

```ts
class Bound
```

A value an `updateAs` bound to a name: usable as the key of a later `insertBound` of the same
transaction, and read from the answer with `valueOf`.

#### `Bound.op`

```ts
readonly op: number
```

Zero-based index of the `updateAs` operation in the transaction.

#### `Bound.field`

```ts
readonly field: string
```

Wire field name whose updated value was bound.

#### `Bound.valueIn`

```ts
valueIn(w: Written): unknown
```

The value in a transaction's answer (a number, or a decimal's text), once it is sent.

### `CanCheck`

```ts
interface CanCheck<M, W> extends NodePath<M> {
    readonly [CHECK]: W;
}
```

A node on which a transaction may `check` field values: `W` is its conditions' type (the
fields the profile shows, each a value or a `Cmp`).

### `CanDelete`

```ts
interface CanDelete<M> extends NodePath<M> {
    readonly [DELETE]: true;
}
```

A node path whose access profile grants `delete`.

### `CanFilter`

```ts
interface CanFilter<M, W> extends CanList<M> {
    readonly [FILTER]: W;
}
```

A listing the profile grants and shows at least one stored field of: `W` is the type of the
`where` conditions (the fields the profile shows, each a value or a `Cmp`).

### `CanGet`

```ts
interface CanGet<M> extends NodePath<M> {
    readonly [GET]: true;
}
```

A node path whose access profile grants `get`.

### `CanInsert`

```ts
interface CanInsert<M, N> extends CollPath<M, N> {
    readonly [INSERT]: true;
}
```

A collection path whose access profile grants `insert` of `N`.

### `CanList`

```ts
interface CanList<M> extends CollPath<M, unknown> {
    readonly [LIST]: true;
}
```

A collection path whose access profile grants `list`.

### `CanPut`

```ts
interface CanPut<M, N> extends CollPath<M, N> {
    readonly [PUT]: true;
}
```

Generated where the profile grants both `insert` and `update` of every field a new node sets,
and the type has a unique key: `put` is an update of a node that exists and an insert of one
that does not.

### `CanTree`

```ts
interface CanTree<M> extends CanGet<M> {
    readonly [TREE]: true;
}
```

A node path whose access profile grants subtree reads (`tree: true`).

### `CanUpdate`

```ts
interface CanUpdate<M, P> extends NodePath<M> {
    readonly [UPDATE]: P;
}
```

A node path whose access profile grants `update`; `P` is the patch type under the profile.

### `Change`

```ts
interface Change<C> {
    key: string;
    position: string;
    path: string;
    type: string;
    op: Op;
    readonly outcome: NodeOutcome;
    nodeKey<K>(key: KeyClass<K>): K;
    version: bigint;
    before?: C;
    after?: C;
    erased: boolean;
}
```

One record of the change stream (`docs/network-api.md`, "Change stream"): the node before
and after, each as its model.

### `changeOf`

```ts
function changeOf<C>(v: Json, types: WatchTypes, layouts?: Layouts): Change<C>
```

A change record in the HTTP JSON form: each side decoded as a node of the record's type,
key and layout (the layout of the version shown last).

### `Changes`

```ts
interface Changes<C> {
    changes: Change<C>[];
    position: string;
}
```

A batch of the change stream and the position after it.

### `CHECK`

```ts
const CHECK: unique symbol
```

Capability brand symbol for transaction `check` preconditions on generated path types.

### `checkLimit`

```ts
function checkLimit(field: string, limit: string | undefined, value: unknown): void
```

Refuses a value that breaks its type's constraint before it is sent: the UTF-8 bytes of a
`string(n)`, the digits and fraction digits of a `decimal(p,s)`, the range of an integer, the
length of `bytes(n)`. The server checks the same on every write (422 `invalid-request`); this
throws the same {@link InvalidRequestError} (its problem's `field` is the field's name), inside a
transaction before anything is sent.

### `checkPathType`

```ts
function checkPathType(path: Path, type: ModelType<unknown>, node: boolean): void
```

Refuses a path that does not name `type`: its levels alternate the type names of `type.type`
(`Customer/Account`) and a key (a node: one key level for each type name; a collection: the
last type name has none). A typed path promises it addresses that type, so a path read from
a request body or any other text must not name another one (OliviaDB/oliviadb#343).

### `Cmp`

```ts
type Cmp<T> = [
    NonNullable<T>
] extends [
    Ref<unknown> | boolean
] ? AtLeastOne<{
    eq?: T | FieldOf;
    ne?: T | FieldOf;
}> : AtLeastOne<{
    eq?: T | FieldOf;
    ne?: T | FieldOf;
    gt?: T | FieldOf;
    ge?: T | FieldOf;
    lt?: T | FieldOf;
    le?: T | FieldOf;
}>;
```

A comparison of a `check`: one of `eq`, `ne`, `gt`, `ge`, `lt`, `le`.

### `CollPath`

```ts
class CollPath<M, N>
```

The nodes of one type under one parent (or an aggregate's roots); `N` is what an insert takes.

#### `CollPath.path`

```ts
readonly path: Path
```

Underlying canonical collection path.

#### `CollPath.type`

```ts
readonly type: ModelType<M>
```

Generated model type descriptor for nodes in this collection.

#### `CollPath.newNode`

```ts
declare readonly newNode: N | undefined
```

Phantom type brand carrying the insert input type `N`.

#### `CollPath.grantLimit`

```ts
get grantLimit(): number | undefined
```

The profile's limit for a listing (`list ... limit N`): what a listing without `limit` asks
for, and the most `limit` may ask for. Undefined: the server's default.

#### `CollPath.toString`

```ts
toString(): string
```

Return the canonical path string of this collection.

### `compareValues`

```ts
function compareValues(a: unknown, b: unknown): number
```

The order `min` and `max` use: numbers, bigints, strings (by code unit, as the server's byte
order for UTF-8 only for ASCII; the server's answer is the page's own extreme, this only
combines pages), decimals, dates and instants.

### `compatible`

```ts
function compatible(written: string, model: string): boolean
```

Whether a value written as type `written` reads as type `model` under the same field number:
the same type, an enum one of the two widens (every member of the narrower, name and stored
value, is in the wider: the model's widens the written one when new code reads an older node,
the written one widens the model's when code a version behind reads a newer node), or a
reference (its value is the target's path either way). A node of the second kind is read only
if it holds none of the members the model lacks (`adapt`).

### `Conditions`

```ts
type Conditions = object | {
    name?: string;
    cond: object;
}[];
```

A condition list of `where` or `after`: the node's field values (a value or a `Cmp` per field), or up to 16
named conditions.

### `Conv`

```ts
interface Conv<T> {
    from(v: unknown): T | undefined;
}
```

How a field's JSON value becomes the model's value (`undefined`: not of the type).

### `Cut`

```ts
interface Cut {
    listing: string;
    next: string;
}
```

A listing that a tree read cut (by `each`, or by the 1000 nodes of a tree) and where it goes on.

### `cutsOf`

```ts
function cutsOf(v: Json): Cut[]
```

The cut listings of a tree read's answer (its `next` member).

### `day`

```ts
const day: (f: { readonly name: string; }) => string
```

The key `day(field)` of `Db.groupBy`.

### `Db`

```ts
class Db
```

A typed database over HTTP (`OliviaDbClient`) or the native protocol (`NativeClient`). Create one
per process over a shared client and use it from every request handler: requests in flight at
once each get their own answer. The argument of a `txn` callback collects one transaction and
is sent when the callback returns: use it only inside the callback.

Example:

```ts
import { OliviaDbClient } from "@olivia-db/client";
import { Db } from "@olivia-db/client/dsl";
const client = new OliviaDbClient({ baseUrl: "https://localhost:8443", apiKey: "dev-key" });
const db = new Db(client);
const scoped = db.with({ timeoutMs: 2000 });
console.log(scoped);
```

Deprecated: since 0.7.1: API 1 is deprecated (keeps working through 0.7); use your classes as the
model (`EntityDb` in `@olivia-db/client/model`) or `oliviadb codegen --api 2` (`Db2` in
`@olivia-db/client/v2`).

#### `Db.with`

```ts
with(o: RequestOptions): Db
```

The same database with limits for each request it makes (`RequestOptions`): `signal` ends the
wait of a request (a read throws the signal's reason; a write that was already sent rejects
with `OutcomeUnknownError`: it may have been applied, read before you write again) and
`timeoutMs` replaces the client's timeout. A `txn` is one request: the options apply to its
reads and to the commit. Use it per call: `await db.with({ timeoutMs: 2000 }).get(..)`.

#### `Db.get`

```ts
get<M>(p: CanTree<M>, o: GetOptions & {
    tree: true;
}): Promise<M>;
get<M>(p: CanGet<M>, o?: GetOptions & {
    tree?: false;
    each?: undefined;
}): Promise<M>;
```

Read a node (`tree`: with its subtree, `asOf`: at a version).

#### `Db.getVersioned`

```ts
getVersioned<M>(p: CanTree<M>, o: GetOptions & {
    tree: true;
}): Promise<{
    model: M;
    version: bigint;
}>;
getVersioned<M>(p: CanGet<M>, o?: GetOptions & {
    tree?: false;
    each?: undefined;
}): Promise<{
    model: M;
    version: bigint;
}>;
```

The model and the version it was read at.

#### `Db.getMany`

```ts
getMany<const P extends readonly CanGet<any>[]>(paths: P, o?: GetOptions): Promise<TupleBatch<P>>;
getMany<M>(paths: CanGet<M>[], o?: GetOptions): Promise<Batch<M>>;
```

Several nodes in one request and one snapshot (`POST /v1/aggregates:batchGet`): one item
per path in the order given, so a node the profile does not grant or that is not there fails
alone (`item.error`). At most 100 paths (10 with `tree`).

#### `Db.getCuts`

```ts
async getCuts<M>(p: CanTree<M>, o: GetOptions & { tree: true }): Promise<{ model: M; version: bigint; cuts: Cut[] }>
```

A tree read with the listings it cut: `each` cuts a listing with more than `each` children
and a tree is cut at 1000 nodes. Continue a cut listing with `list(path, { after: { next:
cut.next }, asOf: version })`.

#### `Db.list`

```ts
async list<M, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    o: ListOptions<NoInfer<W>> = {},
  ): Promise<Page<M>>
```

A page of a listing.

#### `Db.next`

```ts
async next<M>(page: Page<M>): Promise<Page<M> | undefined>
```

The page after `page` (OliviaDB/oliviadb#104): the same listing after its `next`, read at the
page's version so the pages are one snapshot when the profile allows `asOf` (on one that does
not, the 403 is answered by reading the page again without it); `undefined` after the last. A page that was not read by `list` (built by hand) cannot continue: it throws.

#### `Db.listInclude`

```ts
async listInclude<M, T>(
    c: CanList<M>,
    field: (m: M) => Ref<T>,
    of: (r: Ref<T>) => CanGet<T>,
    o: ListOptions = {},
  ): Promise<Included<M, T>>
```

A page of a listing and the nodes a reference field of the listed nodes names
(OliviaDB/oliviadb#116): one listing and one batch read of the distinct targets at the
listing's version (at most 100 to a batch), not a `get` per node:
`db.listInclude(Account.all(), (a) => a.customer, Customer.of)`. `of` is the generated
`of` of the target type, a path that has `get` only where the profile grants a read. A target
that cannot be read (not granted, gone) is in `failed` and does not fail the page.

#### `Db.listAll`

```ts
listAll<M, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    o: ListOptions<NoInfer<W>> = {},
    s: { signal?: AbortSignal; snapshot?: boolean | Snapshot } = {},
  ): Walk<M>
```

Every node of a listing, page after page, as one snapshot: the first page's version is the
`asOf` of the others (a listing given `asOf` keeps it). A profile that does not say `as_of
allowed` answers 403 for it: the pages after the first are then read without `asOf`, over the
data as they change (`snapshot: false` does that from the start, with no request wasted;
OliviaDB/oliviadb#252). `signal` stops it between pages. A
`next` that does not advance throws instead of looping. It also continues a listing a tree
read cut: `listAll(path, { after: { next: cut.next }, asOf: version })`.

#### `Db.count`

```ts
async count<M, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    o: ListOptions<NoInfer<W>> = {},
  ): Promise<bigint>
```

How many nodes of a listing the profile shows (matching `where`): the sum of the pages, each
`limit` nodes examined (the profile's limit when none is given), read at one version
(native-protocol.md 4.6).

#### `Db.sum`

```ts
async sum<M, S, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    f: SumField<NoInfer<M>, unknown, S>,
    o: ListOptions<NoInfer<W>> = {},
  ): Promise<S | undefined>
```

The exact sum of an integer (`bigint`) or decimal (`Decimal`) field over a listing, `undefined`
for no value (an empty range, nothing matching): the sum of the pages' sums, each `limit`
nodes examined, read at one version (native-protocol.md 4.7). A total that does not fit is an
error (422 `aggregate overflow`), never a wrapped number.

#### `Db.groupBy`

```ts
async groupBy<M, S = never, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    keys: readonly (string | OrdField<NoInfer<M>, unknown>)[],
    o: ListOptions<NoInfer<W>> & { sum?: SumField<NoInfer<M>, unknown, S> } = {},
  ): Promise<Group<S>[]>
```

The counts (and, with `sum`, the exact sums) of a listing per distinct value of one to four keys, in one read
instead of a `count` per value: the pages are read at one version and their groups merged, so a group is never
cut at a page; the groups come in the order the values first appear (OliviaDB/oliviadb#324). A key is a
field (its value is decoded as the model does) or a name (`"kind"`, `month(Posting.fields.posted)`; its value
is the JSON value).

#### `Db.min`

```ts
min<M, T, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    f: OrdField<NoInfer<M>, T>,
    o: ListOptions<NoInfer<W>> = {},
  ): Promise<T | undefined>
```

The least value of a field over a listing, `undefined` for no value (see `sum`).

#### `Db.max`

```ts
max<M, T, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    f: OrdField<NoInfer<M>, T>,
    o: ListOptions<NoInfer<W>> = {},
  ): Promise<T | undefined>
```

The greatest value of a field over a listing, `undefined` for no value (see `sum`).

#### `Db.lookupPage`

```ts
async lookupPage<R>(k: Many<R>, o: RangeOptions = {}): Promise<LookupPage<R>>
```

One page of a range of an index that is not unique (`Index.nameRange(...)`): the entries whose
parts after the key's sort from `from` to `to` (both ends included; a value or an array of
parts), or the first part after the key's is an ascending string that starts with `prefix`.
The server examines at most 10 000 entries per call, so a page may hold fewer than `limit` hits
and still have a `next` (native-protocol.md 4.5).

#### `Db.lookupCount`

```ts
async lookupCount<R>(k: Many<R>, o: RangeOptions = {}): Promise<bigint>
```

How many entries of an index range the profile shows: the sum of the pages (`limit` entries
examined each), read at one version.

#### `Db.lookup`

```ts
lookup<R>(k: Unique<R>): Promise<LookupHit<R> | undefined>;
lookup<R>(k: Many<R>): Promise<LookupHit<R>[]>;
```

The nodes an index finds: a unique index's hit or undefined, another's hits.

#### `Db.search`

```ts
async search<H>(s: Searchable<H>, text: string, o: { budget?: number; limit?: number } = {}): Promise<Scored<H>[]>
```

Ranked text search over an aggregate.

#### `Db.insert`

```ts
async insert<M, N>(
    c: CanInsert<M, N>,
    n: NoInfer<N>,
    o: { position?: Position; idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written>
```

`idempotencyKey` (here and in `put`, `update` and `delete`; as in `txn`): a repeat of the write under
the key answers the stored result (`Written.replayed`) and writes nothing, and a request that got no
answer is sent again under it (OliviaDB/oliviadb#322).

#### `Db.insertMany`

```ts
async insertMany<M, N>(
    c: CanInsert<M, N>,
    items: Iterable<NoInfer<N>>,
    o: { chunk?: number; concurrency?: number; signal?: AbortSignal } = {},
  ): Promise<InsertedMany>
```

Insert many nodes: cut into chunks (default 100, at most 1000), each chunk one transaction
(`POST /v1/txn`), all or none, so a failed chunk fails its nodes together. Under the
default `txn scope aggregate` a transaction may write one aggregate record only: a chunk that
holds several roots is refused (403, nothing applied) and is then sent again as one transaction
for each run of nodes of the same root (so give the nodes grouped by root, a root with its
children, to fill the transactions; the later chunks are cut that way at once). A chunk must fit the profile's
bound on a transaction (`txn scope ... max N records`): a larger one is refused (413
`txn-too-large`, nothing applied) and is sent again in halves, down to one node (one that is too
large alone fails); `chunk` set to the bound avoids the refusals. Gives the outcome of
every node, in the order given. By default the chunks go one after another and the first failed
chunk stops the rest (`sent: false` for the nodes not sent); with `concurrency` > 1 up to that
many chunks are in flight, every chunk is attempted, and the nodes are inserted in no fixed
order. A write that was sent and got no answer is not sent again: its chunk fails with
`OutcomeUnknownError`; read before you write again. A busy server (429, 503) is waited for by
the client's own retry rules; nothing else is retried here, so a bulk load slows itself by
lowering `concurrency`. Pass `signal` to stop between chunks.

#### `Db.put`

```ts
async put<M, N>(
    c: CanPut<M, N>,
    n: NoInfer<N>,
    o: { idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written>
```

An update of the node when it exists and an insert when it does not, in one transaction
(`POST /v1/txn`, op `put`): `Written.op` says which. Only on a type whose profile grants
both; the node is named by the key in `n`. A write that was sent and got no answer is not sent
again (`OutcomeUnknownError`); read the node before writing it again.

#### `Db.update`

```ts
async update<M, P extends PatchOf<object, object>>(
    p: CanUpdate<M, P>,
    patch: NoInfer<P>,
    o: { idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written>
```

Update fields of the node at `p` with `patch` (`PATCH`), returning the server's commit result.

#### `Db.delete`

```ts
async delete<M>(
    p: CanDelete<M>,
    o: { ifExists?: boolean; idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written>
```

`ifExists`: a missing node deletes nothing instead of answering 404 (in a transaction).

#### `Db.watch`

```ts
async watch<C>(paths: CanWatch<C> | CanWatch<C>[], o: { from?: string; limit?: number } = {}): Promise<Changes<C>>
```

One batch of the change stream under the paths (`GET /v1/changes`, HTTP): the changes after
`from` (`start`, `now` (the default) or a record's position) up to `limit`, and the position
after them. The native protocol streams changes instead: `watchStream`.

#### `Db.watchStream`

```ts
watchStream<C>(paths: CanWatch<C> | CanWatch<C>[], o: WatchOptions = {}): WatchStream<C>
```

The changes under the paths as they come (spec sdk-dsl.md 8), the same over HTTP and the native
protocol, for `for await`. The loop's pace is the only flow control: at most `buffer` records
(default 256) are held that have not been read, and none is dropped. The stream has a
`position` (open a later one with `from` = it), resumes by itself after `stream-paused`, a lost
connection and a busy server, and fails with `PositionExpired` when the changes after the
position are no longer kept. `break`, `close()` or `signal` (which rejects with its reason) end
it. Over HTTP it is a paged pull, `pollMs` (default 500) after an empty answer. The stream is
opened at the first `next()`; `watchStarted` opens it now. A path that cannot match is refused
here, when `watchStream` is called (OliviaDB/oliviadb#311).

#### `Db.watchStarted`

```ts
async watchStarted<C>(paths: CanWatch<C> | CanWatch<C>[], o: WatchOptions = {}): Promise<WatchStream<C>>
```

`watchStream`, opened now: it resolves when the server has fixed the stream's start, so a write
made after it resolves is on the stream (OliviaDB/oliviadb#379). `start` is that position;
`startConfirmed` is false, and `start` null, over the native protocol against a server older
than 0.6, which does not say (a write made right after may then fall before the start).

#### `Db.changes`

```ts
changes<C>(paths: CanWatch<C> | CanWatch<C>[], o: WatchOptions = {}): WatchStream<C>
```

`watchStream` under the name the four SDKs share.

#### `Db.pages`

```ts
pages<M, W = never>(
    c: CanList<M> & { readonly [FILTER]?: W },
    o: ListOptions<NoInfer<W>> = {},
    s: { signal?: AbortSignal; snapshot?: boolean | Snapshot } = {},
  ): Walk<Page<M>>
```

The pages of a listing, one snapshot (the first page's version is the `asOf` of the others), for
`for await (const page of db.pages(coll))`; `listAll` gives the nodes one by one. `signal` stops
it between pages; a `next` that does not advance throws instead of looping.

A backfill that must survive a crash (OliviaDB/oliviadb#118) passes `snapshot: false`: no
`asOf` is pinned (the profile need not allow it) and a cursor is a key position, so nodes
written meanwhile that sort after it are read and the ones the loop itself updates are not read
again. Each page's `next` is the checkpoint: when its nodes have been processed, store it; after
a crash start again with `after: { next: stored }`, and the walk goes on after the last processed
page. A crash between processing a page and storing its `next` repeats that page: make the work
of a page idempotent.

```ts
for await (const page of db.pages(Accounts, { limit: 100, after: stored && { next: stored } }, { snapshot: false })) {
  for (const a of page.nodes) await backfill(a);
  if (page.next !== undefined) store(page.next);
}
```

#### `Db.getUntyped`

```ts
async getUntyped(p: Path, o: { tree?: boolean; asOf?: Version | Date } = {}): Promise<Node>
```

A node of any type, by an untyped path.

#### `Db.listUntyped`

```ts
async listUntyped(p: Path, o: ListOptions = {}): Promise<Page<Node>>
```

A page of a listing, by an untyped path.

#### `Db.outcome`

```ts
outcome(txnId: string): Promise<Outcome>
```

What became of the write with this transaction handle (`OliviaDbClient.outcome`).

#### `Db.txnResult`

```ts
async txnResult(idempotencyKey: string): Promise<Written | null>
```

The stored result of the transaction sent under `idempotencyKey`, without writing (spec `schema.md`
6.4): null when no request with the key has committed, so sending it is safe; a retryable
`ConflictError` (409 `in-progress`) while one is running. Ask before building a transaction from
data you read. Needs a server of 0.7 or later: an older one is
`NotSupportedError`.

#### `Db.txn`

```ts
async txn(
    f: (t: Txn) => unknown,
    o: { retries?: number; idempotencyKey?: string; txnId?: string } = {},
  ): Promise<Written>
```

Operations as one transaction, all or none: `f` collects them, then they are sent as one
`POST /v1/txn`. A 412 for a version this run read itself (`t.read`, `t.updateChecked`, or `t.get` with
the version given to `unchangedSince`) runs `f` again, at most `retries` times (default TXN_RETRIES, 3).
A stale version that the caller gave, or that `f` read outside `t`, is thrown at once and `f` is not
run again: it would be as stale the next time (OliviaDB/oliviadb#351).

**`f` may run more than once**, each time with a new `Txn` (`t.attempt` is the number of the
run, from 1): it must not do anything that cannot be repeated (send mail, write a file, count a
metric); do those after `txn` returns. `t.get` is a plain read of the newest version, not
part of the transaction: only `unchangedSince` or `updateChecked` make the commit depend on
what `f` read.

`idempotencyKey` (1 to 255 characters; the profile must say `idempotency keep <duration>`): a repeat of
the request within that time answers the stored result (`Written.replayed` is `true`) and writes
nothing; the same key with another request is a `IdempotencyConflictError` (OliviaDB/oliviadb#322).

### `Decimal`

```ts
class Decimal
```

An exact decimal (`decimal(p,s)`): `unscaled × 10^-scale`.

Example:

```ts
import { Decimal } from "@olivia-db/client/dsl";
const total = Decimal.parse("12.50").add(Decimal.parse("0.25"));
console.log(total.toString());
```

#### `Decimal.unscaled`

```ts
readonly unscaled: bigint
```

Unscaled integer digits.

#### `Decimal.scale`

```ts
readonly scale: number
```

Number of fractional decimal digits (0 to 63).

#### `Decimal.parse`

```ts
static parse(s: string): Decimal
```

`-12.50`, `3`, `+0.5`; anything else throws DecodeError.

#### `Decimal.neg`

```ts
neg(): Decimal
```

Return the negated decimal value.

#### `Decimal.add`

```ts
add(o: Decimal): Decimal
```

Add `o` to this decimal, preserving the larger scale.

#### `Decimal.equals`

```ts
equals(o: Decimal): boolean
```

Equal values, whatever their scales (`1.50` equals `1.5`).

#### `Decimal.toString`

```ts
toString(): string
```

Format as exact decimal text keeping this instance's scale.

#### `Decimal.toJSON`

```ts
toJSON(): string
```

Serialize as exact decimal text for `JSON.stringify`.

### `decode`

```ts
function decode<M>(mt: ModelType<M>, node: Json, layouts?: Layouts): M
```

The model of a node in the network API's node form: checked to be of the type, and read by
the layout the generated code knows (a node of another layout through `adapt`).

### `DecodeError`

```ts
class DecodeError extends OliviaDbError
```

An answer the generated code cannot read as its model (a field missing or of another type).

#### `DecodeError.name`

```ts
override readonly name: string
```

Standard error name (`"DecodeError"`).

### `defaultOf`

```ts
function defaultOf(ty: string): unknown
```

The value a field has in a version written before the field existed (`spec/schema.md` 4.5),
by its type as descriptors write it, in the network API's JSON form: an empty string, zero,
false, the first member of an enum, 1970-01-01 for a date and 1970-01-01T00:00:00Z for a
timestamp, bytes of zeros, an empty reference.

### `DELETE`

```ts
const DELETE: unique symbol
```

Capability brand symbol for `delete` on generated path types.

### `Editable`

```ts
type Editable<M, P> = Readonly<Omit<M, GrantedKeys<M, P>>> & Pick<M, GrantedKeys<M, P>>;
```

The model `updateChecked`'s function gets: the fields the patch type grants can be assigned,
the others are `readonly`.

### `emptyKey`

```ts
function emptyKey(of: string): InvalidRequestError
```

The refusal of a key part with no text, before anything is sent.

### `enc`

```ts
function enc(s: string): string
```

Percent-encoding of a path level or a query value (`spec/path-keys.md`).

### `encodeFields`

```ts
function encodeFields(
  defs: Readonly<Record<string, FieldDef>>,
  o: Record<string, unknown>,
  out: Json = {},
  check = true,
  onUndefined: OnUndefined = "skip",
): Json
```

Fields of an object of the language's names as the network API's `fields` (variant cases
with their discriminator). `check: false` skips the types' constraints (a delta to add).
A property the type does not declare is refused, never dropped (OliviaDB/oliviadb#350).

### `FieldDef`

```ts
interface FieldDef {
    readonly name: string;
    readonly conv: Conv<unknown>;
    readonly required: boolean;
    readonly optional?: boolean;
    readonly cases?: Readonly<Record<string, Readonly<Record<string, FieldDef>>>>;
    readonly limit?: string;
}
```

A field of a model (by the language's name in the table that holds it).

### `fieldOf`

```ts
function fieldOf(node: { readonly path: Path }, field: string): FieldOf
```

`fieldOf(path, "currency")`: `{ currency: { eq: fieldOf(other, "currency") } }`.

### `FieldOf`

```ts
class FieldOf
```

The value of a field of another node, read in the same transaction (spec `native-protocol.md` 4.11,
capability `txn.condition-of`), for a comparison of `where` or `after`.

#### `FieldOf.wire`

```ts
readonly wire: Json
```

Wire JSON reference object `{ field, of }` sent in transaction conditions.

### `FILTER`

```ts
const FILTER: unique symbol
```

Capability brand symbol for filtered listings (`where` conditions).

### `GET`

```ts
const GET: unique symbol
```

Capability brand symbol for `get` on generated path types.

### `GetOptions`

```ts
interface GetOptions {
    tree?: boolean;
    each?: number;
    asOf?: Version | Date;
}
```

Options for {@link Db.get} and {@link Db.getVersioned}.

### `Group`

```ts
interface Group<S = never> {
    readonly key: Readonly<Record<string, unknown>>;
    readonly count: bigint;
    readonly sum: S | undefined;
}
```

One group of `Db.groupBy`: each grouped key's value, the number of nodes and, with `sum`, their exact sum
(`undefined` when no node of the group has a value).

### `Guards`

```ts
interface Guards {
    where?: Conditions;
    after?: Conditions;
    ifVersion?: Version;
    scope?: "node" | "aggregate";
    returning?: true | string[];
    require?: readonly DeclaredCondition[];
}
```

The conditions a write states (OliviaDB/oliviadb#321, #561).

### `HttpTransport`

```ts
interface HttpTransport {
    request<T = Json>(method: string, path: string, body?: object, o?: RequestOptions): Promise<T>;
    requestRead<T = Json>(path: string, body: object, o?: RequestOptions): Promise<T>;
    requestKeyed?: OliviaDbClient["requestKeyed"];
    requestHandled?: OliviaDbClient["requestHandled"];
    changeStream?: OliviaDbClient["changeStream"];
}
```

What the typed layer needs of an HTTP-shaped transport: `OliviaDbClient` over the network, or
an in-process client such as `EmbeddedClient` of `@olivia-db/embedded`. A refusal rejects with
an `OliviaDbError`.

### `Included`

```ts
interface Included<M, T> {
    page: Page<M>;
    targets: Map<string, T>;
    failed: Map<string, OliviaDbError>;
    get(r: Ref<T>): T | undefined;
}
```

A page with the targets of a reference field, read at the page's version ({@link Db.listInclude}).

### `INSERT`

```ts
const INSERT: unique symbol
```

Capability brand symbol for `insert` on generated collection path types.

### `InsertedMany`

```ts
interface InsertedMany {
    items: ItemOutcome[];
    inserted: number;
    allInserted: boolean;
}
```

The outcomes of `db.insertMany`, in the order of the nodes given.

### `ItemOutcome`

```ts
interface ItemOutcome {
    inserted: boolean;
    sent: boolean;
    error?: unknown;
}
```

What happened to one node of `db.insertMany`: inserted; or `error` (its chunk failed: nothing
of the chunk was applied unless it is `OutcomeUnknownError`); or not `sent` (an earlier chunk
failed and the insert was in order).

### `jsonReplacer`

```ts
function jsonReplacer(_key: string, v: unknown): unknown
```

A `JSON.stringify` replacer for models: `bigint` fields (`int64`, `uint32`, `uint64`, and a
`Written.version`) as the HTTP API writes them (a number up to 2^53, above it a string), bytes
as hex and references as their key text. `Decimal`, `PlainDate` and `Instant` have `toJSON`
already. `res.json(model)` of Express does not take a replacer: use `stringify(model)`.

### `keyText`

```ts
function keyText(v: unknown): string
```

A key part's text in a path (before percent-encoding).

### `LayoutFields`

```ts
type LayoutFields = ReadonlyArray<readonly [
    number,
    string,
    string
]>;
```

A writer layout's fields: \[number, name, type text] each.

### `Layouts`

```ts
interface Layouts {
    fields(id: string): LayoutFields | null | undefined;
}
```

Where the fields of writer layouts come from: `undefined` when not asked for yet (decoding
then stops with `NeedLayout`, the caller fetches it and decodes again), `null` when the
connection does not know the layout.

### `LIST`

```ts
const LIST: unique symbol
```

Capability brand symbol for `list` on generated collection path types.

### `ListOptions`

```ts
interface ListOptions<W = never> {
    where?: W;
    after?: unknown;
    cursor?: string;
    from?: unknown;
    order?: "asc" | "desc";
    to?: unknown;
    prefix?: unknown;
    limit?: number;
    asOf?: Version | Date;
    snapshot?: Snapshot;
}
```

Options for {@link Db.list}, {@link Db.listAll}, and {@link Db.count}.

### `LookupHit`

```ts
interface LookupHit<R> {
    path: string;
    record: string;
    root: R | undefined;
}
```

One node found through an index.

### `LookupPage`

```ts
interface LookupPage<R> {
    hits: LookupHit<R>[];
    next: string | undefined;
    version: bigint;
}
```

One page of an index range.

### `Many`

```ts
class Many<R>
```

A lookup through an index that is not unique: every node found.

#### `Many.kind`

```ts
readonly kind: "many"
```

Discriminant identifying a non-unique index lookup (`"many"`).

#### `Many.index`

```ts
readonly index: string
```

Name of the secondary index to query.

#### `Many.key`

```ts
readonly key: string
```

Encoded lookup key string.

#### `Many.root`

```ts
readonly root: ModelType<R>
```

Generated root model descriptor used to decode each matching record's root.

### `ModelOfPath`

```ts
type ModelOfPath<P> = P extends {
    readonly type: ModelType<infer M>;
} ? M : never;
```

The model of a path (`CanGet<Customer>` gives `Customer`).

### `ModelType`

```ts
interface ModelType<M> {
    readonly type: string;
    readonly layout: string;
    readonly numbered: ReadonlyArray<readonly [
        number,
        string,
        string
    ]>;
    readonly key: Readonly<Record<string, FieldDef>>;
    readonly twin: boolean;
    readonly fields: Readonly<Record<string, FieldDef>>;
    readonly children: Readonly<Record<string, readonly [
        string,
        () => ModelType<unknown>
    ]>>;
    readonly decl: Readonly<Record<string, FieldDef>>;
    readonly writable: readonly string[];
    readonly autoKey?: boolean;
    readonly model?: M;
}
```

A node type as generated code describes it.

### `month`

```ts
const month: (f: { readonly name: string; }) => string
```

The key `month(field)` of `Db.groupBy`.

### `NativeConn`

```ts
interface NativeConn {
    get(path: string, params?: Record<string, string>, o?: RequestOptions): Promise<RowsLike>;
    lookup(index: string, params?: Record<string, string>, o?: RequestOptions): Promise<RowsLike>;
    search(aggregate: string, body: Json, o?: RequestOptions): Promise<RowsLike>;
    changes(paths: string[], from: string, o?: {
        signal?: AbortSignal;
        highWaterMark?: number;
        buffer?: number;
    }): AsyncGenerator<{
        toJson(): Json;
    }>;
    streamRefused?(stream: object): Promise<boolean>;
    changesStarted?(paths: string[], from: string, o?: {
        signal?: AbortSignal;
        highWaterMark?: number;
        buffer?: number;
    }): Promise<{
        start: string | null;
        startConfirmed: boolean;
        [Symbol.asyncIterator](): AsyncIterator<{
            toJson(): Json;
        }>;
        return(): Promise<unknown>;
    }>;
    layoutFields?(id: string): LayoutFields | undefined;
    layoutGet?(id: string): Promise<[
        number,
        Json
    ]>;
    txn(body: Json, o?: RequestOptions): Promise<[
        number,
        Json
    ]>;
    features(o?: RequestOptions): Promise<readonly string[]>;
    batchGet(body: Json, o?: RequestOptions): Promise<[
        number,
        Json
    ]>;
    vectorSearch(index: string, body: Json, o?: RequestOptions): Promise<[
        number,
        Json
    ]>;
    count(lookup: boolean, path: string, params: Record<string, string>, o?: RequestOptions): Promise<[
        number,
        Json
    ]>;
    write(method: string, path: string, body: Json, o?: RequestOptions, key?: string, txnId?: string): Promise<[
        number,
        Json
    ]>;
    outcome?(txnId: string, o?: RequestOptions): Promise<Outcome>;
}
```

What the typed layer needs of the native protocol client (`NativeClient`).

### `NeedLayout`

```ts
class NeedLayout extends Error
```

Decoding needs the fields of a writer layout not fetched yet.

#### `NeedLayout.id`

```ts
readonly id: string
```

Layout fingerprint (`sha256:...`) whose field definitions must be fetched before decoding.

### `Node`

```ts
interface Node {
    type: string;
    path: string;
    key: Json;
    fields: Json;
    layout: string;
    children?: Record<string, Node[]>;
}
```

A node of any type (`getUntyped`, `listUntyped`).

### `NodePath`

```ts
class NodePath<M>
```

A path to one node of a type. The path must name that type (`RequestRefusedError` otherwise).

#### `NodePath.path`

```ts
readonly path: Path
```

Underlying canonical node path.

#### `NodePath.type`

```ts
readonly type: ModelType<M>
```

Generated model type descriptor for nodes at this path.

#### `NodePath.toString`

```ts
toString(): string
```

Return the canonical path string of this node.

### `NodeRead`

```ts
interface NodeRead {
    fromWire(node: unknown): unknown;
}
```

A generated read type of API 2.

### `nodeType`

```ts
function nodeType(path: string): string
```

The type path of a node path: every other segment (`Customer/C1/Account/A1` is `Customer/Account`).

### `OnUndefined`

```ts
type OnUndefined = "skip" | "refuse";
```

How `encodeFields` takes a property that is `undefined`: an insert leaves it out; a patch
refuses it (it would be a silent no-op: write `null` to clear an optional field).

### `Op`

```ts
type Op = "insert" | "replace" | "delete";
```

What a change did.

### `OrdField`

```ts
class OrdField<M, T>
```

A field of the model `M`, of the value type `T`, that has an order: a listing's `min` and `max`
take it (`db.min(Note.all(), NoteFields.amount)`). The generated code has one per field the
profile shows as stored (`NoteFields`); a masked or hidden field has none, and nor has a field
without an order (boolean, enum, bytes, reference): native-protocol.md 4.7. Integer and decimal
fields are `SumField`s, which also have `sum`.

#### `OrdField.name`

```ts
readonly name: string
```

Schema field name sent in aggregate requests.

#### `OrdField.conv`

```ts
readonly conv: Conv<T>
```

Value converter used to decode aggregate results for this field.

### `Page`

```ts
interface Page<M> {
    nodes: M[];
    next: string | undefined;
    version: bigint;
    oneState?: boolean;
}
```

One page of a listing.

### `PatchOf`

```ts
interface PatchOf<S, A> {
    set?: S;
    add?: A;
}
```

What an update changes: fields set, numbers added (the network API's relative update).

### `Path`

```ts
class Path
```

A path of the network API, built level by level; key parts are percent-encoded and joined
by `,`, a twin's ordinal follows `~` (`spec/path-keys.md`).

#### `Path.text`

```ts
readonly text: string
```

Percent-encoded canonical path string.

#### `Path.fromText`

```ts
static fromText(text: string): Path
```

A path as the server names it (the `path` of a node read, or of a write's answer).

#### `Path.root`

```ts
static root(aggregate: string): Path
```

Start a path at the given top-level aggregate name.

#### `Path.requireType`

```ts
requireType(typePath: string, node: boolean): Path
```

This path, when it names `typePath` (`Customer/Account`): a node of it, or with `node` false a
listing. Levels alternate a type name and a key. Text read from a refusal (`existing`), a lookup
hit or a request body must not become a typed path of another type (OliviaDB/oliviadb#343, #356):
`RequestRefusedError`.

#### `Path.key`

```ts
key(...parts: unknown[]): Path
```

A node's level: its key parts (each a value of the key part's type).

#### `Path.ordinal`

```ts
ordinal(ord: string): Path
```

A twin by its ordinal, on the level just given (or alone for a type without a key).

#### `Path.child`

```ts
child(type: string): Path
```

A child type's level.

#### `Path.level`

```ts
level(encoded: string): Path
```

A level given as its encoded text.

#### `Path.toString`

```ts
toString(): string
```

Return the percent-encoded canonical path string.

### `Position`

```ts
type Position = "last" | "first" | {
    before: string | {
        ord: string;
    };
} | {
    after: string | {
        ord: string;
    };
};
```

Where an insert puts a new twin among the twins with its key.

### `PUT`

```ts
const PUT: unique symbol
```

Capability brand symbol for `put` on generated collection path types.

### `RangeOptions`

```ts
interface RangeOptions {
    from?: unknown;
    to?: unknown;
    prefix?: string;
    after?: unknown;
    limit?: number;
    asOf?: Version | Date;
}
```

The bounds of a range of an index (`Db.lookupPage`).

### `Ref`

```ts
class Ref<T, K = any>
```

A reference field (`ref T`): the target's levels below where the reference starts, as the
network API shows them (`""`: none).

#### `Ref.text`

```ts
readonly text: string
```

Encoded slash-separated key levels of the referenced target (`""` when empty).

#### `Ref.target`

```ts
declare readonly target: T | undefined
```

Phantom type brand carrying the referenced target model type `T`.

#### `Ref.to`

```ts
static to<P extends NodePath<any>>(target: P): Ref<P extends NodePath<infer M> ? M : never, P>
```

The reference to the node a typed path names: the key part of each of its levels, as the
server writes them (`Customer.key(id)` gives the key of that customer). Percent-encoding
is the path's, so a key with `,` or `/` in it needs no encoding by the caller and the
reference equals the one read back (OliviaDB/oliviadb#344). Its `key()` is that path.

#### `Ref.key`

```ts
key(): K
```

The typed key of the target (`MerchantKey`, the typed path `Merchant.key("M1")`): what
`db.get` takes, where the generated code has one (a type with no parent and no twins; the
field is then a `Ref<Merchant, MerchantKey>`). Elsewhere, and for a reference built from
bare text, it throws: use `keyParts` (OliviaDB/oliviadb#344).

#### `Ref.keyParts`

```ts
get keyParts(): string[]
```

The key parts of the target in order across the levels, decoded (the text holds them percent-encoded, a level's parts joined by `,`):
`Ref.to(Customer.key("S 1")).keyParts` is `["S 1"]`, to compare with the target's own key without
decoding by hand. An empty reference has none (OliviaDB/oliviadb#344).

#### `Ref.isNone`

```ts
isNone(): boolean
```

Deprecated: No reference is `null` (or absent) on an optional field and a required reference
is never `""` (the server refuses it); an empty text is still read and still reports true.
Test the field for `null` instead.

#### `Ref.equals`

```ts
equals(other: Ref<T, unknown>): boolean
```

Whether both name the same node.

#### `Ref.toJSON`

```ts
toJSON(): string
```

Serialize this reference to its wire key text string.

### `refuseLiteralStar`

```ts
function refuseLiteralStar(ws: ReadonlyArray<{ path: Path }>): void
```

A level `%2A` is the key `"*"` as a literal, which no wildcard grant matches: the server accepts
such a watch and nothing arrives (OliviaDB/oliviadb#311), so it is refused. A wildcard is a
pattern: `Customer.any().accounts().any()`.

### `RequestRefusedError`

```ts
class RequestRefusedError extends OliviaDbError
```

A request the client refused before sending it (a listing's limit above the profile's, an
operation the transaction cannot hold): nothing was sent, sending it again unchanged fails
the same way.

#### `RequestRefusedError.name`

```ts
override readonly name: string
```

Standard error name (`"RequestRefusedError"`).

### `requireNames`

```ts
function requireNames(require: readonly DeclaredCondition[], type: string): string[]
```

The names of declared conditions for the node type `type`, refused before anything is sent when one
is another type's.

### `requireServerPath`

```ts
function requireServerPath(model: { path?: string }, typeName: string): void
```

What a generated `X.node(model)` calls: the model's `path` is the one the server gave when it read the node.

### `Returning`

```ts
class Returning<M>
```

An operation of a transaction whose `returning` values are read as the model `M` after the commit:
`h.in(written)` (OliviaDB/oliviadb#320). `update(p, patch, { returning: true })` makes one; reading
it from an answer that has no values (no `returning`) throws.

#### `Returning.op`

```ts
readonly op: number
```

Zero-based index of the operation in the transaction whose returned fields this handle decodes.

#### `Returning.in`

```ts
in(w: Written): M
```

The node as the update left it, as the generated model (a decimal as its type, not text).

### `RowsLike`

```ts
interface RowsLike {
    next?: string | undefined;
    version?: bigint | undefined;
    toJson(listing: boolean): Json;
    nodes(): NodeLike[];
    entries(): Iterable<{
        node: NodeLike;
    } | {
        path: string;
        hitPath: string;
    }>;
}
```

The rows of a native answer (`Rows`).

### `SchemaMismatchError`

```ts
class SchemaMismatchError extends OliviaDbError
```

A node written with a layout that conflicts with the generated code's: another type under the
same field number, or a layout the connection cannot describe.

#### `SchemaMismatchError.name`

```ts
override readonly name: string
```

Standard error name (`"SchemaMismatchError"`).

### `Scored`

```ts
interface Scored<H> {
    hit: H;
    path: string;
    score: number;
}
```

A ranked search result.

### `Searchable`

```ts
class Searchable<H>
```

An aggregate that may be searched; `H` the union of its hits (`{ type, node }`).

#### `Searchable.aggregate`

```ts
readonly aggregate: string
```

Name of the searchable aggregate.

#### `Searchable.hits`

```ts
readonly hits: Readonly<Record<string, readonly [string, ModelType<unknown>]>>
```

Hit types by type name: the name the hit carries and the model.

#### `Searchable.hit`

```ts
declare readonly hit: H | undefined
```

Phantom type brand carrying the union type `H` of search hits.

### `Snapshot`

```ts
type Snapshot = "required" | "any";
```

Snapshot pinning policy for multi-page listings (`"required"` fails without `as_of allowed`; `"any"` allows drift).

### `stablePath`

```ts
function stablePath(p: { path: Path }): Path
```

The path of a node a write names: not by position. A twin addressed `{ at: n }` (`@n` in the
path) is whichever is the n-th when the write arrives, so two concurrent "delete the first
note" delete two notes; an update or delete names the twin by its ordinal (`{ ord }`, stable),
which a read gives (OliviaDB/oliviadb#352). A read may still address by position.

### `storedResult`

```ts
async function storedResult(
  send: (body: Json) => Promise<Json>,
  features: (() => Promise<unknown>) | undefined,
  key: string,
): Promise<Json | null>
```

The answer of a `lookup` request (both typed handles): `null` when the key has committed nothing.
`features` asks for the server's capabilities, after a 422 only.

### `stringify`

```ts
function stringify(v: unknown, space?: string | number): string
```

`JSON.stringify` of a model (or a page of them) with {@link jsonReplacer}.

### `SumField`

```ts
class SumField<M, T, S> extends OrdField<M, T>
```

An integer or decimal field: `min`, `max` and an exact `sum` (`S`: `bigint` or `Decimal`).

#### `SumField.kind`

```ts
readonly kind: "int" | "dec"
```

Numeric kind of this summable field (`"int"` or `"dec"`).

#### `SumField.sumType`

```ts
declare readonly sumType: S
```

Phantom type brand carrying the exact sum result type `S`.

### `toJson`

```ts
function toJson(v: unknown): unknown
```

A value as the network API's JSON writes it.

### `TREE`

```ts
const TREE: unique symbol
```

Capability brand symbol for `tree` reads on generated path types.

### `TupleBatch`

```ts
interface TupleBatch<P extends readonly unknown[]> {
    items: {
        [K in keyof P]: BatchItem<ModelOfPath<P[K]>>;
    };
    version: bigint;
    found(): ModelOfPath<P[number]>[];
}
```

The answer of `Db.getMany` for a tuple of paths of different types: `items[i]` is typed by
the i-th path (OliviaDB/oliviadb#361, ts 18).

### `Twin`

```ts
type Twin = {
    ord: string;
} | {
    at: number;
};
```

How a path names a twin: by its ordinal (stable) or as the n-th with that key now.

### `twinIdOf`

```ts
function twinIdOf(
  x: { ordinal?: string } | { path?: string; resultsOmitted: boolean },
): { ord: string } | undefined
```

The stable identity of a twin (its ordinal), from a node read or from the answer of the insert
that made it; generated code offers it as `Note.twinId(x)`.

### `twinSuffix`

```ts
function twinSuffix(t: Twin): string
```

The suffix a twin adds to its level.

### `Txn`

```ts
class Txn
```

The operations of one transaction, collected by `Db.txn`'s function. Once `Db.txn` sends
it, the transaction is sealed: any later operation throws {@link TxnClosedError}.

#### `Txn.ops`

```ts
readonly ops: Json[]
```

Queued wire operations accumulated for this transaction.

#### `Txn.attempt`

```ts
readonly attempt: number
```

The number of the run of the function in `Db.txn` (1, 2, ... after each 412): a function
that is run again sees it and must not repeat side effects.

#### `Txn.get`

```ts
get<M>(p: CanGet<M>): Promise<{ model: M; version: bigint }>
```

Read a node now; its version is what `unchangedSince` takes. The read is **not part of the
transaction**: it is the newest version at this moment, and the commit does not depend on it
unless the function gives the version to `unchangedSince` (or uses `updateChecked`, which
does).

#### `Txn.read`

```ts
async read<M>(p: CanGet<M>): Promise<{ model: M; version: bigint }>
```

`get` whose node is part of the transaction: the commit fails with a 412 when the node changed
after this read (`unchangedSince` the version returned, spec `sdk-dsl.md` 3), and `Db.txn` then
runs the function again. What is under the node is not covered: `unchangedSinceAggregate` covers it.

#### `Txn.insert`

```ts
insert<M, N>(c: CanInsert<M, N>, n: NoInfer<N>, o: { position?: Position } = {}): void
```

Queue an insert of `n` into collection `c` in this transaction.

#### `Txn.update`

```ts
update<M, P extends PatchOf<object, object>>(p: CanUpdate<M, P>, patch: NoInfer<P>, g: Guards = {}): Returning<M>
```

An update. `where` (the node as it is), `after` (as the update leaves it), `ifVersion` (it has not
changed since; `scope: "aggregate"`: nor anything below it) and `returning` (`true` or field names:
their values after the update are in `Written.values`) are checked by the server in this transaction
with no read before it (spec native-protocol.md 4.11). A refusal is a `ConditionFailedError` or a
`StaleRecordError`; the condition names are in `conditionName`.

#### `Txn.delete`

```ts
delete<M>(
    p: CanDelete<M>,
    o: { ifExists?: boolean } & Pick<Guards, "where" | "require" | "ifVersion" | "scope"> = {},
  ): void
```

A delete; `where`, `ifVersion` and `scope` as for `update` (a delete has no `after` or `returning`).

#### `Txn.check`

```ts
check<M, W extends object>(p: CanCheck<M, W>, where: NoInfer<W>): void
```

A precondition on field values: the transaction fails with 412 (and is not run again, it
would fail again) when a field differs. Unlike `unchangedSince` it ignores changes of other
fields. Each field is a value or a comparison (`{ ge: 0 }`).

#### `Txn.updateAs`

```ts
updateAs<M, P extends PatchOf<object, object>>(
    p: CanUpdate<M, P>,
    patch: NoInfer<P>,
    name: string,
    field: string,
  ): Bound
```

An update whose `add` of one field is bound to `name` (letters, digits, `_`) for later
operations of this transaction; the new value is `bound.valueIn(answer)`.

#### `Txn.put`

```ts
put<M, N>(c: CanPut<M, N>, n: NoInfer<N>): void
```

An update when the node exists, an insert when it does not (`Written.op` of the transaction's
answer: `ops[i]`).

#### `Txn.insertBound`

```ts
insertBound<M, N>(c: CanInsert<M, N>, b: Bound, n: NoInfer<N>): void
```

An insert whose key (one integer or decimal key part) is a value bound by `updateAs`
earlier in this transaction; the new node's own key part is replaced by it.

#### `Txn.unchangedSince`

```ts
unchangedSince<M>(p: NodePath<M>, v: Version): void
```

The transaction applies only if the node is as it was at version `v` (412 otherwise).

#### `Txn.unchangedSinceAggregate`

```ts
unchangedSinceAggregate<M>(p: NodePath<M>, v: Version): void
```

The transaction applies only if the node **and everything under it** is as it was at version `v`: a
child added, changed or removed since is a change (412). The server refuses it under a profile with
`rows` rules in the aggregate and above 100,000 nodes.

#### `Txn.updateChecked`

```ts
async updateChecked<M, P>(p: CanGet<M> & CanUpdate<M, P>, f: (m: Editable<M, P>) => M | void): Promise<void>
```

Read the node, give its model to `f` to change, and write back the fields `f` changed, on
the condition that the node is unchanged since the read (a 412 runs the transaction again).

`f` may change only what an update can write: the fields the patch type `P` grants (the other
properties of `m` are `readonly`, so `m.status = ...` does not compile when the profile does
not grant it). A change to a key, a path or a child listing cannot be expressed as an update
and throws `RequestRefusedError` instead of being dropped. An optional field set to `null`
(or `undefined`) is cleared; a required one set to `undefined` throws.

### `TXN_RETRIES`

```ts
const TXN_RETRIES: 3
```

How often `txn` runs its function again after a 412.

### `Unique`

```ts
class Unique<R>
```

A lookup through a `unique` index: the node found (with its path), or undefined.

#### `Unique.kind`

```ts
readonly kind: "unique"
```

Discriminant identifying a unique index lookup (`"unique"`).

#### `Unique.index`

```ts
readonly index: string
```

Name of the unique index to query.

#### `Unique.key`

```ts
readonly key: string
```

Encoded lookup key string.

#### `Unique.root`

```ts
readonly root: ModelType<R>
```

Generated root model descriptor used to decode the matching record's root.

### `UPDATE`

```ts
const UPDATE: unique symbol
```

Capability brand symbol for `update` on generated path types.

### `V`

```ts
const V: { str: Conv<string>; int: Conv<number>; big: Conv<bigint>; float: Conv<number>; bool: Conv<boolean>; dec: Conv<Decimal>; date: Conv<PlainDate>; ts: Conv<...>; bytes: Conv<...>; ref<T, K = unknown>(keyOf?: ((r: Ref<...>) => K) | undefined): Conv<...>; oneOf<T extends string>(members: readonly T[]): Conv<...>; }
```

The conversions generated tables name, one per schema type.

### `v2Transport`

```ts
function v2Transport(c: OliviaDbClient | NativeConn | HttpTransport, o?: RequestOptions): V2Transport
```

The requests of the version 2 handle (`Db2` of `@olivia-db/client/v2`), over HTTP or the native protocol.

### `Walk`

```ts
type Walk<T> = AsyncGenerator<T, void, unknown> & {
    readonly oneState: boolean;
};
```

The iteration of `listAll` and `pages`: `oneState` says, at any point and after the end, whether
everything read so far came from one state (OliviaDB/oliviadb#324).

### `WATCH`

```ts
const WATCH: unique symbol
```

Capability brand symbol for `watch` on generated path types.

### `WatchOptions`

```ts
interface WatchOptions {
    from?: string;
    signal?: AbortSignal;
    buffer?: number;
    limit?: number;
    highWaterMark?: number;
    pollMs?: number;
    startedWaitMs?: number;
}
```

Options of a change stream.

### `WatchStarted`

```ts
type WatchStarted<C> = WatchStream<C>;
```

Alias for {@link WatchStream}.

Deprecated: The name of 0.6 for what `watchStarted` returns.

### `WatchStream`

```ts
class WatchStream<C> implements AsyncGenerator<Change<C>, undefined>
```

A change stream (spec sdk-dsl.md 8), opened by `Db.watchStream`, `watchStarted`, `changes` or
the version 2 handle's `changes`: an async iterator of changes that resumes by itself.

Example:

```ts
import type { WatchStream } from "@olivia-db/client/dsl";

async function follow<C>(stream: WatchStream<C>): Promise<void> {
  for await (const change of stream) {
    console.log(change.outcome, change.path, stream.position);
    break;
  }
  await stream.return();
}
```

#### `WatchStream.start`

```ts
start: string | null
```

The position the stream starts after; null until it is open, and when the server did not say.

#### `WatchStream.position`

```ts
position: string | null
```

The position after the last change read (before the first, the start).

#### `WatchStream.startConfirmed`

```ts
get startConfirmed(): boolean
```

`true` once the server has confirmed the stream's starting position.

#### `WatchStream.changes`

```ts
get changes(): this
```

The stream itself (the member of 0.6's `watchStarted`).

#### `WatchStream.next`

```ts
next(): Promise<IteratorResult<Change<C>, undefined>>
```

Read the next change record from the stream, reconnecting automatically on transient errors.

#### `WatchStream.close`

```ts
async close(): Promise<void>
```

Ends the stream; a `next` that waits then ends the iteration.

#### `WatchStream.return`

```ts
async return(): Promise<IteratorResult<Change<C>, undefined>>
```

Close the stream and terminate async iteration normally.

#### `WatchStream.throw`

```ts
async throw(e: unknown): Promise<IteratorResult<Change<C>, undefined>>
```

Close the stream and rethrow `e` to abort async iteration.

### `WatchTypes`

```ts
type WatchTypes = Readonly<Record<string, readonly [
    string,
    ModelType<unknown> | NodeRead
]>>;
```

By type name: the name a change carries and how its node is read.

### `WriteOp`

```ts
type WriteOp = "insert" | "update" | "delete" | "move" | "copy" | "unchanged" | "check" | "read" | (string & {});
```

What an operation of a write did (`results[].op`, spec native-protocol.md 4.11); an op this client
does not know is still a string.

### `Written`

```ts
interface Written {
    version: bigint;
    path?: string;
    values: Json[];
    ops: WriteOp[];
    paths: (string | undefined)[];
    replayed?: boolean;
    resultsOmitted: boolean;
    op?: WriteOp;
}
```

Result returned by a committed write or transaction.

### `year`

```ts
const year: (f: { readonly name: string; }) => string
```

The key `year(field)` of `Db.groupBy`: the field's value cut to the first day of its year, as a date.

Also exported here, listed above: `CanWatch` (`@olivia-db/client/v2`), `declaredCondition` (`@olivia-db/client/v2`), `DeclaredCondition` (`@olivia-db/client/v2`), `Instant` (`@olivia-db/client/model`), `InvalidCursorError` (`@olivia-db/client/model`), `PlainDate` (`@olivia-db/client/model`), `TxnClosedError` (`@olivia-db/client/model`).

## `@olivia-db/client/native`

### `BUSY_RETRY_MS`

```ts
const BUSY_RETRY_MS: 10000
```

How long a request that the server answered 503 `busy` (no worker free; `retryable`, and the
request was not carried out, so a write is safe to send again) is sent again, with a growing
pause of 50 ms up to 1 s (spec `server-limits.md` section 8; as the Python and Java clients do,
OliviaDB/oliviadb#262). See {@link NativeClient.busyRetry}.

### `Change`

```ts
class Change
```

One change record.

#### `Change.toJson`

```ts
toJson(): Json
```

The record as the HTTP change stream's JSON object.

### `CHANGE_BUFFER`

```ts
const CHANGE_BUFFER: 4096
```

How many change frames a change stream keeps for a reader that is not waiting for one
(`highWaterMark` of {@link NativeClient.changes}). The native protocol has no per-stream credit
yet, so a reader that stays behind would grow the client's memory without limit; at the bound
the stream is cancelled and its iteration throws a 503 `change buffer full`, after the frames
already kept (OliviaDB/oliviadb#310).

### `ChangeStream`

```ts
class ChangeStream implements AsyncIterableIterator<Change>
```

A change stream opened by {@link NativeClient.changesStarted}: an async iterator of records.

#### `ChangeStream.start`

```ts
start: string | null
```

The position the stream starts after, as the server fixed it; null when it did not say.

#### `ChangeStream.startConfirmed`

```ts
get startConfirmed(): boolean
```

Whether the server acknowledged the start (`start` is not null).

#### `ChangeStream.next`

```ts
async next(): Promise<IteratorResult<Change>>
```

Await the next change record on the stream; throws {@link UnavailableError} if the connection drops.

#### `ChangeStream.return`

```ts
return(): Promise<IteratorResult<Change>>
```

Close the change stream early and cancel the subscription on the server.

### `CONNECT_TIMEOUT_MS`

```ts
const CONNECT_TIMEOUT_MS: 30000
```

The default time the connection and the handshake of a native connection may take, in
milliseconds: a node that accepts and never answers rejects after this instead of hanging, and
`ReconnectingNativeClient.tcp` goes on to the next node.

### `ConnectOptions`

```ts
interface ConnectOptions {
    token?: string | TokenFunction;
    apiKey?: string;
    tls?: TlsOptions | false;
    timeoutMs?: number | null;
    signal?: AbortSignal;
    retry?: NativeRetry;
}
```

What {@link NativeClient.connect} and {@link ReconnectingNativeClient.connect} take besides the
address.

Example:

```ts
import { NativeClient } from "@olivia-db/client/native";

const client = await NativeClient.connect({
  host: "localhost",
  port: 7655,
  apiKey: "dev-key",
  tls: { caFile: "oliviadb-ca.pem" },
  timeoutMs: 5_000,
});
console.log(client.features());
client.close();
```

### `dateText`

```ts
function dateText(days: number): string
```

`YYYY-MM-DD` of days since 1970-01-01.

### `decimalText`

```ts
function decimalText(unscaled: bigint, scale: number): string
```

A decimal's text with `scale` digits after the point.

### `decodeDescribe`

```ts
function describe(body: Uint8Array): [number, Desc]
```

Decode a native-protocol `DESCRIBE` frame body into `[descriptorId, Desc]`.

### `DEFAULT_CHANGE_CREDIT`

```ts
const DEFAULT_CHANGE_CREDIT: 256
```

The credit a change stream is opened with: the most records the server sends that the reader
has not taken (spec sdk-dsl.md 8, "The consumer's pace is the only flow control").

### `Desc`

```ts
class Desc
```

A type descriptor (spec section 5).

#### `Desc.strs`

```ts
readonly strs: [number, number][]
```

Fixed `string(n)` field spans outside variant cases as `[offset, length]` pairs sorted by offset.

#### `Desc.layout`

```ts
readonly layout: string
```

Layout fingerprint (`sha256:...`) identifying this wire record layout.

#### `Desc.typePath`

```ts
readonly typePath: string
```

Slash-separated schema type path (for example `Customer/Account`).

#### `Desc.bucket`

```ts
readonly bucket: number
```

Internal storage bucket identifier assigned to this node type.

#### `Desc.ordinal`

```ts
readonly ordinal: boolean
```

`true` when nodes of this type allow twins addressed by ordinal.

#### `Desc.key`

```ts
readonly key: KeyPart[]
```

Ordered key part definitions for this node type.

#### `Desc.fixed`

```ts
readonly fixed: number
```

Byte length of the fixed-size section of the binary record layout.

#### `Desc.fields`

```ts
readonly fields: Field[]
```

Field descriptors in wire layout order.

#### `Desc.defaults`

```ts
readonly defaults: [Field, Uint8Array<ArrayBufferLike>][]
```

Default wire values for fields added in newer schema versions.

#### `Desc.children`

```ts
readonly children: Map<number, string>
```

Map from child bucket identifier to child node type name.

#### `Desc.typeName`

```ts
get typeName(): string
```

The node type's name (the last segment of its type path).

#### `Desc.aggregate`

```ts
get aggregate(): string
```

The aggregate's name.

#### `Desc.field`

```ts
field(name: string): Field | undefined
```

A field by name, to read it from nodes of this descriptor.

### `Entry`

```ts
type Entry = {
    node: Node;
} | {
    path: string;
    hitPath: string;
};
```

An entry of a LOOKUP answer: a node, or a record whose root the profile does not show.

### `Field`

```ts
interface Field {
    number: number;
    name: string;
    type: Type;
    tail: boolean;
    offset: number;
    length: number;
    scale: number;
    shown: number;
    presence?: {
        byte: number;
        bit: number;
    };
    caseOf?: {
        disc: number;
        values: string[];
    };
    typeText?: string;
}
```

A field of a descriptor: where it lies in a node's data and whether the caller sees it.

### `KEEPALIVE_MS`

```ts
const KEEPALIVE_MS: 60000
```

How often a quiet connection is kept open with a PING by default, in milliseconds: the server
closes a connection with no frame in either direction for `idle_timeout` (300 s by default;
spec native-protocol.md section 3, "Clients send PING to keep a quiet connection open").

### `KeyPart`

```ts
interface KeyPart {
    name: string;
    type: Type;
    descending: boolean;
}
```

One key part in a native protocol type descriptor.

### `KeyValue`

```ts
type KeyValue = bigint | number | boolean | Uint8Array | string;
```

A key part's value.

### `NativeClient`

```ts
class NativeClient
```

Single-connection client for OliviaDB's multiplexed binary native protocol over TLS or TCP.

Example:

```ts
import { NativeClient } from "@olivia-db/client/native";
const client = await NativeClient.connect({ host: "localhost", port: 7655, apiKey: "dev-key" });
const catalog = await client.catalog();
console.log(catalog);
client.close();
```

#### `NativeClient.timeout`

```ts
timeout(ms: number | null): this
```

How long a request waits for its answer ({@link REQUEST_TIMEOUT_MS}, 30 s, by default; `null`
or 0: without a limit). When it passes the request is cancelled on the server as far as that
is possible and rejects with {@link OutcomeUnknownError} for a request that can change data
(it may have been applied: read before you write again) and {@link UnavailableError} for a
read. A change stream waits for its records without limit.

#### `NativeClient.busyRetry`

```ts
busyRetry(ms: number): this
```

How long a request is sent again while the server answers 503 `busy` ({@link BUSY_RETRY_MS}, 10 s,
by default; 0: not at all, the error is thrown at once). The server did not run such a request, so a
write is sent again as well. Returns the client.

#### `NativeClient.closed`

```ts
get closed(): boolean
```

Whether the connection has ended: no request on it can succeed any more.

#### `NativeClient.keepalive`

```ts
keepalive(ms: number | null): this
```

The keep-alive interval in milliseconds: a PING every `ms` (`null` or 0: never). The default,
`KEEPALIVE_MS`, suits the server's default `idle_timeout` of 300 s; set a shorter one for a
server whose `idle_timeout_ms` is below 60 s. The timer does not keep the process running.

#### `NativeClient.connectTcp`

```ts
static connectTcp(
    host: string,
    port: number,
    scheme: string,
    credential: string | TokenFunction,
    timeoutMs: number | null = CONNECT_TIMEOUT_MS,
    signal?: AbortSignal,
  ): Promise<NativeClient>
```

Connects over plain TCP (the server serves plain text on loopback only, unless configured
otherwise) and authenticates with `scheme` (`token` or `bearer`) and the credential the
HTTP Authorization header would carry. The connection and the handshake take at most `timeoutMs`;
a connection that fails or times out rejects with {@link UnavailableError}, an aborted `signal`
with its reason (the socket is closed).

#### `NativeClient.connectTls`

```ts
static async connectTls(
    host: string,
    port: number,
    scheme: string,
    credential: string | TokenFunction,
    options: TlsOptions = {},
    timeoutMs: number | null = CONNECT_TIMEOUT_MS,
    signal?: AbortSignal,
  ): Promise<NativeClient>
```

Connects over TLS (spec `native-protocol.md` section 1): TLS from the first byte, ALPN
`oliviadb/1` offered and required, the certificate chain verified against the platform's
roots (`tls.getCACertificates("system")`, Node 22.15 and later; earlier Node versions use
Node's own roots) or `options.caFile` / `options.ca`, and the server name
(`options.serverName`, else `host`) verified against the certificate. Other `options` are
passed to `node:tls`. The connection, the TLS handshake and the native handshake take at most
`timeoutMs` (default {@link CONNECT_TIMEOUT_MS}; `null`: without a limit); a connection that fails or
times out rejects with {@link UnavailableError}, and an aborted `signal` rejects with its reason and
closes the socket.

#### `NativeClient.connect`

```ts
static async connect(o: ConnectOptions & { host: string; port: number }): Promise<NativeClient>
```

{@link connectTls} (or with `tls: false` {@link connectTcp}) with named options, the credential
named as `OliviaDbClient` names it.

#### `NativeClient.connectUnix`

```ts
static connectUnix(path: string, scheme: string, credential: string | TokenFunction): Promise<NativeClient>
```

Connects over a Unix socket.

#### `NativeClient.observe`

```ts
observe(o: { traceparent?: TraceparentSource; onRequest?: RequestHook }): this
```

Tracing hooks (OliviaDB/oliviadb#111): `traceparent` (a string, or a function asked for each
request) travels as the request's `traceparent` parameter, so the server's spans are children
of the caller's; `onRequest` is told of each call when it ends (method is the route's name,
`GET`, `TXN`, `BATCH_GET`...; what the hook throws is swallowed).

#### `NativeClient.get`

```ts
get(path: string, params: Record<string, string> = {}, o?: RequestOptions): Promise<Rows>
```

`GET /v1/aggregates/{path}` (a node, `tree=true` with `each`, or a listing page).

#### `NativeClient.lookup`

```ts
lookup(index: string, params: Record<string, string> = {}, o?: RequestOptions): Promise<Rows>
```

`GET /v1/lookup/{index}`.

#### `NativeClient.search`

```ts
search(aggregate: string, body: Json, o?: RequestOptions): Promise<Rows>
```

`POST /v1/search/{aggregate}` with the HTTP body.

#### `NativeClient.txn`

```ts
txn(body: Json, o?: RequestOptions): Promise<[number, Json]>
```

`POST /v1/txn`: the HTTP route's status and answer. A transaction without an idempotency key
gets a transaction handle when the server has `txn.id`; its unknown outcome carries it.

#### `NativeClient.outcome`

```ts
async outcome(txnId: string, o?: RequestOptions): Promise<Outcome>
```

As `OliviaDbClient.outcome`.

#### `NativeClient.count`

```ts
count(lookup: boolean, path: string, params: Record<string, string>, o?: RequestOptions): Promise<[number, Json]>
```

`GET /v1/aggregates/{path}` (`lookup` false) or `GET /v1/lookup/{index}` with `count=true` in
`params`: the JSON answer, a count not being rows on the native protocol (spec
native-protocol.md 4.5, 4.6). A read: it is sent again after a lost connection.

#### `NativeClient.features`

```ts
features(): Promise<readonly string[]>
```

The server's capabilities, as the handshake listed them (`GET /v1/capabilities`).

#### `NativeClient.catalog`

```ts
catalog(o?: RequestOptions): Promise<[number, Json]>
```

`GET /v1/data/catalog` (route `CATALOG`, capability `catalog.native`): the same document.

#### `NativeClient.batchGet`

```ts
batchGet(body: Json, o?: RequestOptions): Promise<[number, Json]>
```

`POST /v1/aggregates:batchGet` (route `BATCH_GET`): several nodes in one snapshot. A read: it
is sent again after a lost connection.

#### `NativeClient.vectorSearch`

```ts
vectorSearch(index: string, body: Json, o?: RequestOptions): Promise<[number, Json]>
```

`POST /v1/vector-search/{index}` (route `VECTOR_SEARCH`, spec `native-protocol.md` 4.1): a read.

#### `NativeClient.proposal`

```ts
proposal(
    method: "GET" | "POST",
    path = "",
    params: Record<string, string> = {},
    body: Json = {},
  ): Promise<[number, Json]>
```

A proposals route (`0x08`, core `docs/proposals.md`): `path` is what follows `/v1/proposals`
(empty, `{id}` or `{id}/approve|reject|withdraw`), `method` GET or POST, `params` the
listing's `status`, `limit`, `after`; the status and the JSON answer.

#### `NativeClient.proposalSubmit`

```ts
async proposalSubmit(reason: string, ops: Json[], expiresIn?: string | number): Promise<Json>
```

Propose a change set (`POST /v1/proposals`); returns the pending proposal.

#### `NativeClient.proposals`

```ts
async proposals(opts: { status?: string; limit?: number; after?: string } = {}): Promise<Json>
```

`GET /v1/proposals`: `{proposals, next}`, oldest first; `next` is the next `after`.

#### `NativeClient.getProposal`

```ts
async getProposal(id: string): Promise<Json>
```

`GET /v1/proposals/{id}`: the operations as differences under the caller's profile.

#### `NativeClient.approveProposal`

```ts
async approveProposal(id: string, reason = ""): Promise<Json>
```

Apply a pending proposal as one transaction; a changed record is 409 `proposal-stale`.

#### `NativeClient.rejectProposal`

```ts
async rejectProposal(id: string, reason: string): Promise<Json>
```

Reject a pending proposal; the reason is required.

#### `NativeClient.withdrawProposal`

```ts
async withdrawProposal(id: string, reason = ""): Promise<Json>
```

The author takes a pending proposal back.

#### `NativeClient.write`

```ts
write(
    method: string,
    path: string,
    body: Json,
    o?: RequestOptions,
    key?: string,
    txnId?: string,
  ): Promise<[number, Json]>
```

`POST`, `PATCH` or `DELETE /v1/aggregates/{path}`: the status and the JSON answer. `key`: the
idempotency key (parameter `idempotency-key`); `txnId`: the write's transaction handle
(parameter `txn-id`), a fresh one when the server has them and there is no key.

#### `NativeClient.find`

```ts
find(type: string, by: string[], key: string[], params: Record<string, string> = {}): Promise<[number, Json]>
```

`GET /v1/find/{type}`: ask a node type (its path, `Customer/Card`) by the value of the
fields `by`; the server chooses the index (no synchronous index of the type that starts with
those fields: 422 `no-index`, never a scan). The status and the JSON of a lookup, whose
`index` names the index used; `params` are those of {@link lookup} (`limit`, `after`, `from`,
`to`, `prefix`, `count`).

#### `NativeClient.layoutGet`

```ts
layoutGet(id: string): Promise<[number, Json]>
```

The numbered fields of a registered writer layout (read scope).

#### `NativeClient.adminLayouts`

```ts
adminLayouts(id = ""): Promise<[number, Json]>
```

List registered layouts, or retrieve one and its sources by id (admin).

#### `NativeClient.aggEraseSubject`

```ts
aggEraseSubject(aggregate: string, subject: string, requestState?: string): Promise<[number, Json]>
```

Irreversibly erase an aggregate subject (admin). It needs the confirmation of another
principal with the admin scope: the first call answers `\[202, {input_required,
request_state}]`; after the other principal confirmed at the URL in it, call again with that
`requestState` to erase.

#### `NativeClient.adminReport`

```ts
async adminReport(which: "stats" | "check"): Promise<[number, Json]>
```

The operator report (stats or check; admin).

#### `NativeClient.memoryIndexPurge`

```ts
memoryIndexPurge(): Promise<[number, Json]>
```

Compact deleted recall-index entries out of the live files (admin).

#### `NativeClient.changes`

```ts
async *changes(
    paths: string[],
    from: string,
    o: { signal?: AbortSignal; highWaterMark?: number; buffer?: number } = {},
  ): AsyncGenerator<Change>
```

The change stream of native aggregates under `paths`, from a position (`start`, `now` or
a record's): its records as they come, until the iteration stops (the stream is then
cancelled). The reader's pace is the flow control: the server sends at most `buffer` records
(default {@link DEFAULT_CHANGE_CREDIT}) that have not been read, and ends a stream that reads
nothing for its `credit_timeout_ms` with 503 `stream-paused` and the position. A server older
than 0.6 does no credit: at most `highWaterMark` frames (default {@link CHANGE_BUFFER}) are
then kept for a reader that is not waiting; when it falls further behind, the iteration yields
the frames kept, then throws `OliviaDbError` 503 `change buffer full` and the stream is
cancelled on the server: open it again from the position of the last change read. This stream
is not resumed; `Db.watchStream` is. The request is sent at the
first `next()`; {@link NativeClient.changesStarted} sends it at once and waits for the
server's acknowledgement.

#### `NativeClient.changesStarted`

```ts
async changesStarted(
    paths: string[],
    from: string,
    o: { signal?: AbortSignal; highWaterMark?: number; buffer?: number } = {},
  ): Promise<ChangeStream>
```

As {@link NativeClient.changes}, opened now: it returns when the server has fixed the
stream's start (`STARTED`, spec native-protocol.md 4, "Starting a change stream"), so a write
made after this resolves is on the stream. `start` is the position the stream starts after;
`null` (and `startConfirmed` false) when the server does not acknowledge (older than 0.6):
the start was then fixed when it first read the log, and a write made right after may fall
before it. Stop with `return()`, the signal, or by leaving a `for await`.

#### `NativeClient.layoutFields`

```ts
layoutFields(id: string): ReadonlyArray<readonly [number, string, string]> | undefined
```

The fields of a writer layout a descriptor of this connection described: \[number, name,
type text] each, the fixed, variant-case and tail fields (spec native-protocol.md 5).

#### `NativeClient.close`

```ts
close(): void
```

Closes the connection: requests in flight and later ones reject ("closed by the client").

#### `NativeClient.unref`

```ts
unref(): this
```

Lets the process end while this connection is open (an open native connection otherwise keeps
Node.js running; the PING timer never did). For command-line tools and tests; {@link ref}
undoes it.

#### `NativeClient.ref`

```ts
ref(): this
```

Keep the Node.js event loop alive while this socket is open (undoes {@link unref}).

### `NativeProtocolError`

```ts
class NativeProtocolError extends OliviaDbError
```

A frame the server sent that this client cannot read (a protocol error).

#### `NativeProtocolError.name`

```ts
override readonly name: string
```

Standard error name (`"NativeProtocolError"`).

### `NativeRetry`

```ts
interface NativeRetry {
    retryForMs?: number;
    retries?: number;
}
```

How long a {@link ReconnectingNativeClient} tries a request again: at least `retryForMs`
(default 15 s) and `retries` (default 3) rounds of the nodes.

### `Node`

```ts
class Node
```

One node of a result: its bytes are views into the frame it came in.

#### `Node.desc`

```ts
readonly desc: Desc
```

Type descriptor describing this node's binary layout and fields.

#### `Node.depth`

```ts
readonly depth: number
```

Depth of this node in a tree result (`0` for the requested root or listing item).

#### `Node.key`

```ts
readonly key: Uint8Array<ArrayBufferLike>
```

The node's own key component, as stored (`path-keys.md`).

#### `Node.lists`

```ts
readonly lists: string[] | undefined
```

The granted child listings (a tree read), by type name.

#### `Node.hit`

```ts
readonly hit: string | undefined
```

LOOKUP: the indexed node's path.

#### `Node.parent`

```ts
readonly parent: string | undefined
```

SEARCH: the parent path of the matched node.

#### `Node.score`

```ts
readonly score: number | undefined
```

SEARCH: relevance score of the matched node, or `undefined` outside search results.

#### `Node.str`

```ts
str(f: Field): string | undefined
```

A string, text, enum member or reference field (fixed strings without their padding);
a masked field's masked text. Undefined: hidden, or not in this node's variant case.

#### `Node.int`

```ts
int(f: Field): bigint | undefined
```

An integer field.

#### `Node.decimal`

```ts
decimal(f: Field): { unscaled: bigint; scale: number } | undefined
```

A decimal field: the unscaled value and the scale.

#### `Node.timestamp`

```ts
timestamp(f: Field): bigint | undefined
```

A timestamp field: microseconds since 1970-01-01T00:00:00Z.

#### `Node.date`

```ts
date(f: Field): number | undefined
```

A date field: days since 1970-01-01.

#### `Node.json`

```ts
json(f: Field): unknown
```

A field's value as the HTTP API's JSON shows it.

#### `Node.keyParts`

```ts
keyParts(): KeyValue[]
```

The node's key parts, decoded from its component (`path-keys.md`, format 2).

#### `Node.ordinal`

```ts
ordinal(): string | undefined
```

The ordinal of a twin, as hexadecimal (`~` in paths).

#### `Node.segment`

```ts
segment(): string
```

The node's level as a path segment (`key,key~ordinal`, percent-encoded).

#### `Node.toJson`

```ts
toJson(parent: string, defaults: boolean): Json
```

The node as the HTTP API's JSON shows it, under `parent` (a path, "" for a root).

### `parseType`

```ts
function parseType(t: string): Type
```

Parse a native protocol descriptor type string (such as `string(40)`, `decimal(9,2)`, `int32`,
or canonical enum/ref JSON) into a {@link Type}. Throws {@link NativeProtocolError} if invalid.

Example:

```ts
import { parseType } from "@olivia-db/client/native";
const t = parseType("decimal(9,2)");
console.log(t.kind);
```

### `ReconnectingNativeClient`

```ts
class ReconnectingNativeClient
```

Auto-reconnecting wrapper around {@link NativeClient} that fails over across HA nodes and retries
reads and idempotent writes after transport drops.

Example:

```ts
import { ReconnectingNativeClient } from "@olivia-db/client/native";
const client = await ReconnectingNativeClient.connect({
  nodes: ["localhost:7655"],
  apiKey: "dev-key",
});
const [status] = await client.catalog();
console.log(status);
client.close();
```

#### `ReconnectingNativeClient.connect`

```ts
static connect(o: Omit<ConnectOptions, "signal"> & { nodes: string[] }): ReconnectingNativeClient
```

{@link tls} (or with `tls: false` {@link tcp}) with named options.

#### `ReconnectingNativeClient.tcp`

```ts
static tcp(
    nodes: string[],
    scheme: string,
    credential: string | TokenFunction,
    timeoutMs: number | null = CONNECT_TIMEOUT_MS,
    retry: NativeRetry = {},
  ): ReconnectingNativeClient
```

Plain TCP to `nodes` (`host:port` each), tried in order, the one that answered last first. A node
that does not connect and answer the handshake within `timeoutMs` is given up and the next tried.

#### `ReconnectingNativeClient.tls`

```ts
static tls(
    nodes: string[],
    scheme: string,
    credential: string | TokenFunction,
    options: TlsOptions = {},
    timeoutMs: number | null = CONNECT_TIMEOUT_MS,
    retry: NativeRetry = {},
  ): ReconnectingNativeClient
```

{@link tcp} over TLS ({@link NativeClient.connectTls}): `options` as there (a CA file, the server
name), each node within `timeoutMs` for the connection, the TLS handshake and the native one.

#### `ReconnectingNativeClient.closed`

```ts
get closed(): boolean
```

Whether {@link close} was called: a reconnecting client is otherwise never closed.

#### `ReconnectingNativeClient.connection`

```ts
async connection(): Promise<NativeClient>
```

The connection requests go through now, made when there is none or it has ended, and before the
token of the current one ends.

#### `ReconnectingNativeClient.onReconnected`

```ts
onReconnected(hook: ReconnectHook): this
```

Told each time this client connects (again) or fails to (OliviaDB/oliviadb#111): the first
connect, one after the connection ended, one that failed.

#### `ReconnectingNativeClient.observe`

```ts
observe(o: { traceparent?: TraceparentSource; onRequest?: RequestHook }): this
```

Tracing hooks for every connection of this client, see {@link NativeClient.observe}.

#### `ReconnectingNativeClient.streamRefused`

```ts
streamRefused(stream: ChangeStream): Promise<boolean>
```

After the server ended `stream` with 401: whether the token function gives another token, so that
the stream can be opened again from its position.

#### `ReconnectingNativeClient.get`

```ts
get(path: string, params: Record<string, string> = {}, o?: RequestOptions): Promise<Rows>
```

Read a node or listing at `path`, reconnecting on retryable failures ({@link NativeClient.get}).

#### `ReconnectingNativeClient.lookup`

```ts
lookup(index: string, params: Record<string, string> = {}, o?: RequestOptions): Promise<Rows>
```

Query secondary index `index`, reconnecting on retryable failures ({@link NativeClient.lookup}).

#### `ReconnectingNativeClient.find`

```ts
find(type: string, by: string[], key: string[], params: Record<string, string> = {}): Promise<[number, Json]>
```

Find nodes of `type` by indexed fields `by` and `key`, reconnecting on retryable failures ({@link NativeClient.find}).

#### `ReconnectingNativeClient.search`

```ts
search(aggregate: string, body: Json, o?: RequestOptions): Promise<Rows>
```

Full-text search `aggregate`, reconnecting on retryable failures ({@link NativeClient.search}).

#### `ReconnectingNativeClient.txn`

```ts
txn(body: Json, o?: RequestOptions): Promise<[number, Json]>
```

Run a transaction over the native protocol; resends after a lost answer only when `body.idempotency_key` is set.

#### `ReconnectingNativeClient.outcome`

```ts
outcome(txnId: string, o?: RequestOptions): Promise<Outcome>
```

As `OliviaDbClient.outcome`.

#### `ReconnectingNativeClient.count`

```ts
count(lookup: boolean, path: string, params: Record<string, string>, o?: RequestOptions): Promise<[number, Json]>
```

`count=true` read of a listing or (`lookup`) an index, as {@link NativeClient.count}; a read, sent again on a new connection.

#### `ReconnectingNativeClient.features`

```ts
features(): Promise<readonly string[]>
```

As {@link NativeClient.features}.

#### `ReconnectingNativeClient.catalog`

```ts
catalog(o?: RequestOptions): Promise<[number, Json]>
```

As {@link NativeClient.catalog}.

#### `ReconnectingNativeClient.batchGet`

```ts
batchGet(body: Json, o?: RequestOptions): Promise<[number, Json]>
```

Batch-read up to 100 paths, reconnecting on retryable failures ({@link NativeClient.batchGet}).

#### `ReconnectingNativeClient.vectorSearch`

```ts
vectorSearch(index: string, body: Json, o?: RequestOptions): Promise<[number, Json]>
```

Run a vector search on `index`, reconnecting on retryable failures ({@link NativeClient.vectorSearch}).

#### `ReconnectingNativeClient.write`

```ts
write(
    method: string,
    path: string,
    body: Json,
    o?: RequestOptions,
    key?: string,
    txnId?: string,
  ): Promise<[number, Json]>
```

Send a single-node write over the native protocol; resends after a lost answer only when `key` is set.

#### `ReconnectingNativeClient.changes`

```ts
async *changes(
    paths: string[],
    from: string,
    o: { signal?: AbortSignal; highWaterMark?: number; buffer?: number } = {},
  ): AsyncGenerator<Change>
```

The change stream on one connection: it does not resume on another after a restart
(`Db.watchStream` does).

#### `ReconnectingNativeClient.changesStarted`

```ts
async changesStarted(
    paths: string[],
    from: string,
    o: { signal?: AbortSignal; highWaterMark?: number; buffer?: number } = {},
  ): Promise<ChangeStream>
```

{@link NativeClient.changesStarted} on the current connection, connecting first if needed.

#### `ReconnectingNativeClient.layoutFields`

```ts
layoutFields(id: string): ReadonlyArray<readonly [number, string, string]> | undefined
```

Return cached `[number, name, type]` tuples for writer layout `id`, or `undefined` if unknown.

#### `ReconnectingNativeClient.close`

```ts
close(): void
```

Closes the connection; later requests reject with {@link UnavailableError}.

#### `ReconnectingNativeClient.unref`

```ts
unref(): this
```

Lets the process end while the connection is open; see {@link NativeClient.unref}.

#### `ReconnectingNativeClient.ref`

```ts
ref(): this
```

Keep the Node.js event loop alive while the connection is open (undoes {@link unref}).

### `REQUEST_TIMEOUT_MS`

```ts
const REQUEST_TIMEOUT_MS: 30000
```

The default time a request waits for its answer, in milliseconds.

### `Rows`

```ts
class Rows
```

A read's answer: its frames as received, nodes read from them on demand.

#### `Rows.frames`

```ts
frames: [Uint8Array<ArrayBufferLike>, Descs][]
```

Raw native-protocol result frames paired with the descriptor table active when each frame arrived.

#### `Rows.version`

```ts
version: bigint | undefined
```

Store version at which this result was read, if reported by the server.

#### `Rows.next`

```ts
next: string | undefined
```

A listing page's `after` for the next page.

#### `Rows.base`

```ts
base: string
```

The path of the depth-0 nodes' parent.

#### `Rows.appliedThrough`

```ts
appliedThrough: { through: bigint; caughtUp: boolean; } | undefined
```

Standby replication progress `{ through, caughtUp }` when reading from a replica, or `undefined`.

#### `Rows.tokens`

```ts
tokens: bigint | undefined
```

Estimated token count of the returned result when requested, or `undefined`.

#### `Rows.cuts`

```ts
cuts: Record<string, string>
```

The listings a tree read's `each` cut, by canonical path, with the `next` that continues
each; empty: nothing was cut.

#### `Rows.entries`

```ts
*entries(): Generator<Entry>
```

Every entry (node, or LOOKUP's path-only entry) in order.

#### `Rows.nodes`

```ts
nodes(): Node[]
```

The nodes, in order (pre-order for a tree).

#### `Rows.toJson`

```ts
toJson(listing: boolean): Json
```

The answer as the HTTP API's JSON for a GET of a node (`listing` false) or a listing.
`toJson(false)` of a listing's answer is a `TypeError`.

### `timestampText`

```ts
function timestampText(us: bigint): string
```

`YYYY-MM-DDTHH:MM:SS.ffffffZ` of microseconds since the epoch.

### `TlsOptions`

```ts
interface TlsOptions extends tls.ConnectionOptions {
    caFile?: string;
    serverName?: string;
}
```

TLS settings of `NativeClient.connectTls`, besides the options of `node:tls`.

### `trimmed`

```ts
function trimmed(desc: Desc, data: Uint8Array): Array<[number, number, number, number]>
```

Where a value's trimmed fixed strings are (spec section 6.3).

### `Type`

```ts
type Type = {
    kind: "string" | "date" | "timestamp" | "bool" | "float64" | "text" | "ref";
} | {
    kind: "bytes";
    length: number;
} | {
    kind: "int";
    signed: boolean;
} | {
    kind: "decimal";
    scale: number;
} | {
    kind: "enum";
    members: Array<[
        string,
        string
    ]>;
};
```

A logical type of a field or key part (`schema.md` 4.1).

## `@olivia-db/client/schema`

### `aggregate`

```ts
function aggregate<const O extends AggregateOptions>(name: string, options: O): Node<O>
```

Declare a root aggregate node type for a code-first {@link Schema}.

Example:

```ts
import { aggregate, f, k, schema, t } from "@olivia-db/client/schema";
const Shelf = aggregate("Shelf", {
  key: [k("id", t.string(16))],
  fields: { label: f(1, t.string(40)) },
});
const text: string = schema("demo", 1, { aggregates: [Shelf] }).olv();
console.log(text);
```

### `AggregateOptions`

```ts
interface AggregateOptions extends NodeOptions {
    root?: string;
    ordered?: boolean;
    duplicate?: boolean;
    subject?: string;
    history?: string;
}
```

Options for a root aggregate declared with {@link aggregate}.

### `child`

```ts
function child<const O extends ChildOptions>(name: string, options: O): Node<O>
```

Declare a child node type nested under a parent aggregate or child.

### `childNodes`

```ts
function childNodes(n: Node): readonly Node[]
```

The child node types of a node, whichever way they were written.

### `ChildOptions`

```ts
interface ChildOptions extends NodeOptions {
    unique?: boolean;
    duplicate?: boolean;
    ordered?: boolean;
}
```

Options for a child node type declared with {@link child}.

### `condition`

```ts
function condition(expression: string, options: { raises?: ExceptionClass } = {}): ConditionDef
```

Declare a named node condition (`condition NAME: [after] EXPRESSION`) with optional custom error class.

### `ConditionDef`

```ts
interface ConditionDef {
    expression: string;
    raises?: ExceptionClass;
}
```

A condition a node type declares (`condition NAME: [after] EXPRESSION`, `schema.md` 4.13).

### `discriminatorType`

```ts
function discriminatorType(cases: Record<string, { code: string }>): string
```

The enum type of a discriminator: its members and their stored codes.

### `ExceptionClass`

```ts
type ExceptionClass = new (refusal: import("./model.ts").Refusal) => Error;
```

Constructor for a domain exception built from a server {@link Refusal}.

### `f`

```ts
function f<T>(type: Declared<T>, options: FieldOptions & {
    optional: true;
}): Field<T | null>;
function f<T>(type: Declared<T>, options?: FieldOptions): Field<T>;
function f<T>(number: number, type: Declared<T>, options: FieldOptions & {
    optional: true;
}): Field<T | null>;
function f<T>(number: number, type: Declared<T>, options?: FieldOptions): Field<T>;
```

A field: `f(type)`, its number kept in the schema's lock file, or `f(number, type)` with the
number written (its identity, never reused for another type).

### `Field`

```ts
interface Field<T = unknown> extends FieldOptions {
    number?: number;
    type: string;
    codec?: ValueType<unknown>;
    readonly __oliviadbValue?: T;
}
```

A declared field definition produced by {@link f}.

### `FieldOptions`

```ts
interface FieldOptions {
    pii?: boolean | string;
    label?: string;
    description?: string;
    optional?: boolean;
    renamedFrom?: string | string[];
}
```

Metadata and evolution options for a declared schema field.

### `Index`

```ts
interface Index {
    name: string;
    on: Node;
    fields: string[];
    unique?: boolean;
    async?: boolean;
    raises?: ExceptionClass;
}
```

A secondary index declaration included in a code-first {@link Schema}.

### `k`

```ts
function k<const N extends string, T>(
  name: N,
  type: Declared<T>,
  options: { desc?: boolean } = {},
): KeyPart<N, T>
```

A key part; `desc` sorts it newest first.

### `KeyPart`

```ts
interface KeyPart<N extends string = string, T = unknown> {
    name: N;
    type: string;
    desc: boolean;
    codec?: ValueType<unknown>;
    readonly __oliviadbValue?: T;
}
```

A declared key part definition produced by {@link k}.

### `Node`

```ts
interface Node<O extends NodeOptions = AggregateOptions & ChildOptions> {
    kind: "aggregate" | "child";
    name: string;
    options: AggregateOptions & ChildOptions;
    readonly __oliviadbOptions?: O;
}
```

A declared aggregate or child node in a code-first {@link Schema}.

### `NodeOptions`

```ts
interface NodeOptions {
    key?: readonly KeyPart[];
    fields?: Record<string, Field>;
    children?: readonly Node[] | Record<string, Node>;
    removed?: string[];
    conditions?: Record<string, ConditionDef>;
    version?: string;
    discriminator?: string;
    discriminatorNumber?: number;
    cases?: Record<string, {
        code: string;
        fields: Record<string, Field>;
    }>;
    notFound?: ExceptionClass;
    alreadyExists?: ExceptionClass;
}
```

Common declaration options shared by root aggregates and child node types.

### `Profile`

```ts
interface Profile {
    name: string;
    service?: string;
    agent?: string;
    settings?: string[];
    grants: string[];
}
```

An access profile declaration granting operations to a service or agent principal.

### `schema`

```ts
function schema(
  name: string,
  version: number,
  parts: { aggregates: Node[]; indexes?: Index[]; profiles?: Profile[] },
): Schema
```

A schema file's contents: `aggregates`, `indexes` and `profiles` in the order written.

### `Schema`

```ts
interface Schema {
    name: string;
    version: number;
    aggregates: Node[];
    indexes: Index[];
    profiles: Profile[];
    olv(): string;
}
```

A complete code-first schema definition that renders canonical `.olv` text via {@link Schema.olv}.

Example:

```ts
import { aggregate, child, f, k, schema, t } from "@olivia-db/client/schema";

const Order = child("Order", { key: [k("seq", t.int64)], unique: true, fields: { total: f(t.decimal(18, 2)) } });
const Customer = aggregate("Customer", {
  key: [k("id", t.string(12))],
  history: "7y",
  fields: { name: f(t.string(80)) },
  children: [Order],
});
const s = schema("shop", 1, { aggregates: [Customer] });
console.log(s.olv());
```

### `SchemaError`

```ts
class SchemaError extends Error
```

A schema definition is invalid (duplicate field number, unknown type, stray index target, etc.).

### `t`

```ts
const t: { readonly string: (n: number, collation?: string | undefined) => TypeText<string>; readonly text: TypeText<string>; readonly int8: TypeText<number>; ... 14 more ...; readonly ref: <T = unknown>(path: string, onDelete?: "keep" | ... 2 more ... | undefined) => TypeText<...>; }
```

Types of the schema language, as the text writes them.

### `TypeText`

```ts
type TypeText<T = unknown> = string & {
    readonly __oliviadbValue?: T;
};
```

The text of a schema type, carrying the TypeScript type of its values (used by `./model`).

### `value`

```ts
function value<W, T>(type: TypeText<W>, from: (stored: W) => T, to: (value: T) => W): ValueType<T, W>
```

Wrap a schema scalar type `type` with custom `from`/`to` conversions for an application value type.

### `ValueType`

```ts
interface ValueType<T, W = unknown> {
    type: TypeText<W>;
    from(stored: W): T;
    to(value: T): W;
}
```

A value of the application's own type, stored as `type` (`f(value(t.string(12), from, to))`).

## `@olivia-db/client/schema/tools`

### `deployDev`

```ts
function deployDev(s: Schema, target: string, options: { oliviadb?: string } = {}): boolean
```

DEVELOPMENT ONLY. Writes the schema to `target` (the file a development server names as its
`schema`) when `OLIVIADB_DEV_AUTO_DEPLOY=1` is set and the plan against the file already there
has no breaking change; throws DeployRefused otherwise. Returns whether it wrote.
Production goes through `oliviadb schema plan` and a reviewed deploy.

### `DeployRefused`

```ts
class DeployRefused extends Error
```

`plan` refused the change, or the development deploy is off.

### `DEV_DEPLOY_ENV`

```ts
const DEV_DEPLOY_ENV: "OLIVIADB_DEV_AUTO_DEPLOY"
```

The variable that switches the development-only deploy on.

### `main`

```ts
async function main(argv: string[]): Promise<number>
```

The command line: returns the exit code (0 ok, 1 failure, 2 usage, 3 schema/plan refused).

### `plan`

```ts
function plan(s: Schema, deployed: string, oliviadb?: string): { code: number; text: string }
```

`oliviadb schema plan` of the schema against a deployed file or store: exit code and text.

Example:

```ts
import { schema } from "@olivia-db/client/schema";
import { plan } from "@olivia-db/client/schema/tools";
const s = schema("app", 1, { aggregates: [] });
const res = plan(s, "deployed.olv");
console.log(res.code, res.text);
```

## `@olivia-db/client/testing`

### `CONTAINER_LABEL`

```ts
const CONTAINER_LABEL: "org.olivia-db.testing"
```

Label attached to every container created by {@link OliviaDbContainer} (OliviaDB/oliviadb#956).
Reaping only ever inspects containers carrying this label.

### `ContainerOptions`

```ts
interface ContainerOptions {
    schema?: string;
    tenant?: string;
    startupTimeoutSeconds?: number;
    ephemeral?: boolean;
    ports?: {
        http: number;
        native: number;
    };
    portRange?: {
        from: number;
        to: number;
    };
    name?: string;
}
```

Configuration options for {@link OliviaDbContainer}.

### `DEFAULT_BATCH_SIZE`

```ts
const DEFAULT_BATCH_SIZE: 16
```

Operations per transaction of `loadNdjson` (the server's default `txn scope cross` bound).

### `loadNdjson`

```ts
async function loadNdjson(
  client: OliviaDbClient,
  fixture: string,
  batchSize: number = DEFAULT_BATCH_SIZE,
): Promise<number>
```

Seeds an NDJSON fixture (a path, or the text itself when it holds a newline or starts with
`{`) through `POST /v1/txn`, one atomic transaction per `batchSize` operations, so
the data passes the schema's checks and the profile's grants as production writes do. Under
`txn scope aggregate` a transaction may write one aggregate record only: a batch of several
roots is refused (403, nothing applied) and is then sent as one transaction for each run of the
same root. A refused transaction applies none of its operations and rejects with an error naming
its first line. Resolves to the number of operations applied.

### `ndjsonOperations`

```ts
function ndjsonOperations(text: string): { line: number; op: Record<string, unknown> }[]
```

The operations of an NDJSON fixture with their line numbers: one JSON object per line; blank
lines and lines that start with `#` are skipped.

### `OliviaDbContainer`

```ts
class OliviaDbContainer
```

Docker-backed OliviaDB server for integration tests, providing pre-trusted HTTP and native clients,
multi-tenant JWT sessions, schema restarts, and CLI execution.

Example:

```ts
import { OliviaDbContainer } from "@olivia-db/client/testing";

const box = new OliviaDbContainer("ghcr.io/oliviadb/oliviadb:0.7.1", { ephemeral: true });
box.addKey("app", { attrs: { branch: "B1" } });
await box.start();
try {
  const http = box.http("app");
  console.log(box.httpUrl, Boolean(http));
} finally {
  await box.stop();
}
```

#### `OliviaDbContainer.tenant`

```ts
readonly tenant: string
```

Default tenant identifier configured for keys in this container (default `"test"`).

#### `OliviaDbContainer.image`

```ts
readonly image: string
```

Docker image name and tag launched by this container.

#### `OliviaDbContainer.jwtClaims`

```ts
jwtClaims(...names: string[]): this
```

Attribute names the test JWT issuer forwards to the server's row predicates for `freshTenant`
sessions (the attributes of `addKey` are included). Configuration: give them before `start()`.

#### `OliviaDbContainer.addKey`

```ts
addKey(
    principal: string,
    o: {
      attrs?: Record<string, string>;
      tenant?: string;
      scopes?: string[];
      /** @deprecated since 0.6.0: use `scopes`. */
      profiles?: string[];
    } = {},
  ): string
```

A random key for a principal; returns it. Keys are configuration: add them before `start()`.

#### `OliviaDbContainer.key`

```ts
key(principal: string): string
```

Return the generated API key secret for `principal`. Throws `Error` if unknown.

#### `OliviaDbContainer.ephemeral`

```ts
ephemeral(): this
```

Runs the server in its ephemeral mode for faster tests: the store is a temporary directory inside the
container, not synced to disk and thrown away when the server ends. Needs OliviaDB 0.6.0 or newer
(`start()` fails with the server's log otherwise). Data does not survive a restart, so `restartWith` is
refused; use a normal container for tests of a schema's evolution. Give it before `start()`.

#### `OliviaDbContainer.ports`

```ts
ports(http: number, native: number): this
```

Publishes the HTTP and the native port on these host ports (on 127.0.0.1) instead of random ones. Give it
before `start()`.

#### `OliviaDbContainer.portRange`

```ts
portRange(from: number, to: number): this
```

Picks both host ports at random from `[from, to)` instead of from 20000-29999. Give it before `start()`.

#### `OliviaDbContainer.name`

```ts
name(name: string): this
```

Names the Docker container (`docker create --name`). Give it before `start()`.

#### `OliviaDbContainer.createArgs`

```ts
createArgs(http: number, native: number): string[]
```

The arguments of `docker create` for these host ports.

#### `OliviaDbContainer.config`

```ts
config(): string
```

The configuration file's text (keys as digests).

#### `OliviaDbContainer.start`

```ts
async start(): Promise<this>
```

Create and start the container, wait until `/readyz` returns 200, and copy out the TLS CA certificate.

#### `OliviaDbContainer.restartWith`

```ts
async restartWith(schema?: string): Promise<this>
```

Stops the server, replaces the schema (none given: the same file is read again) and starts it
on the same data directory, ports and keys; resolves when it is ready.

#### `OliviaDbContainer.stop`

```ts
stop(): void
```

Remove the container, its anonymous volumes, and the temporary certificate directory. Safe to call twice.

#### `OliviaDbContainer.caFile`

```ts
get caFile(): string
```

The server's certificate (PEM file), the trust anchor of `http()` and `connect()`.

#### `OliviaDbContainer.httpUrl`

```ts
get httpUrl(): string
```

Base HTTPS URL of the container's network API (`https://localhost:<port>`).

#### `OliviaDbContainer.nativePort`

```ts
get nativePort(): number
```

Host TCP port mapped to the container's native TLS listener.

#### `OliviaDbContainer.http`

```ts
http(principal: string, options: Partial<ClientOptions> = {}): OliviaDbClient
```

Create an {@link OliviaDbClient} authenticated as `principal` and trusting the container's certificate.

#### `OliviaDbContainer.connect`

```ts
connect(principal: string): Promise<NativeClient>
```

Open a TLS {@link NativeClient} authenticated as `principal`.

#### `OliviaDbContainer.loadNdjson`

```ts
async loadNdjson(principal: string, fixture: string, batchSize = DEFAULT_BATCH_SIZE): Promise<number>
```

Seeds an NDJSON fixture as `principal` (see `loadNdjson`); resolves to the operations applied.

#### `OliviaDbContainer.freshTenant`

```ts
freshTenant(principal: string, o: { attrs?: Record<string, string>; profiles?: string[] } = {}): TenantSession
```

A session of a brand-new tenant (`test-1`, `test-2`, ...) for one test, without a new key in
the configuration or a restart: a bearer JWT signed by this container's own test key (the
server trusts it through its `jwt` configuration). Attribute names beyond those of `addKey`
must be declared with `jwtClaims` before `start()`.

#### `OliviaDbContainer.tenantSession`

```ts
tenantSession(
    tenant: string,
    principal: string,
    o: { attrs?: Record<string, string>; profiles?: string[] } = {},
  ): TenantSession
```

A session of a named tenant (a bearer JWT; see `freshTenant`).

#### `OliviaDbContainer.cli`

```ts
cli(...args: string[]): { status: number; stdout: string; stderr: string }
```

Runs `oliviadb ARGS...` in the container.

#### `OliviaDbContainer.logs`

```ts
logs(): string
```

Return the last 50 lines of container stdout and stderr, or `""` when not started.

### `OliviaDbServer`

```ts
class OliviaDbServer
```

An `oliviadb-server` process in its ephemeral mode, for tests on a machine without Docker or where the
Docker daemon is the slow part (OliviaDB/oliviadb#119): the store is a temporary directory (nothing is
synced), the server is ready in a fraction of a second, and `stop()` stops it and removes the directory.
It has the connection side of `OliviaDbContainer` (`http()`, `connect()`, `caFile`, `httpUrl`, `nativePort`,
`key`) for one tenant (`test`) and one principal. `openssl` on the path makes the test certificate.

Example:

```ts
import { OliviaDbServer } from "@olivia-db/client/testing";
const srv = await OliviaDbServer.start({ name: "ledger-it-1", schema: "bank.olv" });
try {
  const http = srv.http();
  console.log(srv.httpUrl, Boolean(http));
} finally {
  await srv.stop();
}
```

#### `OliviaDbServer.key`

```ts
readonly key: string
```

Generated API key secret for the test principal.

#### `OliviaDbServer.start`

```ts
static async start(options: ServerOptions = {}): Promise<OliviaDbServer>
```

Generate a self-signed TLS certificate, spawn the ephemeral server binary, and wait until both ports listen.

#### `OliviaDbServer.httpUrl`

```ts
get httpUrl(): string
```

Base HTTPS URL of the server's network API (`https://localhost:<port>`).

#### `OliviaDbServer.nativePort`

```ts
get nativePort(): number
```

TCP port of the server's native TLS listener.

#### `OliviaDbServer.caFile`

```ts
get caFile(): string
```

The server's certificate (PEM file), the trust anchor of `http()` and `connect()`.

#### `OliviaDbServer.http`

```ts
http(options: Partial<ClientOptions> = {}): OliviaDbClient
```

Create an {@link OliviaDbClient} connected to this server and trusting its certificate.

#### `OliviaDbServer.connect`

```ts
connect(): Promise<NativeClient>
```

Open a TLS {@link NativeClient} connected to this server.

#### `OliviaDbServer.stop`

```ts
async stop(): Promise<void>
```

Stops the server and removes its directory; safe to call twice.

### `reapDeadContainers`

```ts
function reapDeadContainers(): string[]
```

Removes containers carrying `org.olivia-db.testing=<host>/<pid>-<hex>` of this host whose
owning test process is no longer alive. Containers without that label are never touched.

### `serverConfig`

```ts
function serverConfig(
  httpPort: number,
  nativePort: number,
  key: string,
  options: Pick<ServerOptions, "principal" | "scopes" | "profiles"> & { schema?: boolean } = {},
): string
```

The configuration `OliviaDbServer` writes: the ephemeral store, one key (as a digest) of one tenant.

### `ServerOptions`

```ts
interface ServerOptions {
    binary?: string;
    schema?: string;
    name?: string;
    portRange?: {
        from: number;
        to: number;
    };
    principal?: string;
    scopes?: string[];
    profiles?: string[];
    readyTimeoutMs?: number;
}
```

Configuration options for {@link OliviaDbServer}.

### `TenantSession`

```ts
class TenantSession
```

A tenant of its own, authenticated by a bearer JWT of the container's test issuer.

#### `TenantSession.tenant`

```ts
readonly tenant: string
```

Isolated tenant identifier issued for this session.

#### `TenantSession.principal`

```ts
readonly principal: string
```

Principal name encoded in the session's bearer JWT.

#### `TenantSession.token`

```ts
readonly token: string
```

Signed ES256 bearer JWT accepted by the container's test JWKS.

#### `TenantSession.http`

```ts
http(options: Partial<ClientOptions> = {}): OliviaDbClient
```

Create an {@link OliviaDbClient} authenticated with this tenant session's bearer JWT.

#### `TenantSession.connect`

```ts
connect(): Promise<NativeClient>
```

Open a TLS {@link NativeClient} authenticated with this tenant session's bearer JWT.

#### `TenantSession.loadNdjson`

```ts
async loadNdjson(fixture: string, batchSize = DEFAULT_BATCH_SIZE): Promise<number>
```

Seeds an NDJSON fixture into this tenant (see `loadNdjson`).
