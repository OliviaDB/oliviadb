---
description: "Mem0 with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Mem0

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-mem0
```

Python 3.10 or later.

For the open-source `Memory` class of [Mem0](https://docs.mem0.ai/open-source/overview):
`OliviaDBVectorStore` is a Mem0 vector store, and `register()` makes it the provider `"oliviadb"`.
Mem0 has no plugin hook, so `register()` adds one entry to its two provider tables. An application
that uses Mem0's hosted client (`MemoryClient`) needs no adapter: see
[A Mem0 client](../facades.md#a-mem0-client). The example calls no model (its embedder counts words):

<!-- test: adapters/mem0/1-memory.py -->
```python
import math
import os

os.environ["MEM0_TELEMETRY"] = "False"

from mem0 import Memory
from oliviadb_mem0 import register

class WordEmbedder:  # a stand-in; keep your own embedder
    def embed(self, text, memory_action=None):
        v = [0.001] * 64
        for w in text.lower().split():
            v[sum(map(ord, w)) % 64] += 1.0
        n = math.sqrt(sum(x * x for x in v))
        return [x / n for x in v]

register()
config = {
    "vector_store": {"provider": "oliviadb", "config": {
        "url": os.environ["OLIVIADB_URL"],
        "api_key": os.environ["OLIVIADB_KEY"],
        "ca_file": os.environ["OLIVIADB_CA_FILE"],
        "root": ["mem0", "docs"],
    }},
    "llm": {"provider": "openai", "config": {"api_key": "unused"}},  # not called with infer=False
    "embedder": {"provider": "openai", "config": {"api_key": "unused"}},
}
memory = Memory.from_config(config)
memory.embedding_model = WordEmbedder()
memory.add("Ann is allergic to peanuts", user_id="docs-ann", infer=False)

# Another Memory object (another process would do) recalls it.
other = Memory.from_config(config)
other.embedding_model = WordEmbedder()
for hit in other.search("allergic to what", filters={"user_id": "docs-ann"}, threshold=0.0)["results"]:
    print(hit["memory"])
```

<!-- test: adapters/mem0/1-memory.py.out -->
```text
Ann is allergic to peanuts
```

## What is stored

| Mem0 data | Where it is kept |
| --- | --- |
| memories (text, metadata, embedding) | agent state, one document each in `[*root, <collection_name>]` |
| the entity store | agent state, in `[*root, "<collection_name>_entities"]` |
| change history (`memory.history`), recent messages | Mem0's local SQLite file (`history_db_path`); Mem0 has no other backend for it |
| graph memory | mem0ai 2.x has no graph store to plug into |

cosine search and filters in the server (`eq`, `ne`, `in`, `nin`, ranges,
  `contains`, `icontains`, `*`, `AND`, `OR`, `NOT`); keyword search is OliviaDB's BM25, with its
  own statistics. The tests give the same calls to Mem0's Qdrant store and compare the results.

## Options

`register()` once, then `Memory.from_config` with `"vector_store": {"provider": "oliviadb", "config": {...}}`

| Option | Default | Effect |
|---|---|---|
| `collection_name` | `"mem0"` | The collection of memories |
| `url`, `api_key`, `ca_file` | `None` | The server and a key with read and write, never an admin key; or `client` |
| `client` | `None` | An existing `OliviaDbClient` |
| `root` | `["mem0"]` | Namespace prefix of everything the adapter stores; two roots share nothing |
| `embedding_model_dims` | `None` | If set, a vector of another length is refused |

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
| `ValueError` | Neither `url` nor `client`; a filter the store does not take; a vector of the wrong length; updating a memory that is not there |
| `RuntimeError` | A memory that others keep changing: the update is given up |

## Limits

* **Nesting:** a value of a memory's metadata (vector store) nests at most 98 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** all embeddings of a collection have one length; a write of many memories is split
  into requests below 1 MiB and is not atomic as a whole. `user_id` is a filter, not a security
  boundary: the key's tenant and profile are.

## Versions and source

Source: [`adapters/mem0`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/mem0).
Built and tested against mem0ai 2.2.1.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, move our Mem0 OSS vector store to OliviaDB with
    oliviadb-mem0 and compare search results for our test users before and after.
    ```
