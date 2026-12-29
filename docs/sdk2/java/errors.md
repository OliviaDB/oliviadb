<!-- SPDX-License-Identifier: Apache-2.0 -->
# Java: errors

Name the exception your application wants for a refusal where the model declares it; everything else
is an exception of the client. All are unchecked.

| Refusal | Declared on |
|---|---|
| the node is not there | `notFound` of `@Aggregate` or `@Child` |
| the node exists already | `alreadyExists` |
| a unique index holds the key | `raises` of `@Index` |
| a declared condition is false | `raises` of `@Condition` |
| a check of this call is false | the third argument of `tx.check` |

The exception class has a constructor from `Refusal` (`kind()`, `address()`, `index()`,
`condition()`, `cause()`).

## The model's exceptions (`com.oliviadb.client.model`)

| Exception | When | What to do |
|---|---|---|
| `ConcurrentUpdateException` | a node changed under `save`, `update`, `delete` or a read | read again and apply the change again; `runTxn` does it |
| `StaleEntityException` | `save` or `delete` of an object this `EntityDb` did not read, or out of date | read it again |
| `NotLoadedException` | a field or collection the read did not give | fetch it |
| `ReadAfterWriteException` | a read after the first write of a transaction | read first |
| `DuplicateWriteException` | a second `save` of one node in a run | change once, save once |
| `AlreadyCommittedException` | your idempotency key has a stored result | treat it as done |
| `OutcomeUnknownException` | a write was sent and no answer came | ask `db.txnResult(e.key())`, or read; never assume it failed |
| `receipt.value()` throws `DecodeException` | the change **is committed**; only the value the server returned cannot be read | do not repeat the change; fix the model, then read the object again |

A value type whose constructor refuses what is stored is a `com.oliviadb.client.dsl.DecodeException`
that names the field.

A text that is not a cursor of the listing it is given to (made up, cut, changed, or of another
listing) throws `InvalidCursorException`, an `IllegalArgumentException`, before anything is sent: map
it to 400 where you take cursors from a request. See [A page cursor as
text](repositories.md#a-page-cursor-as-text).

## The client's exceptions

All extend `OliviaDbException`, with the HTTP status and the problem's type and detail:
`NotFoundException` (404); `DuplicateKeyException`, `UniqueViolationException`,
`ReferencedException`, `IdempotencyConflictException` (409); `ConditionFailedException`,
`PreconditionFailedException` (412); `AuthenticationException`, `ForbiddenException` (401, 403: the
key or the profile); `InvalidRequestException` (400, 422); `NotSupportedException` (an older server); `TooLargeException` (413);
`GoneException` (410: older than the history kept);
`UnavailableException`, `RateLimitedException` (not done: the client sends it again itself);
`OutcomeUnknownException` (504, or no answer to a sent write).

## Decimal errors

A decimal field is `java.math.BigDecimal`, so its errors are Java's: `new BigDecimal(text)` throws
`NumberFormatException` for text that is not a number, and `setScale` with `RoundingMode.UNNECESSARY`
throws `ArithmeticException` where a digit would be dropped.

## When the server is not there at start

`EntityDb.open` asks the server first. When it does not answer, the call fails after the client's retries with
`OliviaDbException.UnavailableException`: let the start of your service fail, or try again there.

`com.oliviadb.client.model.OutcomeUnknownException` extends `OliviaDbException.OutcomeUnknownException`: the model throws the first for its own writes, with the key. Catch the second to handle both.

## What the client refuses before sending

* A key part with no text: `OliviaDbException.InvalidRequestException`. A path with an empty key would name a listing instead of a node.
* A page cursor that is not one: `com.oliviadb.client.model.InvalidCursorException` (an `IllegalArgumentException`). A web service answers 400.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, declare our business refusals as exceptions on the OliviaDB
    model and map them to HTTP responses in one place. Write a test that provokes each one and show me
    the responses.
    ```
