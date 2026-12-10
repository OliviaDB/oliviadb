# Search aggregate records by meaning

Use a vector index to find passages, product descriptions or other text stored in an
aggregate. For example, with a semantic model a search for “ice safety” can find a passage
about checking the thickness of a frozen lake, even if it uses different words. This is
for aggregate records, not [agent memory recall](agent-memory.md). Ordinary aggregate
text search still uses BM25 and needs no vector index.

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
    1 title: string(80)
    2 body: text
    3 topic: string(16)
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

Using the `catalog` profile, insert `Library/Guide` with no fields and insert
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
`tokens` and `search_method` (`"hnsw"` or `"exact"`). Each result is a node including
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
  fields of the indexed type; all filters must match.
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
| `ef_search` | Per-query HNSW candidate breadth, 1–4096, raised to at least the candidate limit. Cannot be combined with `exact: true`. Larger values cost more CPU and generally improve recall. |
| `OLIVIADB_VECTOR_M` | HNSW links per new vertex and upper-layer degree, 4–64 (default 32); the base layer allows twice this degree. Higher values use more RAM and build time. |
| `OLIVIADB_VECTOR_EF_CONSTRUCTION` | HNSW build breadth, M–1024 (default 128). Larger values increase build cost and generally improve graph quality. |
| `OLIVIADB_VECTOR_EF_SEARCH` | Default HNSW query breadth, 1–4096 (default 4096). Nonempty equality filters use four times this default, capped at 4096, unless the request supplies `ef_search`. |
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
read-grant, current-data, filter and cosine checks. Unfiltered queries validate a bounded
shortlist after graph traversal; filtered queries validate a wider list since many can
fail the filter. Filtering happens after traversal;
the server scans exactly if too few graph candidates qualify. An HNSW result need not
contain every exact neighbor, even if it is full and the freshness mark is current.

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

### Why HNSW

The implementation follows [Malkov and Yashunin, IEEE TPAMI, algorithms 1–5](https://doi.org/10.1109/TPAMI.2018.2889473):
randomized layers, bounded best-first traversal, diversity when selecting outgoing
neighbors and nearest-first reciprocal pruning. HNSW doesn't require a training pass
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
