<!-- SPDX-License-Identifier: Apache-2.0 -->
# Conditions on a write

A rule such as "a debit may not take the balance below minus the overdraft, and only an open
account is debited" is **one operation**: the write states what must hold, the server checks it in
the same transaction as the change, and a refusal says which condition failed. There is no read
before the write, so no second round trip and no race between the read and the write.

The members below are for `update`, `put` and `delete` in `POST /v1/txn`, and in the body of a
single `PATCH`, `PUT` or `DELETE` of a node. The specification is `spec/native-protocol.md` 4.11.
A single `DELETE` reads its body like a `delete` operation (since 0.6.1; 0.6.0 ignored the body and deleted
the node and its subtree whatever it said): a guard that does not hold is 412, an unknown member is 422, a body
that is not an object is 400, and a `DELETE` with no body is an unguarded delete as before.

## The members

| Member | Holds of | Meaning |
|---|---|---|
| `where` | the node as it is when the operation runs | a condition object as in [queries](queries.md), or an array of them (at most 16, all must be true) |
| `after` | the node as the operation leaves it | the same; for `update` and `put` |
| `if_version` | the node (with `scope`, its subtree) | it has not changed since that version (a lost update is refused) |
| `scope` | `if_version`, and `unchanged` | `"node"` (default) or `"aggregate"`: the node and everything below it |
| `returning` | `update`, `put` | `true` or field names: their values after the operation, in `values` |

A single `PATCH` or `PUT` of `/v1/aggregates/{path}` takes `returning` as well: its answer then carries
`values` next to `path` and `version`, as the result of the operation in `POST /v1/txn` does.

An item of a `where` or `after` array may carry a name: `{"name": "funds", "cond": {...}}`. The name
is only echoed in the refusal; the place of the condition in its list is always there too, so a
client can match a refusal to the condition it sent without comparing text.

## Fields and arithmetic in a comparison

In `where` and `after` the value of a comparison may be computed from the node:

| Operand | Is |
|---|---|
| a literal | `"0.00"`, `5`, `"open"` |
| `{"field": "overdraft"}` | the node's own field (a field the profile shows) |
| `{"neg": X}` | minus X |
| `{"plus": [X, Y]}`, `{"minus": [X, Y]}` | the sum, the difference (`plus` takes 2 to 8 operands) |
| `{"coalesce": [X, Y]}` | the first operand that has a value |

Integers and decimals are exact (a decimal at the scale of the field it is compared with), float64 is
binary floating point. A field with no value makes a comparison *unknown*, which is not true, and `not`
of it is not true either (the rule of SQL, as in the [queries](queries.md) page): write
`coalesce` where a missing value should mean something. The rule above is

```json
{"op": "update", "path": "Account/A1", "add": {"balance": "-25.00"},
 "where": [{"name": "open", "cond": {"status": "open"}}],
 "after": [{"name": "funds", "cond": {"balance": {"ge": {"neg": {"coalesce": [{"field": "overdraft"}, "0.00"]}}}}}],
 "returning": ["balance"]}
```

`{"field": "currency"}` is a field of the same node. With `of` it is a field of **another node**, read in
the same transaction as the operations before this one left it, so that a transfer needs no read before it:

```json
{"op": "update", "path": "Customer/C1/Account/A1", "add": {"balance": "-25.00"},
 "where": [{"name": "currency", "cond": {"currency": {"eq": {"field": "currency", "of": "Customer/C2/Account/A9"}}}}]}
```

The other node needs the `get` grant and the field must be one the profile shows unmasked (403); a node
that is not there is 404 `node-missing` with its `path`; an absent value is unknown, as above. A change
of that node by a concurrent transaction conflicts with this one, so the condition holds at the commit.
`GET /v1/capabilities` lists `txn.condition-of`; an older server refuses the operand (422). There is no
condition over the children of a node.

## Versions and subtrees

`if_version` is the `unchanged` test inside the operation. It guards the node's own stored value, so a
child posted below it is not a change of the node. With `"scope": "aggregate"` the guard covers the node
**and everything below it**: a child that was changed, added or removed since the version is a change. This is
what a screen that shows a customer with its accounts needs: the delete of the customer is refused when an
account was posted after the screen was read. A guard over a subtree reads the subtree, so it is for
records of the size of an aggregate (at most 100 000 nodes; more is 413), and a profile with `rows` rules on the
aggregate cannot use it (a change of a node the profile hides would show).

**The order of the checks.** One operation is checked in this order, and the first that fails is the
answer: a parent that is not there is 404 `parent-missing` (also for a `put` that carries `where`, and for a
`delete` with `if_exists`: `if_exists` forgives a node that is not there, not its parent); then `if_version`
(a node that existed at the version and has changed or been deleted since is 412 `changed`, not 404);
then `where`, and the node itself (404 `node-missing`; a `put` that creates the node and carries a `where` is
refused as 412 `condition-failed` with `reason: "node-missing"`, since there is no node for the condition
to hold of).

A version older than the history kept is 410, `gone`: the caller's copy is stale either way, and a client may
treat it as it treats the change.

## Conditions declared in the schema

A condition that many callers need can be declared once, on the node type, and asked for by name:

```text
child Account [no: string(8)] unique {
  balance:   decimal(9,2)
  overdraft: decimal(9,2) optional
  status:    enum { open = "O", closed = "C" }
  condition open:  status = open
  condition funds: after balance >= -coalesce(overdraft, 0)
}
```

```json
{"op": "update", "path": "Customer/C1/Account/A1", "add": {"balance": "-5.00"}, "require": ["open", "funds"]}
```

The expression is that of a [check rule](schema-language.md#check-rules). A condition marked `after` is
about the node the operation leaves, any other about the node as it is. `update`, `put` and `delete` take
`require` (and the HTTP writes of one node in their body); each condition must be true, and unknown is not.
The refusal is 412 `condition-failed` with `condition_name`, `phase`, `condition` (the place in `require`),
`declared: true` and the `path`. A name the type does not declare is 422, and a condition over a field the
profile does not show is 403. Nothing is enforced on a write that does not ask; a rule that must always hold
is a `check`. Removing a condition from the schema is a breaking change. `GET /v1/capabilities` lists
`txn.require`.

## What a refusal says

| Refusal | Status and type | Members |
|---|---|---|
| a `where` or `after` that does not hold | 412 `condition-failed` | `phase`, `condition`, `condition_name`, `op_index`, `path`, and `field`, `op`, `expected` for a plain comparison |
| `if_version` or `unchanged` over a changed node | 412 `precondition-failed` | `reason: "changed"`, `since`, `scope`, `op_index`, `path` |
| a malformed condition | 422 | `condition` |

Every problem of an operation of a transaction has `op_index`, its place in `ops` (a single write is
operation 0). Problems that said only a status carry `reason` (on `move` and `copy` too, and a `position` before or after a twin that does not exist is `node-missing`): 404 `node-missing` or `parent-missing`;
409 `exists`, `unique-index` or `referenced`; 422 `alias`, a second operation of the transaction that
names the same key as an earlier one (with `alias_of`) once its `$name` is replaced, which is one mutation
too many for a key. Branch on `type` and `reason`; `detail` is for people. The
answers in `results` are in the order of `ops`.

A transaction that conflicts in more than one place is told all of it at once: a 409 `exists` or
`unique-index` has `conflicts`, one element for each (`op_index`, `reason`, `path`, `existing`, and `index`
for a unique index), in the order of the operations, at most 32. The other members of the problem are
those of the first. Nothing is written. Capability `errors.conflicts`. A server tells what it supports
before a client uses it: `GET /v1/capabilities` (and READY's `features`) lists `txn.conditions`,
`txn.aggregate-version`, `txn.returning` and the other names.

## Example

The shelf of the [HTTP examples](http-examples.md): a count that may not go below zero, and a delete of a
shelf that is refused because a book was added after the shelf was read.

<!-- test: http/16-conditions.sh -->
```sh
H='content-type: application/json'
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Shelf/cnd" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d '{"fields": {"label": "conditions", "count": 5}}' >/dev/null
# 5 - 3 = 2: the condition on the new value holds, and the answer says what the count is now.
curl -fsS "$OLIVIADB_URL/v1/txn" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d '{"ops": [{"op": "update", "path": "Shelf/cnd", "add": {"count": -3},
                "after": [{"name": "not-negative", "cond": {"count": {"ge": 0}}}], "returning": ["count"]}]}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["results"][0]["values"] == {"count": 2}, d'
# 2 - 3 = -1: refused, and the refusal names the condition and the operation.
code=$(curl -sS -o refused.json -w '%{http_code}' "$OLIVIADB_URL/v1/txn" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d '{"ops": [{"op": "update", "path": "Shelf/cnd", "add": {"count": -3},
                "after": [{"name": "not-negative", "cond": {"count": {"ge": 0}}}]}]}')
test "$code" = 412
python3 -c 'import json; d=json.load(open("refused.json")); assert d["type"].endswith("/condition-failed") and d["phase"] == "after" and d["condition_name"] == "not-negative" and d["op_index"] == 0, d'
# A comparison with a computed value: the count is above the count minus one.
curl -fsS "$OLIVIADB_URL/v1/txn" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d '{"ops": [{"op": "update", "path": "Shelf/cnd", "fields": {"label": "still"},
                "where": {"count": {"gt": {"minus": [{"field": "count"}, 1]}}}}]}' >/dev/null
# The version guard: read the shelf, add a book, then try to delete the shelf as it was read.
v=$(curl -fsS "$OLIVIADB_URL/v1/aggregates/Shelf/cnd" -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
curl -fsS "$OLIVIADB_URL/v1/txn" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d '{"ops": [{"op": "insert", "path": "Shelf/cnd/Book/1111111111111", "fields": {"title": "Late", "price": "1.00"}}]}' >/dev/null
code=$(curl -sS -o stale.json -w '%{http_code}' "$OLIVIADB_URL/v1/txn" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d "{\"ops\": [{\"op\": \"delete\", \"path\": \"Shelf/cnd\", \"if_version\": \"$v\", \"scope\": \"aggregate\"}]}")
test "$code" = 412
python3 -c 'import json; d=json.load(open("stale.json")); assert d["reason"] == "changed" and d["scope"] == "aggregate" and d["op_index"] == 0, d'
# The shelf record itself did not change, so a guard on the node alone passes.
curl -fsS "$OLIVIADB_URL/v1/txn" -H "Authorization: Token $OLIVIADB_KEY" -H "$H" \
  -d "{\"ops\": [{\"op\": \"update\", \"path\": \"Shelf/cnd\", \"fields\": {\"label\": \"kept\"}, \"if_version\": \"$v\"}]}" >/dev/null
curl -fsS -X DELETE "$OLIVIADB_URL/v1/aggregates/Shelf/cnd" -H "Authorization: Token $OLIVIADB_KEY" >/dev/null
```

**A field of another node, and a declared condition.** The schema of that page declares
`condition stocked: count >= 1` on `Shelf`; a write asks for it with `require`.

<!-- test: http/17-condition-of-require.sh -->
```sh
auth="Authorization: Token $OLIVIADB_KEY"; H='content-type: application/json'
for s in req:3 ref:2; do
  curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Shelf/${s%:*}" -H "$auth" -H "$H" \
    -d "{\"fields\": {\"label\": \"w\", \"count\": ${s#*:}}}" >/dev/null
done
# Holds: the count of req (3) is above that of the other shelf (2), and req is stocked.
curl -fsS "$OLIVIADB_URL/v1/txn" -H "$auth" -H "$H" \
  -d '{"ops": [{"op": "update", "path": "Shelf/req", "add": {"count": -3}, "require": ["stocked"],
                "where": {"count": {"gt": {"field": "count", "of": "Shelf/ref"}}}}]}' >/dev/null
# Now the count is 0: the same request for `stocked` is refused by name.
code=$(curl -sS -o required.json -w '%{http_code}' "$OLIVIADB_URL/v1/txn" -H "$auth" -H "$H" \
  -d '{"ops": [{"op": "update", "path": "Shelf/req", "fields": {"label": "no"}, "require": ["stocked"]}]}')
test "$code" = 412
python3 -c 'import json; d=json.load(open("required.json")); assert d["condition_name"] == "stocked" and d["declared"] is True and d["path"] == "Shelf/req", d'
curl -fsS -X DELETE "$OLIVIADB_URL/v1/aggregates/Shelf/req" -H "$auth" >/dev/null
curl -fsS -X DELETE "$OLIVIADB_URL/v1/aggregates/Shelf/ref" -H "$auth" >/dev/null
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, change the debit of the ledger service so that it is one
    operation: add the amount to the balance with a `where` that the account is open and an
    `after` that the balance is not below minus the overdraft (the overdraft is optional, so
    use coalesce). Then, with a server running, check that a debit to exactly the limit is
    accepted, that one cent more is refused with the failed condition named, and that a
    closed account names the other condition. Last, make the delete of a customer carry
    `if_version` with `scope: "aggregate"` and show that posting to one of its accounts
    after the read makes the delete fail with nothing deleted.
    ```
