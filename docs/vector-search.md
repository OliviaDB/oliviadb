# Search aggregate records by meaning

Use a vector index to find passages, product descriptions or other text stored in an
aggregate. For example, with a semantic model a search for “ice safety” can find a passage
about checking the thickness of a frozen lake, even if it uses different words. This is
for aggregate records, not [agent memory recall](agent-memory.md). Ordinary aggregate
text search still uses BM25 and needs no vector index. The other kinds of index are on the
[Indexes](indexes.md) page.

A vector index keeps one vector per declared text field per record. The server builds it in
the background. Large eligible sets use approximate nearest-neighbor search (HNSW) by
default; small or restricted sets use an exact scan. A write does not wait for the model
or graph, and a search can wait for that write's version before looking for neighbors.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/aggregate-vectors.svg"

<figcaption>One background worker keeps the vectors and a checkpoint. Search combines the
index with the current records and the caller's access profile.</figcaption>
</figure>

## Try it with the built-in embedder

Add a vector index to the deployed schema and use the schema with your server. This
[complete schema example](spec/schema/examples/vector.olv) can be checked with
`oliviadb schema check`:

<!-- test: schema-vector-search/library.olv -->
```text
schema library version 1

aggregate Library {
  key id: string(8)

  child Passage [number: int32] unique {
    title: string(80)
    body: text
    topic: string(16)
  }
}

index passages vector on Library/Passage(title, body) using lexical

profile catalog for service "catalog" {
  get Library/{id}/**
  search Library by text budget 2000 tokens
  insert Library
  insert Library/{id}/Passage
}
```

`using lexical` needs no model files; it finds shared words and word fragments, not
paraphrases. For semantic search, configure a [model](models.md) and omit `using lexical`
(or name the configured model). If the selected model changes, the index is rebuilt.

Using the `catalog` profile, insert `Library/Guide` with an empty `fields` object (`{"fields": {}}`; a body without `fields` is refused with `fields missing`) and insert
`Library/Guide/Passage/1` with these fields:

```json
{"title":"Ice safety","body":"Check the thickness of the ice before crossing a frozen lake.","topic":"outdoors"}
```

Then use a query such as the following. Cosine distance is zero for identical
nonzero vectors, one for orthogonal vectors and two for opposite vectors. Lower is nearer.
The server uses the nearest of a record's eligible fields, not a combination that would
allow a hidden field to affect a visible field's score.

### Native protocol

Send `REQUEST` route `0x09 VECTOR_SEARCH`, path `passages`, no parameters, and this JSON
body. The reply is a JSON frame, even when other reads on the same connection use ROWS.

```json
{"query":"Ice safety","filter":{"topic":"outdoors"},"limit":3}
```

### MCP

Call `aggregate_vector_search` with:

```json
{"index":"passages","query":"Ice safety","filter":{"topic":"outdoors"},"limit":3}
```

### HTTP

Send the native example body to `POST /v1/vector-search/passages`. With any of these
interfaces you can replace `query` with `vector`, an array in the selected model's vector
space, of exactly its dimension. The result has `results`, `version`, `applied_through`,
`tokens` and `search_method` (`"hnsw"` or `"exact"`), and `examined` and `matched` when the
query has a `filter` or `where`. Each result is a node including
`path` and `distance`. The example above's
nearest match is `Library/Guide/Passage/1` with distance approximately zero.

### SQL

```sql
SELECT vector_search('passages', '{"query":"Ice safety","filter":{"topic":"outdoors"},"limit":3}');
SELECT cosine_distance('[1,0]', '[0,1]');  -- returns 1 (double precision)
```

`vector_search` returns the same JSON as text. Use it as the sole expression of a
standalone `SELECT`, not as a table, in a transaction, or for an as-of read. The separate
`cosine_distance` function compares two JSON arrays without consulting aggregate data.

## Freshness and permissions

- To read your write, pass its `version` as `min_version`. Allow up to 5 seconds using
  `wait_ms` (default 2 seconds when a minimum is given, or use `0` to poll). Retry a 503
  if the build or catch-up is still in progress. `applied_through` reports the checkpoint;
  `version` reports the snapshot used to check the records. The server does not score a
  deleted record or an old vector for a field whose indexed text has since changed.
- The caller needs `search` on the aggregate and `get` on the node. Row rules on both the
  node and its ancestors apply. Hidden or masked fields are excluded from vector scoring,
  filters and reranking; returned fields use the usual `get` projection and masks.
  Equality `filter` values are the scalar JSON values as read, on ordinary non-indexed
  fields of the indexed type; all filters must match. `where` takes the conditions of a
  listing instead or as well (`eq`, `ne`, `gt`, `ge`, `lt`, `le`, `and`, `or`, `not`; see
  the [query language](queries.md)); a field the profile hides or masks is refused (403).
- A schema field marked `pii` is refused as an index part unless the declaration opts in,
  for example `index directory vector on Directory(summary, display_name pii)`. Only opt
  in if it is appropriate to derive and retain that field's vector. If the aggregate has
  a `subject`, the vector is sealed with its key; erasure destroys access to it and the
  background worker then deletes the entry. Deleting a node also removes its vectors in
  the background.
- When the embedding model is remote, the worker sends the indexed field text. Make sure
  it is permitted to send the declared fields to that service; a caller's masks do not
  govern background indexing. Model `send_masked` applies before text leaves the server.

!!! agent "Ask your agent"

    Using the oliviadb-develop skill, search my vector index for the nearest records among
    those with `status` equal to `open` or `pending` and `total` at least 100, using
    `where`. Compare the result with the same query and `exact: true`, and tell me if
    `matched` is far below `examined`. Don't change data.

!!! agent "Ask your agent"

    Using the oliviadb-develop skill, add a vector index to the public description fields
    of my aggregate. Leave personal fields out. Insert a small fixture, then use
    `aggregate_vector_search` with its write version as `min_version`. Check that the
    right records match and that a profile with fewer field rights cannot score a hidden
    field. Don't change production data or configure a remote model.

## Switches, limits and cost

| Switch | What it changes |
|---|---|
| `index … vector … [using MODEL]` | Turns on indexing for that type; remove the declaration to remove the index. Use `lexical` to keep this index independent of the model configuration. |
| `models.embedder` | Selects the default model. With no model configured the server uses lexical feature hashing. |
| `rerank: true` | Text queries only, with a configured reranker. The model reorders up to `max(80, limit)` eligible candidates; `rerank_score` is higher for better matches. The response retains cosine `distance`. |
| `exact: true` | Force an exact scan. Use it for ground truth, reproducible global tie order, or when missing a nearer neighbor is unacceptable. |
| `ef_search` | Fixed HNSW candidate breadth for one query, 1–4096, raised to at least the candidate limit. Cannot be combined with `exact: true`. Leave it out and the server chooses the breadth (below). Larger values cost more CPU and generally improve recall. |
| `OLIVIADB_VECTOR_M` | HNSW links per new vertex and upper-layer degree, 4–64 (default 32); the base layer allows twice this degree. Higher values use more RAM and build time. |
| `OLIVIADB_VECTOR_EF_CONSTRUCTION` | HNSW build breadth, M–1024 (default 128). Larger values increase build cost and generally improve graph quality. |
| `OLIVIADB_VECTOR_EF_SEARCH` | The widest breadth a query without `ef_search` may reach, 1–16384 (default 8192). A filtered query widens on its own, up to 16384, whatever this says. |
| `OLIVIADB_VECTOR_FALLBACK_ROWS` | Largest tenant (indexed records) for which the server scans exactly when a filtered query still has too few graph candidates, 0–1 000 000 (default 250 000). A larger tenant gets the matches the graph found and `"complete": false`. `0` never scans. |
| `OLIVIADB_VECTOR_CACHE_MIB` | Estimated graph memory allowance, shared equally among vector declarations; 0–32768 MiB (default 3072). Zero disables graph construction. This is not a process RSS limit. |
| `mcp_data` | When false the server does not offer the aggregate tools over MCP. |

Limits: 8 indexed fields, 8 filters, 2048 dimensions, 8192 UTF-8 bytes per field or text
query (indexed text is truncated, queries are refused), 100 neighbors and 100 000 output
tokens (or the grant's lower cap). There are four simultaneous scans per server (a wait for `min_version` holds none), and one caller has at most two queries at once (429, retryable). A `min_version` above the latest committed version is refused at once (422).
An exact call scans at most 1 million vector rows and 4 GiB of stored payload; larger
scans are refused. Exact query work grows linearly with stored vector size. These indexes
are for the built-in native tree, not alternate native storage.

### What HNSW stores and when it is used

A graph serves one tenant, never a mix of tenants. The server uses exact search for
sets of at most 1024 indexed records per tenant, subject-sealed aggregates, indexes
with explicit PII opt-ins, and callers with indexed field restrictions or applicable
row rules. Merely checking ACLs after traversal would let inaccessible vectors affect
which public neighbors the graph discovers. Candidates still pass the normal
read-grant, current-data, filter and cosine checks. An HNSW result need not contain every
exact neighbor, even if it is full and the freshness mark is current.

**How wide the graph is searched.** Without `ef_search` the server starts at 128 candidates
and doubles the breadth, continuing the same traversal, until the nearest `limit` results have
not changed for three doublings or `OLIVIADB_VECTOR_EF_SEARCH` (default 8192) is reached. Data with structure,
such as text embeddings, stops early; data without it (random vectors) goes to the limit. With
`ef_search` the breadth is exactly that.

**Filters and `where`.** Row rules and conditions are applied to each candidate before it can
count as a result, so a result is never dropped after the search ended. When a filter or `where`
is given the answer has `examined` (candidates tested) and `matched` (candidates that passed);
a small `matched` against a large `examined` tells you the condition is selective. Conditions
are checked after the traversal, so a selective one can leave few
candidates. A filtered query starts at 1024 candidates, measures the share that pass, and
searches again at the breadth that should leave eight matches per requested neighbor (up to
16384), skipping the records it has already checked. Only when that still leaves fewer than
`limit` matches does the server scan, and only for a tenant of at most
`OLIVIADB_VECTOR_FALLBACK_ROWS` records. For a larger tenant it returns the matches it found,
with `"complete": false`; send `exact: true` to scan for the rest. An exact scan of a
million records takes seconds.

The disk-backed vectors and applied checkpoint commit together in the native tree.
Graph links are **not** persisted. After a restart the worker reconstructs them from
the committed vectors at one MVCC version without re-embedding. It resumes embedding
at the durable checkpoint and then applies journal updates. During graph warm-up,
replacement, contention, or if the cache exceeds its allowance, searches can fall
back to the exact scan. A partially applied durable checkpoint is still unavailable.
Creates and updates add graph vertices in the worker; deletes drop their coordinates
and label, leaving links for traversal until graph reconstruction. No graph work
holds the database's read or write lock.

Disk cost is unchanged from the exact index: approximately four bytes per dimension
plus a 32-byte text digest per field, path keys, MVCC and tree overhead. The graph adds
an in-memory copy of unsealed, non-PII vectors and their metadata, plus variable-size
links. Vectors with a single absolute magnitude can use lossless sign-bit packing. A base-layer link stores a 32-bit vertex ID and a 32-bit similarity. Graph
construction also uses transient search heaps and a visited set. The allowance charges
an estimate that includes adjacency and spare capacity, not allocator or tree RSS.

### Measured recall and latency

One million records of 256 random ±1 components (the hardest case: no structure to follow),
default settings (M 32, build breadth 128, search breadth up to 8192), a laptop (Apple M3 Max,
local SSD), queries compared with `exact: true` over the same index (`cargo test --release -p
oliviadb-server --test vector_scale -- --ignored --nocapture` with `OLIVIADB_VECTOR_ROWS=1000000`,
40 queries each). "Strict" counts the exact top 10 by record; "tie-aware" also accepts records
tied with the tenth at the same distance.

| 1 000 000 records | Before (fixed breadth 4096, filtered pool 4096) | Now |
|---|---|---|
| Unfiltered recall@10, strict / tie-aware | 0.928 / 0.973 | 0.970 / 0.990 |
| Unfiltered p50 / p95 | 48 / 77 ms (run alongside other load) | 35 / 38 ms idle machine, 49 / 138 ms on a busy one |
| Filter on 1 value in 17, strict / tie-aware | 0.790 / 0.888 | 0.900 / 0.973 |
| Filter p50 / p95 | 48 / 78 ms (run alongside other load) | 77 / 92 ms idle machine, 155 / 185 ms on a busy one |
| Exact scan | 3.1 s (run alongside other load) | 1.6 s idle, 2.3 s busy |

The latency columns come from separate runs (the idle-machine run built the graph without the
overflow rule, which does not change a query's work; the busy run is the shipped code), so read
them as a range. Index build took 535 s before and 585 to 1257 s now, depending on the load of the
machine; at 200 000 vectors on an idle machine the overflow rule adds a quarter.

Random vectors need a wide search, so they sit at the top of the range: 35 ms. Vectors with
structure, such as text embeddings, stop at 128 to 512 candidates: 100 000 vectors drawn around
24 centres reach recall 1.00 at breadth 128 with a p95 of 1.3 ms. Where the default is too slow
for your data, pass `ef_search` or lower `OLIVIADB_VECTOR_EF_SEARCH`; where recall matters
more, raise it (up to 16384) or send `exact: true`. A search while the graph is rebuilding or
being replaced still falls back to the exact scan, which at one million records is the
exact scan of the table above.

### Why HNSW

The implementation follows [Malkov and Yashunin, IEEE TPAMI, algorithms 1–5](https://doi.org/10.1109/TPAMI.2018.2889473):
randomized layers, bounded best-first traversal, diversity when selecting outgoing
neighbors, and the same diversity rule when a neighbor's list overflows (it adds about a
quarter to the build time). HNSW doesn't require a training pass
before inserting, and the graph can update as the journal is applied. A trained
[inverted file (IVF)](https://github.com/facebookresearch/faiss/wiki/Faiss-indexes#cell-probe-method-with-a-flat-index-as-coarse-quantizer)
would save graph links but adds centroid training and a probe/recall tradeoff as the
data distribution changes. [DiskANN](https://www.microsoft.com/en-us/research/publication/diskann-fast-accurate-billion-point-nearest-neighbor-search-on-a-single-node/)
is attractive when the working set cannot fit in RAM; it optimizes graph layout and
SSD reads. This implementation keeps the existing durable tree as its only disk
format rather than introducing a separate SSD graph and recovery path.

The [wire contract](spec/native-protocol.md#41-vector-search) and
[server limits](spec/server-limits.md#12-aggregate-vector-search) give the exact statuses.
`vector_index`, `wire`, `mcp_data` and `sql_native` tests exercise these request forms;
`vector_scale` is the opt-in disk-backed benchmark; it compares default HNSW and
forced exact recall@10 and latency on the same store, with and without filters.
