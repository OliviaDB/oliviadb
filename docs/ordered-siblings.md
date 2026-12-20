<!-- SPDX-License-Identifier: Apache-2.0 -->
# Ordered siblings: threads and outlines

Comments under a post, the items of an outline, the tracks of a playlist: children whose
**order is the data**. Relational designs keep a rank column, gap numbers, floats or string
path labels such as `1.aaa.aab`, and renumber or rebalance when they run out. OliviaDB has the
order in the model: a child type declared `ordered` keeps its nodes in the order they were
placed in, and an insert says where (`first`, `last`, before or after a named sibling). The
IMS insert rules `FIRST`, `LAST` and `HERE` are the same three places.

## How the order is stored

A sibling without a key is addressed by an **ordinal** that is part of its key
(`Comment/~4c`, `spec/path-keys.md`). The children of one parent are stored in key order, so
the order of a read is the order of the ordinals, with nothing to sort. A new node between two
siblings gets an ordinal between theirs, which are never changed: **no renumbering ever
happens**, and no sibling is written by an insert, a move or a delete next to it. Ordinals grow
by one byte per about 250 appends or prepends, and one byte per about 8 inserts at one fixed place
(always after the same node); a path key past 8,192 bytes, or an ordinal past 1,024 bytes, is refused
(`docs/limits.md`). Inserting in the middle reads the ordinals of the parent's children (one pass over
their keys) and writes the one new node.

## The template

A thread is a flat ordered list in display order. Each comment carries its **depth**: 0 for a
comment on the post, 1 for a reply to it, and so on. The replies of a comment are the nodes
that follow it with a greater depth, up to the next node of its depth or less. This is the form
of an outline too (an item's depth is its indent), and it keeps a whole thread readable by one
ordered listing.

<!-- test: schema-ordered-siblings/threads.olv -->
```text
schema threads version 1

aggregate Thread {
  key id: string(16)
  1 title: string(80)

  child Comment ordered {
    1 author: string(32)
    2 body: text
    3 depth: int16
  }
}

profile threads for service "threads" {
  get    Thread/{id}/**
  list   Thread limit 100
  list   Thread/{id}/Comment limit 1000
  insert Thread
  insert Thread/{id}/Comment
  update Thread/{id}/Comment/{c} fields(body, depth)
  delete Thread/{id}/Comment/{c}
}
```

## The operations

* **Add a comment** at the end: an insert of `Thread/T1/Comment` with `depth` 0.
* **Reply after a given sibling**: an insert with `"position": {"after": "~<ordinal>"}`, where the
  ordinal is that of the last node of the thread to reply to (the comment itself, or its last
  reply when it has some, so the replies stay together), and `depth` one more than the
  comment's.
* **Move up or down**: a [`move`](moving-a-subtree.md) of the node to its own parent's list with
  `"position": {"before": ...}` or `{"after": ...}` naming the sibling it passes. A move is one
  transaction: a reader never sees the node twice or not at all. A node that has replies moves
  with them when the moves of the node and of its replies are in one transaction, one `move` each.
  A move to `{"after": S}` lands right behind `S`, so the move made last comes first: to move comment `c1`
  with its replies `r1` and `r2` behind `c2`, move in **reverse display order** (`r2`, `r1`, then `c1`),
  each `after` `c2`, and the result is `c2, c1, r1, r2`; moving in display order, each after `c2`, gives
  `c2, r2, r1, c1`. The replies of a comment are the contiguous nodes that follow it.
* **Promote or demote**: an `update` of `depth` (one less or one more), in one transaction with
  the same update of each of its replies to keep the structure.
* **Read in display order**: the listing `GET /v1/aggregates/Thread/T1/Comment?limit=50` is the
  thread in order; `next` of a full page is the `after` of the next one, and a page does not
  move when comments are inserted before it (the cursor is the ordinal of the last node
  read). **Paging inside one level**: `where={"depth":0}` filters the listing to the top-level
  comments (`limit` is the number examined, and `next` continues after the last one examined), the
  same call with `depth` 1 reads the replies.

<!-- test: http/15-ordered-siblings.sh -->
```sh
# The shelf's Log is an ordered child: three notes, a fourth in the middle, a move to the front.
H="Authorization: Token $OLIVIADB_KEY"
for n in one three; do
  curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Log" -H "$H" -H 'content-type: application/json' \
    -d "{\"fields\": {\"note\": \"$n\"}}" >/dev/null
done
FIRST=$(curl -fsS "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Log" -H "$H" \
  | python3 -c 'import json,sys; n=[x for x in json.load(sys.stdin)["nodes"] if x["fields"]["note"]=="one"]; print(n[0]["path"].rsplit("/",1)[1])')
curl -fsS -X POST "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Log" -H "$H" -H 'content-type: application/json' \
  -d "{\"fields\": {\"note\": \"two\"}, \"position\": {\"after\": \"$FIRST\"}}" >/dev/null
curl -fsS "$OLIVIADB_URL/v1/aggregates/Shelf/s1/Log" -H "$H" \
  | python3 -c 'import json,sys; d=[x["fields"]["note"] for x in json.load(sys.stdin)["nodes"]]; assert d[-3:] == ["one", "two", "three"], d'
```

## What it costs

| operation | reads | writes |
|---|---|---|
| add at the end, or at the start | the ordinals of the parent's children (one pass over their keys) | the new node |
| reply after a given sibling | the same | the new node |
| move up or down | the same, and the node | the node's new key, and its old key is deleted |
| promote or demote | the node | the node (its `depth`) |
| read a page | the page | none |

No sibling is written by any of them, and no number has to be found, kept or repaired. The
cost of a middle insert grows with the number of siblings it reads; a thread of tens of thousands
of comments is paged on reads, not read whole. Where a list is rebuilt at one fixed place again and again
(always after the same node), write it in the order it is read: the ordinal grows one byte per
about 8 such inserts.
