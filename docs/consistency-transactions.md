<!-- SPDX-License-Identifier: Apache-2.0 -->
# Consistency and transaction scope

Two settings of an [access profile](identity-access.md) decide what a caller can rely on:
**consistency** says how current a read is, and **transaction scope** says how much one write
may change. Neither is a key scope ([glossary](glossary.md#key-scope)): both are lines of the
profile in the schema, and a caller that is not granted something is refused with 403.

## Consistency: how current a read is

```text
profile app for service "app" {
  consistency strong
  ...
}
```

| Line | A read of this profile | Use it when |
|---|---|---|
| `consistency strong` (the default) | sees every write that was committed before the read started; the primary serves it | you read your own writes, or a decision depends on the latest state |
| `consistency follower max_lag 2s` | may be served by a follower that is less than `max_lag` behind; a follower further behind answers 503, retryable | a report or a listing may be a little old and the primary should not carry it |
| `..., as_of allowed` | may also name a past point in time, `?as_of=` (see below) | audits, exports and "what did the customer see" questions |

The word **version** is the commit clock: every write has one, and a read can say "at least
this version" or "as of this version" ([glossary](glossary.md#time-and-versions)). Three tools
follow from it:

* **Read your own write from a follower.** The answer to a write carries its `version`. Pass it
  as `min_version` to a read: a node that has not applied it yet answers `412 not-yet-visible`
  (retryable), and the vector search routes can wait for it with `wait_ms`.
* **Read as of a time.** `as_of` takes a version or an RFC 3339 time (`2026-11-30T23:59:59Z`);
  a time means the newest version at or before it. A version older than the history kept answers
  410, one that has not happened yet answers 412.
* **Change only if nothing changed.** A transaction can carry an `unchanged` precondition, a
  version: the write is refused (412) when the node changed after it.

Isolation is a different matter and has one answer: transactions are serializable, whatever the
consistency of the profile.

## Transaction scope: how much one write may change

```text
profile app for service "app" {
  txn scope aggregate          # the default
  # or
  txn scope cross max 4 records on (Account, Ledger)
}
```

An **aggregate record** is a root node with everything under it (`Account/A1` and its postings).
A transaction is atomic: all its operations are written, or none.

| Scope | One transaction may write | Typical use |
|---|---|---|
| `txn scope aggregate` (the default) | records of **one** aggregate record | most applications: the invariant lives inside the record (a balance and its postings) |
| `txn scope cross [max N records] [on (A, B)]` | several records, all or none, at most `N` (16 unless said; else 413), of the aggregates named | a transfer between two accounts: both balances change or neither |

A write that reaches outside the scope is refused with 403 and writes nothing. `cross` is the
profile's decision, not the caller's: it is refused at the start of the server when the server's
`cross_txn` is `false`. An agent may have `cross` only with `propose` grants (its writes are
proposals a person approves), and a DL/I program imported from IMS gets it, because a DL/I sync
point commits every record the program changed.

## Choosing

* Start with `strong` and `aggregate`. They are the defaults and need no line, with one
  inference: a service profile with **no `txn scope` line** whose direct writes (`update`,
  `insert`, `delete`, not `propose`) name **more than one aggregate** is `txn scope cross`
  (no `max`, no `on`; the server's default bound applies). Write `txn scope aggregate` to keep
  such a profile to one aggregate record. `oliviadb profile check` marks an inferred scope, and
  a server with `"cross_txn": false` keeps it at `aggregate` and starts. See
  [Upgrading to 0.6.0](upgrade-0.6.md#a-profile-that-writes-several-aggregates-is-txn-scope-cross-unless-it-says-otherwise).
* Put what must change together in one aggregate. If a rule spans two records (a transfer), say
  `txn scope cross` on the profile that does it, and name the aggregates with `on`.
* Move a read to `follower` only when the primary is the bottleneck and the reader can live with a
  bounded lag, and give it `max_lag`.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, read my schema and say, for each access profile, its
    consistency and transaction scope, and which of my writes would need `txn scope cross`.
    Do not change anything.
    ```
