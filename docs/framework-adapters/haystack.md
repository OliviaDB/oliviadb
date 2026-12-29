---
description: "Haystack with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Haystack

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-haystack
```

Python 3.11 or later.

`OliviaDBDocumentStore` is a Haystack
[document store](https://docs.haystack.deepset.ai/docs/creating-custom-document-stores):
`write_documents`, `filter_documents`, `count_documents`, `delete_documents`, the by-filter and
metadata operations and their async forms. `OliviaDBEmbeddingRetriever` and `OliviaDBBM25Retriever`
are components for pipelines. A store made from `url` and `api_key` serializes in a pipeline's YAML.

<!-- test: adapters/haystack/1-example.py -->
```python
import os

from haystack import Document
from haystack.utils import Secret
from oliviadb_haystack import OliviaDBDocumentStore, OliviaDBEmbeddingRetriever

store = OliviaDBDocumentStore(
    url=os.environ["OLIVIADB_URL"],
    api_key=Secret.from_env_var("OLIVIADB_KEY"),
    ca_file=os.environ["OLIVIADB_CA_FILE"],
    index="docs-example",
)
store.delete_all_documents()  # start clean when you run this page again
store.write_documents(
    [
        Document(id="a", content="Hiking in the Alps", meta={"kind": "hobby"}, embedding=[1.0, 0.0, 0.0]),
        Document(id="b", content="A peanut allergy", meta={"kind": "health"}, embedding=[0.0, 1.0, 0.0]),
        Document(id="c", content="My cat in the Alps", meta={"kind": "pet"}, embedding=[1.0, 0.0, 1.0]),
    ]
)
# Another store object (another process would do) sees the same documents.
retriever = OliviaDBEmbeddingRetriever(document_store=store, top_k=2)
for d in retriever.run(query_embedding=[1.0, 0.0, 0.0])["documents"]:
    print(d.id, d.content, round(d.score, 3))
```

<!-- test: adapters/haystack/1-example.py.out -->
```text
a Hiking in the Alps 1.0
c My cat in the Alps 0.707
```

## What is stored

The documents are documents under `root` (default `["haystack", "documents"]`, then the
  `index` and `docs`), embeddings also as vectors under `vectors/<length>` (OliviaDB holds one vector length
  per namespace). Filters are Haystack's, evaluated by the framework's own `document_matches_filter`.

## Options

`OliviaDBDocumentStore(...)`, keyword arguments only

| Option | Default | Effect |
|---|---|---|
| `url` | `None` | The server; give `url` or `client` |
| `api_key` | the `OLIVIADB_API_KEY` variable | A Haystack `Secret` |
| `ca_file` | `None` | The CA of a private certificate |
| `client` | `None` | An existing client; such a store cannot be serialized |
| `index` | `"default"` | The collection; documents of two indexes of one root do not meet |
| `root` | `("haystack", "documents")` | Namespace prefix of everything the adapter stores; two roots share nothing |
| `return_embedding` | `True` | Whether documents read back carry their embedding |

`OliviaDBEmbeddingRetriever(document_store, ...)` and `OliviaDBBM25Retriever(document_store, ...)`

| Option | Default | Effect |
|---|---|---|
| `filters` | `None` | Haystack's metadata filters |
| `top_k` | `10` | How many documents at most |
| `scale_score` | `False` | Scale the score to 0..1 |
| `filter_policy` | `REPLACE` | Whether filters given at run time replace or merge with these |
| `return_embedding` | `False` | The embedding retriever only: return the embeddings too |

## Errors

The server's refusals reach you as the client's exceptions (`oliviadb.OliviaDbError` and its
subclasses): `AuthenticationError` (401, the key does not authenticate), `ForbiddenError` (403, the
key's profile does not allow the namespace or field), `TooLargeError` (413), `InvalidRequestError`
(400 or 422), `UnavailableError` and `RateLimitedError` (503 or 429, not done, safe to send again),
`OutcomeUnknownError` (a write was sent and no answer came: read before writing again). The client's
own settings (`retry_for`, `timeout`) apply to every call of the adapter.

The package adds:

| Error | When |
|---|---|
| `ValueError` | Neither `client` nor `url`; an empty `index`; a filter that is not one; a value that is not JSON; an embedding with a number that is not finite; `top_k` out of range; serializing a store made with a client |
| `DuplicateDocumentError` | Writing an id that exists, with `DuplicatePolicy.FAIL` |
| `DocumentStoreError` | A query embedding of another length than the stored ones |

## Limits

* **Nesting:** a document's `meta` nests at most 99 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** `filter_documents` and the by-filter operations read the whole collection (1000 documents a
  request); a retrieval keeps the first `top_k` ranked hits that match the filter. Embeddings are stored
  as exact doubles; a float in `meta` can differ from what you wrote in its last digit
  (the server's JSON reader). `DuplicatePolicy.FAIL` and `SKIP` write one request per document.
  Haystack 3 loads a pipeline's classes from another module only when allowed:
  `Pipeline.loads(text, allowed_modules=["oliviadb_haystack"])`.

## Versions and source

Source: [`adapters/haystack`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/haystack).
Passes Haystack's own document store test suite (haystack-ai 3.6.0).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, replace the InMemoryDocumentStore of our Haystack pipelines with
    OliviaDBDocumentStore and its retrievers, and test that a second process queries what the first
    one indexed.
    ```
