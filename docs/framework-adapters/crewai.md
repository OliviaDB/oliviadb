---
description: "CrewAI with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# CrewAI

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

```sh
python -m pip install oliviadb-crewai   # Python 3.10 to 3.13: CrewAI does not support 3.14
```

`OliviaDBStorage` is the storage of CrewAI's unified `Memory`: one document per memory record
with CrewAI's embedding, scopes as namespace paths, vector search. CrewAI computes the
embeddings, so the storage needs an embedder; the one below is an offline stand-in (hashed
words), replace it with a CrewAI provider's.

<!-- test: adapters/crewai/1-memory.py -->
```python
import hashlib
import os

from crewai.memory.unified_memory import Memory
from oliviadb import OliviaDbClient
from oliviadb_crewai import OliviaDBStorage

def embed(texts: list[str]) -> list[list[float]]:
    """Any embedder works (CrewAI's providers, or this offline stand-in: hashed words)."""
    out = []
    for t in texts:
        v = [0.0] * 64
        for w in t.lower().split():
            v[int(hashlib.sha1(w.encode()).hexdigest(), 16) % 64] += 1.0
        n = sum(x * x for x in v) ** 0.5 or 1.0
        out.append([x / n for x in v])
    return out

def connect() -> OliviaDbClient:
    return OliviaDbClient(
        os.environ["OLIVIADB_URL"],
        api_key=os.environ["OLIVIADB_KEY"],
        ca_file=os.environ["OLIVIADB_CA_FILE"],
    )

# Start from an empty root, so that running the example again prints the same.
OliviaDBStorage(connect(), root=("crewai", "docs")).reset()

# `llm="none"` is not "no model": it is a model name, which CrewAI would call to consolidate a
# new record with similar ones. The root is empty here, so nothing is consolidated and no model
# is called; in your application, give a real model.
memory = Memory(storage=OliviaDBStorage(connect(), root=("crewai", "docs")), embedder=embed, llm="none")
memory.remember("The customer Acme prefers invoices in EUR.", scope="/customers/acme", categories=["billing"], importance=0.8)

# A second Memory over a new client reads what the first one stored.
again = Memory(storage=OliviaDBStorage(connect(), root=("crewai", "docs")), embedder=embed, llm="none")
for match in again.recall("which currency for Acme invoices", depth="shallow"):
    print(match.record.content)
```

<!-- test: adapters/crewai/1-memory.py.out -->
```text
The customer Acme prefers invoices in EUR.
```

## What is stored

One document per memory record (content, scope, categories, importance, times and
  the embedding), one namespace per scope path, under `root` (default `["crewai", "memory"]`).

## Options

`OliviaDBStorage(client, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("crewai", "memory")` | Namespace prefix of everything the adapter stores; two roots share nothing |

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
| `ValueError` | A scope with an empty level; embeddings of different lengths in one write, or of another length than the memory holds |

## Limits

* **Nesting:** a record's `metadata` nests at most 99 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** `save(records)` is not atomic: it writes the records one by one, and a record the server refuses
  leaves the ones before it stored. A namespace takes vectors of one length (the server refuses another), and the adapter also keeps the first vector length
  written under a root and refuses a write or search with another one (`ValueError`): keep one
  embedding model per root. CrewAI's `Memory` needs a real LLM for consolidation (a `remember`
  that finds a similar record) and for `depth="deep"` recall; the adapter does not call one. The search is by CrewAI's embeddings, not OliviaDB's
  [recall](../agent-memory.md).

## Versions and source

Source: [`adapters/crewai`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/crewai)
(README and example). Built and tested against crewai 1.15.47 (accepts 1.15 up to 2); Python 3.10 to 3.13.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make our CrewAI crew's unified Memory use OliviaDBStorage
    under the namespace root ["crewai", "<our app>"] with our real embedder. Test that a second
    process recalls a record the first one remembered.
    ```
