# Full-text search

A **text index** ranks records by the words in their fields: names, descriptions, notes. Use it when
the question is "which records mention these words", and a [vector index](vector-search.md) when
it is "which records mean something like this". Both can answer one query: the two rankings are fused.

## Declare the index

<!-- test: schema-full-text/library.olv -->
```text
schema library version 1

aggregate Library {
  key id: string(8)

  child Passage [number: int32] unique {
    1 title: string(80)
    2 body: text
    3 topic: string(16)
  }
}

index passages_text text on Library/Passage(title, body) language en
index passages vector on Library/Passage(title, body) using lexical

profile catalog for service "catalog" {
  get Library/{id}/**
  search Library by text budget 2000 tokens
  insert Library
  insert Library/{id}/Passage
}
```

`index NAME text on TYPE-PATH(FIELD [pii], ...) [language en|none]` names up to 8 `string` or `text`
fields. A field marked as personal data needs `pii` after it in the part list, as for a vector index.
`language en` (the default) lower-cases words of letters and digits, drops English stop words and cuts
one common suffix (`ing`, `ed`, `es`, `s`), so `tested` finds `testing`. `language none` only lower-cases.
Another language is refused by `oliviadb schema check`. A text index on an aggregate with a `subject`
is not served (the data is sealed); the server refuses to start with one.

## Search

`POST /v1/text-search/{index}` with a body such as:

```json
{"query": "ice \"lake safety\" thick*", "where": {"topic": "outdoors"}, "limit": 5}
```

| Part of `query` | Meaning |
|---|---|
| plain words | any may match; a record with more of them, and rarer ones, ranks higher |
| `"two words"` | the words next to each other, in order, within one field (required) |
| `word*` | any word that starts with it |

`filter` and `where` are those of [vector search](vector-search.md) and apply with the row rules; `limit`
is 1 to 100 (default 10) and `budget` caps the answer's tokens. Each result is a node with a `score`.
The ranking is BM25 (k1 = 1.2, b = 0.75). A query of nothing but stop words is refused (422).

The caller needs a `search` grant on the aggregate and every indexed field visible and unmasked
(otherwise 403: a hidden field's words would otherwise affect the ranking). A caller with row rules sees
statistics computed over the records it may read only.

### Hybrid ranking

Add `"vector_index": "passages"` (a vector index on the same type) and the answer fuses the text ranking
with the vector ranking by reciprocal rank fusion: a node's `score` is the sum of `1 / (60 + rank)` over
the lists it is in (each list 100 deep). Results carry `text_rank` and `vector_rank` where they apply, and
`search_method` is `"bm25+vector"`.

### Freshness and cost

The index is derived data held in memory per tenant. A query first brings it to the latest committed
version from the change journal, so a write is visible to the next search; after a restart it is rebuilt
from the stored records by a scan on the first query. The index costs memory in proportion to the text.

## Try it on a server

The schema above, a server and three passages; the requests run in CI (group `guide-search`).

<!-- test: guide-search/01-server.sh -->
```sh
cp ../schema-full-text/library.olv .
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOS
{"listen": "127.0.0.1:8080", "dir": "data", "schema": "library.olv",
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key "$(cat api-key)")",
               "tenant": "demo", "principal": "catalog", "scopes": ["read", "write"]}]}
EOS
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && exit 0; sleep 0.2; done
echo "the server did not start: see server.log" >&2; exit 1
```

<!-- test: guide-search/02-search.sh -->
```sh
U=http://127.0.0.1:8080; K="Authorization: Token $(cat api-key)"; J='content-type: application/json'
curl -fsS "$U/v1/txn" -H "$K" -H "$J" -d '{"ops": [
  {"op": "insert", "path": "Library/L1", "fields": {}},
  {"op": "insert", "path": "Library/L1/Passage/1", "fields": {"title": "Ice safety", "body": "Test the lake ice before you walk on it; thick ice holds.", "topic": "outdoors"}},
  {"op": "insert", "path": "Library/L1/Passage/2", "fields": {"title": "Bread", "body": "Knead the dough and let it rest.", "topic": "kitchen"}},
  {"op": "insert", "path": "Library/L1/Passage/3", "fields": {"title": "Lake maps", "body": "A map of the lake shore.", "topic": "outdoors"}}]}' >/dev/null
# The text index is built on the first query; a 503 while it is, so ask again.
q() { curl -fsS --retry 20 --retry-all-errors --retry-delay 1 "$U/v1/text-search/passages_text" -H "$K" -H "$J" -d "$1"; }
# Words, a phrase and a prefix.
q '{"query": "ice \"lake ice\" thick*", "limit": 5, "budget": 1500}' \
  | python3 -c 'import json,sys; r=json.load(sys.stdin); assert r["results"][0]["path"] == "Library/L1/Passage/1", r'
# A filter on a field narrows the candidates.
q '{"query": "lake", "where": {"topic": "kitchen"}, "budget": 1500}' \
  | python3 -c 'import json,sys; assert json.load(sys.stdin)["results"] == []'
# Hybrid: add the vector index of the same type; the two rankings are fused (the vector index is
# asynchronous: wait until it has the passage).
for i in $(seq 30); do
  q '{"query": "lake ice", "vector_index": "passages", "limit": 3, "budget": 1500}' > hybrid.json
  grep -q vector_rank hybrid.json && break; sleep 1
done
python3 -c 'import json; r=json.load(open("hybrid.json")); assert r["search_method"] == "bm25+vector" and r["results"][0]["path"] == "Library/L1/Passage/1" and "text_rank" in r["results"][0], r'
```

!!! agent "Ask your agent"

    Using the oliviadb-develop skill, add a text index on the name and description of my product type,
    in English. Insert three products, search for a word one of them has and for a phrase, and check that
    a profile that cannot see the description field gets 403. Don't change production data.

!!! note "Not yet"
    The route is HTTP and native. MCP, SQL and the typed clients do not offer text search yet
    (tracked for 0.6.0).
