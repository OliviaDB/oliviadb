---
description: "LlamaIndex with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# LlamaIndex

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

```sh
python -m pip install oliviadb-llamaindex
```

`OliviaDBChatStore` keeps the chat history (active and archived messages) of a session;
`OliviaDBMemoryBlock` is a memory block of LlamaIndex's `Memory`: messages that are flushed out
of the short-term window are remembered in OliviaDB, and memories relevant to the latest message
are recalled into the prompt.

<!-- test: adapters/llamaindex/1-chat.py -->
```python
import asyncio
import os

from llama_index.core.base.llms.types import ChatMessage
from llama_index.core.memory import Memory
from oliviadb import OliviaDbClient
from oliviadb_llamaindex import OliviaDBChatStore, OliviaDBMemoryBlock

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)

def memory() -> Memory:
    return Memory.from_defaults(
        session_id="user-1",
        chat_store=OliviaDBChatStore(client, root=("llamaindex", "docs")),
        memory_blocks=[OliviaDBMemoryBlock(client=client, thread="docs-assistant")],
    )

async def main():
    await memory().aput(ChatMessage(role="user", content="I play the cello on Sundays."))
    # A new Memory with the same session id reads the history back from OliviaDB.
    messages = await memory().aget()
    # The memory block may put a system message of recalled memories first; the chat is last.
    print(messages[-1].content)

asyncio.run(main())
```

<!-- test: adapters/llamaindex/1-chat.py.out -->
```text
I play the cello on Sundays.
```

**One key for several people shares their memory: each of them can get the facts the others told
the agent.** `thread` only ranks recall. Give each person a key with a `principal` of its own:

```python
ann = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_ANN"], ca_file="oliviadb-ca.pem")
ben = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_BEN"], ca_file="oliviadb-ca.pem")
```

## What is stored

Chat messages in state under `root` (default `["llamaindex", "chat"]`, one
  namespace per session id); the memory block remembers flushed messages as episodes of `thread`
  in agent memory.

## Options

`OliviaDBChatStore(client, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("llamaindex", "chat")` | Namespace prefix of everything the adapter stores; two roots share nothing |

`OliviaDBMemoryBlock(client=..., ...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `thread` | `"llamaindex"` | The thread the flushed messages are remembered in |
| `thread_only` | on when you pass `thread`, else off | Recall only the episodes of `thread` |
| `budget` | `400` | Tokens the recalled text may take |
| `name` | `"oliviadb_memory"` | The block's name in LlamaIndex's `Memory` |
| `description` | `"Long-term memory kept in OliviaDB"` | The block's description |

## Errors

The server's refusals reach you as the client's exceptions (`oliviadb.OliviaDbError` and its
subclasses): `AuthenticationError` (401, the key does not authenticate), `ForbiddenError` (403, the
key's profile does not allow the namespace or field), `TooLargeError` (413), `InvalidRequestError`
(400 or 422), `UnavailableError` and `RateLimitedError` (503 or 429, not done, safe to send again),
`OutcomeUnknownError` (a write was sent and no answer came: read before writing again). The client's
own settings (`retry_for`, `timeout`) apply to every call of the adapter.

## Limits

* **Nesting:** a message's `additional_kwargs` nests at most 98 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** the block recalls with OliviaDB's [recall](../agent-memory.md) for the latest message
  given a `thread`, only of its episodes (facts carry no thread and are then left out; needs a
  server of 0.6.0). Without `thread`, or with `thread_only=False`, what it brings back can come
  from any thread of the key's memory. The
  block's text is marked as data; LlamaIndex puts memory blocks into the system message unless the
  `Memory` is built with `insert_method="user"`.

## Versions and source

Source: [`adapters/llamaindex`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/llamaindex).
Tested with llama-index-core 0.14.26; the package requires `llama-index-core>=0.14.24,<0.15` (a resolver
refuses 0.14.23).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give our LlamaIndex Memory an OliviaDBChatStore and an
    OliviaDBMemoryBlock with a thread of its own, lower the token limit so old messages flush,
    and show that a new process gets the history and a recalled memory back.
    ```
