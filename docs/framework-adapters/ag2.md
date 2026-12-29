---
description: "AG2 (AutoGen) with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# AG2 (AutoGen)

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-ag2
```

Python 3.11 or later
(ag2's requirement).

Two [AG2](https://docs.ag2.ai/) interfaces are implemented. `OliviaDBKnowledgeStore` is an
`ag2.knowledge.KnowledgeStore`, the virtual file system an agent keeps what it knows in
(`KnowledgePlugin(store=...)`): `read`, `write`, `list`, `delete`, `exists`, `append`, `read_range`,
`on_change`, the scoped writes the knowledge tool needs, and `list_versions_under`. `OliviaDBStorage` is an
`ag2.history.Storage`, where a stream keeps its events, so a conversation resumes in another process.

<!-- test: adapters/ag2/1-example.py -->
```python
import asyncio
import os

from ag2 import Agent
from ag2.stream import MemoryStream
from ag2.testing import TestConfig
from oliviadb import OliviaDbClient
from oliviadb_ag2 import OliviaDBKnowledgeStore, OliviaDBStorage, events_decoder

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)

async def main():
    store = OliviaDBKnowledgeStore(client, root=["ag2", "docs", "knowledge"])
    await store.write("/notes/printer.md", "The customer's printer is an LX-200.")
    print(await OliviaDBKnowledgeStore(client, root=["ag2", "docs", "knowledge"]).read("/notes/printer.md"))
    await store.delete("/log")  # the example starts from nothing, so it prints the same every time
    print(await store.append("/log/events.jsonl", "one\n"), await store.append("/log/events.jsonl", "two\n"))

    # The conversation of a stream is kept in OliviaDB; a new stream object over the same storage
    # replays it (a scripted model stands in for a real one).
    storage = OliviaDBStorage(client, root=["ag2", "docs", "streams"])
    await storage.drop_history("ticket-1")
    agent = Agent("helpdesk", config=TestConfig("It ships Monday."))
    await agent.ask("Where is my order?", stream=MemoryStream(storage, id="ticket-1", decode_history=events_decoder()))
    history = await OliviaDBStorage(client, root=["ag2", "docs", "streams"]).get_history("ticket-1")
    print([e.type_name.rsplit(".", 1)[-1] for e in history])

asyncio.run(main())
```

<!-- test: adapters/ag2/1-example.py.out -->
```text
The customer's printer is an LX-200.
0 4
['ModelRequest', 'ModelResponse']
```

## What is stored

A file is a head document in the namespace of its directory and its content is parts in
  a namespace of their own; appends reserve their byte range by compare-and-swap, so appenders in several
  processes never overlap, and a crash that interrupts one is reported when the file is read (writing the
  file again repairs it). Events are documents of `[*root, "s", <stream id>, <epoch>]`, JSON text as ag2's own
  Redis storage writes it; as there, the history is read as untyped records and an agent turn needs
  `decode_history`, which `events_decoder(*your_event_classes)` supplies without letting stored data pick
  a class.

## Options

`OliviaDBKnowledgeStore(client, *, root=..., poll_interval_s=0.5)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("ag2", "knowledge")` | Namespace prefix of everything the adapter stores; two roots share nothing |
| `poll_interval_s` | `0.5` | How often `on_change` looks for changes |

`OliviaDBStorage(client, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("ag2", "streams")` | Namespace prefix of everything the adapter stores; two roots share nothing |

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
| `ValueError` | Writing or appending to the root; a stored event that is not a JSON object, or of a type the decoder was not told about |
| `RuntimeError` | A file whose interrupted append left it incomplete (write it again); too many concurrent appends |

## Limits

* **Limits:** `on_change` polls (a scan of the files under the path, like ag2's Redis and SQLite stores).
  A document is at most about 1 MiB; larger content and events are stored in parts.

## Versions and source

Source: [`adapters/ag2`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/ag2).
Built and tested against ag2 1.4.4 (tests compare every scenario with ag2's memory and SQLite stores).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, keep our AG2 agent's knowledge in OliviaDBKnowledgeStore and its
    conversation in OliviaDBStorage, and test that a second process resumes the conversation.
    ```
