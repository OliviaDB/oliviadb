<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: errors

Name the exception your application wants for a refusal where the model declares it; everything else
is an error of the client library.

## Your exceptions

| Refusal | Declared on |
|---|---|
| the node is not there | `@olv.aggregate(not_found=X)`, `@olv.child(P, not_found=X)` |
| the node exists already | `already_exists=X` on the same marks |
| a unique index holds the key | `olv.Index(.., raises=X)` |
| a declared condition is false | `olv.condition(.., raises=X)` |
| a check of this call is false | `tx.check(target, condition, raises=X)` |

`X` is built from a `Refusal`: `kind` (`not_found`, `already_exists`, `unique_index`, `condition`,
`check`), `address`, `index`, `condition` and `cause`.

A text that is not a cursor of the listing it is given to (made up, cut, changed, or of another
listing) is `InvalidCursorError` (an `InvalidRequestError` and a `ValueError`, status 400) before anything is sent: answer 400 where you take cursors from
a request. See [A page cursor as text](repositories.md#a-page-cursor-as-text).

## The model's errors (`oliviadb.model`)

| Exception | When | What to do |
|---|---|---|
| `ConcurrentUpdate` | a node changed under `save`, `update`, `delete` or a read | read again and apply the change again; in `run_txn` the SDK does it |
| `StaleEntity` | `save` or `delete` of an object this `EntityDb` did not read, or whose values are out of date | read it again |
| `NotLoaded` | a field or collection the read did not give; a receipt read before the commit | fetch it |
| `ReadAfterWrite` | a read after the first write of a transaction | read first |
| `DuplicateWrite` | a second `save` of one node in a run | change the object once, save once |
| `AlreadyCommitted` | your idempotency key has a stored result | treat it as done |
| `OutcomeUnknown` | a write was sent and no answer came | ask `db.txn_result(e.key)`, or read the data; never assume it failed |
| `receipt.value` raises a decode error | the change **is committed**; only the value the server returned cannot be read | do not repeat the change; fix the model, then read the object again |

A type's constructor error while reading (a value type that refuses what is stored) is a decode error
that names the field.

## The client's errors (`oliviadb`)

All are `OliviaDbError`, with `status`, `type`, `detail` and `retryable`.

| Exception | Answer | What to do |
|---|---|---|
| `NotFoundError` | 404 | the node, the type or the key of a request is not there |
| `DuplicateKeyError` | 409, the node exists | |
| `UniqueViolationError` | 409, a unique index | `index`, `existing` |
| `ReferencedError` | 409, a reference blocks the delete | delete or change the referrer first |
| `IdempotencyConflictError` | 409, the key was used for another request | a key names one request |
| `ConditionFailedError` | 412, a declared condition | show the refusal |
| `PreconditionFailedError` | 412, a check is false | |
| `ForbiddenError` | 403, no grant covers it | change the profile |
| `AuthenticationError` | 401 | the key or token |
| `InvalidRequestError`, `NotSupportedError` | 400, 422; an older server | the request or the server's version |
| `TooLargeError` | 413 | a smaller transaction |
| `UnavailableError`, `RateLimitedError` | 429, 503, or never sent | not done: sending again is safe (the client does it itself) |
| `OutcomeUnknownError` | 504, or no answer to a sent write | read before writing again |
| `GoneError` | 410, older than the history kept | read the current state |

## Decimal errors

A decimal field is `decimal.Decimal`, so its errors are Python's: text that is not a number raises
`decimal.InvalidOperation`.

## When the server is not there at start

`EntityDb.open` asks the server first. When it does not answer, the call fails after the client's retries with
`UnavailableError`: let the start of your service fail, or try again there.

`oliviadb.model.OutcomeUnknown` is an `oliviadb.OutcomeUnknownError`: the model raises it for its own writes, with the key. Catch `OutcomeUnknownError` to handle both.

## What the client refuses before sending

* A key part with no text: `InvalidRequestError`. A path with an empty key would name a listing instead of a node.
* A page cursor that is not one: `oliviadb.model.InvalidCursorError` (an `InvalidRequestError`, status 400). A web service answers 400.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, declare our business refusals as exceptions on the OliviaDB
    model and map them to HTTP responses in one place. Write a test that provokes each one and show
    me the responses.
    ```
