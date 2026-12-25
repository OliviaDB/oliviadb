<!-- SPDX-License-Identifier: Apache-2.0 -->
# Moving a subtree

A node and everything below it can be **moved** to a new parent, to a new key, or to a new
place among its siblings, and **copied**, each as one operation of a transaction
(`POST /v1/txn`, the native protocol's transaction, the MCP tool `aggregate_txn`). These are
the operations that relational tree patterns handle worst: nested sets renumber a range of
rows, closure tables rewrite the paths of the whole branch, and `ltree` rewrites every path
below the node.

## The operation

```json
{"op": "move", "path": "Customer/C1/Account/A1", "to": "Customer/C2/Account/A1"}
{"op": "copy", "path": "Customer/C1/Account/A1", "to": "Customer/C2/Account/A9"}
{"op": "move", "path": "Doc/D1/Note/~2g", "to": "Doc/D1/Note", "position": {"after": "~3c"}}
```

* `path` is the node, `to` its new path. They are of the same type (the destination may differ
  in the keys of its ancestors and in its own key): a department goes to another organisation
  or gets another key; it does not become a team. The new parent must exist and the new node
  must not.
* A node of a type without a key (a twin: `ordered` or `duplicate`) is placed by `position` as
  an insert is: `"first"`, `"last"` (the default), `{"before": ...}` or `{"after": ...}`, with `to`
  ending at the twin's type. A move to a position under the same parent is the way to
  reorder.
* The result is `{"op", "path", "to", "nodes"}`: how many nodes the subtree has.

## What a transaction gives

The subtree is written under the new path, and removed from the old one (a move), in the one
transaction that holds the operation. A reader at any version sees the whole subtree at the old
place or the whole subtree at the new one, never both and never neither; `as_of` reads before
the move see it where it was. Everything that follows a node follows the move in the same
transaction: the synchronous index entries of every node (a unique index refuses the copy of
a node with a key the index holds, and the transaction with it), the listing index entries, and
the change stream, which shows the deletes and the inserts of the nodes at the version of the
move.

Two moves to the same place race like two inserts: the first to commit wins, the other fails
whole with 409 (the node exists), and a retry of it finds the place taken. A reader of one snapshot is
never blocked by a move.

## What it costs

A path is a key: a child's key is its parent's key followed by its own component. Moving a
subtree is therefore a rewrite of **every key in it**, and nothing outside it: each node is read
once and written once under its new key (and, for a move, its old key and index entries are
deleted), together with the index entries that hold its path. The cost grows with the number of
nodes of the subtree, not with the size of the aggregate or of the tenant: a department of 5
nodes is 5 writes, a branch of 10,000 nodes is 10,000. Because the values do not hold their path,
they are copied as stored. At most 10,000 nodes are relocated by one operation (413 `txn-too-large`
before anything is written: move the subtree in parts, children first); the transaction's own limits
(`txn_limits`, the profile's scope) count the records the move touches, the old and the new one.
A move to another record needs a profile with `txn scope cross`, as any write to two records.

Nothing is ever renumbered: the siblings of a moved node are not written, and a node placed
between two siblings gets an ordinal between theirs (`docs/network-api.md`, twins).

## Rights

A `move` needs the profile to be allowed to `delete` the node (and every type of its subtree) and to `insert` at
the destination; a `copy` needs `get` of the source and `insert` at the destination. A subtree
that a `rows` rule of the profile partly hides is refused (403): a caller moves only what it sees.

## What is refused

Each of these is an error that names it, and nothing is written:

* a destination of another type, inside the subtree, or the node itself;
* a data-subject aggregate (its values are sealed with their keys);
* a subtree with a `ref` **by path** that has a value: a path is a position (the value would silently
  point somewhere else). `"rewrite_refs": true` on a `move` that keeps the parent (a rename) rewrites it
  ([Changing the key of a record that is referred to](schema-language.md#changing-the-key-of-a-record-that-is-referred-to)).
  A reference by index (`by`) or by a key part moves with the node;
* a **move** of a node another node refers to by path, without `rewrite_refs`, or by a key part (409, as a
  delete with `on delete restrict` would answer). A reference by index stays valid and does not stop a move;
* a subtree of more than 10,000 nodes.

## Example

The shelf of the [HTTP examples](http-examples.md): a book gets another ISBN as its key, and
the unique index `book_by_isbn` follows it. The index is read before and after.

<!-- test: http/14-move-subtree.sh -->
```sh
curl -fsS -X POST "$OLIVIADB_URL/v1/txn" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' \
  -d '{"ops": [{"op": "move", "path": "Shelf/s1/Book/9780000000017", "to": "Shelf/s1/Book/9780000000099"}]}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["results"][0] == {"op": "move", "path": "Shelf/s1/Book/9780000000017", "to": "Shelf/s1/Book/9780000000099", "nodes": 1}, d'
curl -fsS "$OLIVIADB_URL/v1/lookup/book_by_isbn?key=9780000000099" -H "Authorization: Token $OLIVIADB_KEY" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["results"][0]["path"] == "Shelf/s1/Book/9780000000099", d'
curl -sS -o /dev/null -w '%{http_code}\n' "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Book/9780000000017" -H "Authorization: Token $OLIVIADB_KEY" \
  | grep -qx 404
curl -fsS -X POST "$OLIVIADB_URL/v1/txn" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'content-type: application/json' \
  -d '{"ops": [{"op": "move", "path": "Shelf/s1/Book/9780000000099", "to": "Shelf/s1/Book/9780000000017"}]}' >/dev/null
```

The clients send the same operation through their transaction call (the HTTP clients and the native
protocol take `op`, `path` and `to` as given); the specification is `spec/native-protocol.md` 4.9.

## Relation to DL/I

IMS has no move: a program deletes a segment with its dependents (DLET) and inserts them again
(ISRT), and the database's logical relationships are its own to repair. `move` does the same
rewrite in one transaction and refuses where a reference would be left behind.
