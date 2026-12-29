---
description: "Strands Agents with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Strands Agents

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-strands
```

Python 3.10 or later.

`OliviaDBStorage` is Strands' [`Storage`](https://strandsagents.com/latest/documentation/docs/user-guide/concepts/agents/session-management/)
(bytes under string keys), the backend of `SnapshotSessionManager`: the agent's conversation is saved
after each invocation and a new agent with the same session id resumes it. (Strands 1.70 deprecates
the older `SessionRepository` in favour of this.) `OliviaDBMemoryStore` is a `MemoryStore` for
`MemoryManager`: the manager searches it before a model call and injects what it recalls, and
`add` and `add_messages` remember.

<!-- test: adapters/strands/1-example.py -->
```python
import asyncio
import os

from oliviadb import OliviaDbClient
from oliviadb_strands import OliviaDBMemoryStore, OliviaDBStorage

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
storage = OliviaDBStorage(client, root=["strands", "docs"])
memory = OliviaDBMemoryStore(client, name="docs-notes", thread="docs-notes")

async def main():
    await storage.write("session/ticket-1/state.json", b'{"turns": 1}')
    # Another storage object (another process would do) reads the same bytes.
    print(await OliviaDBStorage(client, root=["strands", "docs"]).read("session/ticket-1/state.json"))
    print(await storage.list("session/"))
    await memory.add("The customer's printer is an LX-200.")
    for entry in await memory.search("which printer does the customer have", {"max_search_results": 1}):
        print(entry.content.split(": ", 1)[1])

asyncio.run(main())
```

<!-- test: adapters/strands/1-example.py.out -->
```text
b'{"turns": 1}'
['session/ticket-1/state.json']
The customer's printer is an LX-200.
```

With an agent: `Agent(model=..., session_manager=SnapshotSessionManager("ticket-1", storage=storage),
memory_manager=MemoryManager(stores=[memory]))`.

**One key for several people shares their memory: each of them can get the facts the others told
the agent.** `thread` only ranks recall. Give each person a key with a `principal` of its own:

```python
ann = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_ANN"], ca_file="oliviadb-ca.pem")
ben = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_BEN"], ca_file="oliviadb-ca.pem")
```

## What is stored

The key `a/b/c` is the document `c` of the namespace `[*root, "a", "b"]` (default root
  `["strands", "storage"]`); the memory store remembers and recalls in agent memory under `thread`
  (its `name` unless given).

## Options

`OliviaDBStorage(client, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("strands", "storage")` | Namespace prefix of everything the adapter stores; two roots share nothing |

`OliviaDBMemoryStore(client, *, name, ...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `name` | required | The store's name in `MemoryManager`, and its default thread |
| `description` | `None` | Told to the model by the manager |
| `max_search_results` | `None` | At least 1 |
| `writable` | `True` | Whether the manager may add to it |
| `thread` | `name` | The thread of the remembered episodes |
| `budget` | `400` | Tokens a recall may take |
| `thread_only` | `False` | Recall only the thread's episodes |
| `extraction` | `None` | Strands' extraction setting, passed to the manager |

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
| Strands' `StorageError` | A key with a backslash or `..`, an empty key, and every refusal of the server for the snapshot storage (the client error is its cause) |
| `ValueError` | An empty `name` or content, `max_search_results` below 1 |

## Limits

* **Nesting:** a memory's `metadata` is stored as text, so the server's limit of 100 levels per state document does not apply (160 levels were accepted).
* **Limits:** a value is one document, about 1 MiB at most (a larger one is a `StorageError`);
  `search` is the SDK's default (token overlap with the keys). Every `add` and `add_messages` is a new
  episode, so a batch the manager sends again is stored again.

## Versions and source

Source: [`adapters/strands`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/strands).
Built and tested against strands-agents 1.70.0.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, keep our Strands agent's session in OliviaDB with
    OliviaDBStorage and SnapshotSessionManager (one session id per ticket) and test that a second
    process resumes the conversation.
    ```
