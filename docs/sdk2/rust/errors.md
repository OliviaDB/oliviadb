<!-- SPDX-License-Identifier: Apache-2.0 -->
# Rust: errors

Every call returns `oliviadb::Result`. A refusal of the data is `Error::Refused(Refusal)`, with
`kind`, `path`, `index`, `condition` and `cause`:

| `RefusalKind` | The server said |
|---|---|
| `NotFound` | the node is not there |
| `AlreadyExists` | the node exists already |
| `UniqueIndex` | the index named in `index` holds the key |
| `Condition` | the declared condition named in `condition` is false |
| `Check` | a `check` of this call is false; its name with `check_named` |

Turn these into your own error once, as [the model](model.md#refusals-under-your-own-names) shows.

## The other variants a model program meets

| `Error` | When | What to do |
|---|---|---|
| `ConcurrentUpdate` | a node changed under `save`, `update`, `delete` or a read | read again and apply the change again; `run_txn` does it |
| `StaleEntity` | `save` or `delete` of a value this `EntityDb` did not read, or out of date | read it again |
| `NotLoaded` | a collection the read did not fetch, or the receipt of a transaction not yet committed | fetch it |
| `ReadAfterWrite` | a read after the first write of a transaction | read first |
| `DuplicateWrite` | a second `save` of one node in a run | change once, save once |
| `AlreadyCommitted` | your idempotency key has a stored result | treat it as done |
| `OutcomeUnknown` | a write was sent and no answer came | ask `db.txn_result(&key)`, or read; never assume it failed |
| `Receipt::value` returns the decode error | the change **is committed**; only the value the server returned cannot be read | do not repeat the change; fix the model, then read the object again |
| `Decode` | what is stored does not fit your struct | fix the model or the data |
| `Api` | any other error status: 401, 403, 409 (a reference blocks a delete, a key used for another request), 410 (older than the history kept), 413, 429, 503 | look at the problem; 401 and 403 are the key or the profile |
| `Connect`, `Closed` | the request was not sent | safe to send again |
| `Io` | the connection failed after a request may have been sent | read before you write again |
| `Config`, `Token`, `SchemaMismatch`, `NotSupported` | the set-up: client, token function, another schema, an older server | fix it |

A text that is not a cursor of the listing it is given to (made up, cut, changed, or of another
listing) is `Error::Config`, whose `kind()` is `ErrorKind::InvalidRequest`, before anything is sent: answer 400 where you take cursors from
a request. See [A page cursor as text](repositories.md#a-page-cursor-as-text).

## The kind of an error

`e.kind()` gives an `oliviadb::ErrorKind`, the cases a caller handles apart; use it for a status code
where no refusal of yours applies.

| `ErrorKind` | HTTP status | Means |
|---|---|---|
| `NotFound` | 404 | no such node, index entry or route |
| `Conflict` | 409 | the node exists, a unique index holds the key, a reference blocks the delete, or a key was used for another request |
| `PreconditionFailed` | 412 | a condition or a check is false, or the node changed |
| `Unauthenticated` | 401 | the key or token |
| `Forbidden` | 403 | no grant covers the request |
| `TooLarge` | 413 | the request or the transaction; nothing was written |
| `InvalidRequest` | 400, 422 | the request is not valid: a value too long or with too many digits, an empty key part, a text that is not a cursor |
| `Unavailable` | 429, 503, or never sent | not done: sending again is safe |
| `OutcomeUnknown` | 504, or a connection lost after a write was sent | read before you write again |
| `Other` | anything else | log it |

`e.refusal()` says which refusal an answer was, for example `Some(Refusal::IdempotencyConflict)`.

## Decimal errors

`Decimal::parse`, `try_add`, `try_sub`, `try_mul`, `try_neg`, `try_scale_to` and `round_to` return
`oliviadb::v2::DecimalError`: `Syntax` (not a decimal number), or `TooWide` (more than 63 digits, or a
scale that would drop a digit that is not zero). It is not an `oliviadb::Error`, so `?` needs a
conversion in your error type, for example `#[from] oliviadb::v2::DecimalError` with `thiserror`, or
`.map_err(..)`.

## When the server is not there at start

`EntityDb::open` asks the server first. When it does not answer, the call fails after the client's retries with
an error whose `kind()` is `ErrorKind::Unavailable`: let the start of your service fail, or try again there.

The model and the client give one `Error::OutcomeUnknown`, with the key where there is one.

## What the client refuses before sending

* A key part with no text: `ErrorKind::InvalidRequest`. A path with an empty key would name a listing instead of a node.
* A page cursor that is not one: an error whose `kind()` is `ErrorKind::InvalidRequest`. A web service answers 400.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, define our error type for the OliviaDB model with From<oliviadb::Error>,
    and map it to HTTP responses in one place. Write a test that provokes each refusal and show me the
    responses.
    ```
