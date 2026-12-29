<!-- SPDX-License-Identifier: Apache-2.0 -->
# TypeScript: errors

Name the exception your application wants for a refusal where the model declares it; everything else
is an error of the client.

| Refusal | Declared on |
|---|---|
| the node is not there | `notFound` of `aggregate` or `child` |
| the node exists already | `alreadyExists` |
| a unique index holds the key | `raises` of the index |
| a declared condition is false | `condition(.., { raises })` |
| a check of this call is false | `tx.check(target, condition, { raises })` |

The exception is built from a `Refusal`: `kind`, `address`, `index`, `condition`, `cause`.

## The model's errors (`@olivia-db/client/model`)

| Error | When | What to do |
|---|---|---|
| `ConcurrentUpdate` | a node changed under `save`, `update`, `delete` or a read | read again and apply the change again; `runTxn` does it |
| `StaleEntity` | `save` or `delete` of an object this `EntityDb` did not read, or out of date | read it again |
| `NotLoaded` | a field or collection the read did not give | fetch it |
| `ReadAfterWrite` | a read after the first write of a transaction | read first |
| `DuplicateWrite` | a second `save` of one node in a run | change once, save once |
| `AlreadyCommitted` | your idempotency key has a stored result | treat it as done |
| `OutcomeUnknown` | a write was sent and no answer came | ask `db.txnResult(e.key)`, or read; never assume it failed |
| `receipt.value` throws a decode error | the change **is committed**; only the value the server returned cannot be read | do not repeat the change; fix the model, then read the object again |

A text that is not a cursor of the listing it is given to (made up, cut, changed, or of another
listing) is `InvalidCursorError` (a `DecodeError`, status 400) before anything is sent: answer 400 where you take cursors from
a request. See [A page cursor as text](repositories.md#a-page-cursor-as-text).

## The client's errors (`@olivia-db/client`)

All extend `OliviaDbError` (`status`, `type`, `detail`, `retryable`, `problem`).

| Error | Answer | What to do |
|---|---|---|
| `NotFoundError` | 404 | the node, the type or the key of a request is not there |
| `DuplicateKeyError`, `UniqueViolationError`, `ReferencedError` | 409 | the node exists; a unique index; a reference blocks a delete |
| `IdempotencyConflictError` | 409 | a key names one request |
| `ConditionFailedError`, `PreconditionFailedError` | 412 | a declared condition; a check |
| `AuthenticationError`, `ForbiddenError` | 401, 403 | the key or token; the profile |
| `InvalidRequestError`, `NotSupportedError` | 400, 422 | the request; the server's version |
| `TooLargeError` | 413 | a smaller transaction |
| `UnavailableError`, `RateLimitedError` | 429, 503, or never sent | not done: the client sends it again itself |
| `OutcomeUnknownError` | 504, or no answer to a sent write | read before writing again |
| `GoneError` | 410 | older than the history kept |

## Decimal errors

`Decimal.parse`, the arithmetic and `rescale` throw `DecodeError` (exported by
`@olivia-db/client/dsl`, an `OliviaDbError`): text that is not a number, a result of more than 63
digits, or a `rescale(.., "exact")` that would drop a digit that is not zero.

## When the server is not there at start

`EntityDb.open` asks the server first. When it does not answer, the call fails after the client's retries with
`UnavailableError`: let the start of your service fail, or try again there.

`OutcomeUnknown` of `@olivia-db/client/model` is an `OutcomeUnknownError`: the model throws it for its own writes, with the key. Catch `OutcomeUnknownError` to handle both.

## What the client refuses before sending

* A key part with no text: `InvalidRequestError`. A path with an empty key would name a listing instead of a node.
* A page cursor that is not one: `InvalidCursorError` (status 400). A web service answers 400.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, declare our business refusals as exceptions on the OliviaDB
    model and map them to HTTP responses in one place. Write a test that provokes each one and show me
    the responses.
    ```
