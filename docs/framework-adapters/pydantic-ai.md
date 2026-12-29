---
description: "Pydantic AI with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Pydantic AI

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-pydantic-ai
```

Python 3.11 or later.

`OliviaDBConversationStore` is Pydantic AI's
[`ConversationStore`](https://pydantic.dev/docs/ai/api/pydantic-ai/conversation-store/): a
conversation is a log of messages, each stored once, and a record that points at the newest one.
Load the conversation, pass it to `agent.run(..., conversation=...)`, save the result: only the
messages the run added are written, and a conversation that another worker changed since you
loaded it is a `ConversationConflict`, as with the framework's own stores.
`OliviaDBMemory` is a capability: what OliviaDB recalls for the prompt goes to the model in a
user message marked as data (it is not kept in the conversation history), and the exchange is
remembered after the run.

<!-- test: adapters/pydantic-ai/1-example.py -->
```python
import asyncio
import os

from oliviadb import OliviaDbClient
from oliviadb_pydantic_ai import OliviaDBConversationStore, OliviaDBMemory
from pydantic_ai import Agent
from pydantic_ai.conversation import Conversation
from pydantic_ai.messages import ModelResponse, TextPart
from pydantic_ai.models.function import FunctionModel

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
store = OliviaDBConversationStore(client)
# The model is a stand-in that counts the messages it gets; use your own model.
agent = Agent(
    FunctionModel(lambda messages, info: ModelResponse(parts=[TextPart(f"{len(messages)} messages")])),
    capabilities=[OliviaDBMemory(client, thread="docs-ticket")],
)

async def turn(text: str) -> str:
    # A new process finds the conversation by its id, as this function does on every call.
    conversation = await store.load("docs-ticket") or Conversation(conversation_id="docs-ticket")
    result = await agent.run(text, conversation=conversation)
    await store.save(result)
    return result.output

async def main():
    await store.delete("docs-ticket")  # start clean when you run this page again
    print(await turn("My printer model is LX-200."))
    print(await turn("It shows error E42."))

asyncio.run(main())
```

<!-- test: adapters/pydantic-ai/1-example.py.out -->
```text
1 messages
3 messages
```

**One key for several people shares their memory: each of them can get the facts the others told
the agent.** `thread` only ranks recall. Give each person a key with a `principal` of its own:

```python
ann = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_ANN"], ca_file="oliviadb-ca.pem")
ben = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_BEN"], ca_file="oliviadb-ca.pem")
```

## What is stored

The records are documents under `root` (default `["pydantic-ai", "conversations"]`,
  `records`) and the entries beside them (`entries`); the memory capability recalls and remembers
  in agent memory under `thread` (without one, the conversation id). Any string is a conversation id.

## Options

`OliviaDBConversationStore(client, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("pydantic-ai", "conversations")` | Namespace prefix of everything the adapter stores; two roots share nothing |

`OliviaDBMemory(client, *, thread=None, budget=400, thread_only=False)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `thread` | the conversation id | The thread of the remembered episodes |
| `budget` | `400` | Tokens the recalled text may take |
| `thread_only` | `False` | Leave out other threads and all facts |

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
| Pydantic AI's `ConversationConflict` | Another worker changed the conversation since you loaded it |

## Limits

* **Nesting:** a conversation's `metadata` nests at most 99 levels, a tool's returned value 96, levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** `delete` keeps the entries a fork or branch may share (the interface allows it);
  `await store.purge_entries()` deletes those no record reaches, when nothing saves at the time. Reading
  a history costs one request per message, and listing conversations reads every record.

## Versions and source

Source: [`adapters/pydantic-ai`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/pydantic-ai).
Built and tested against pydantic-ai-slim 2.83.0.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, keep our Pydantic AI agent's conversations in
    OliviaDBConversationStore (one conversation id per ticket) and test that a second process loads
    the conversation, continues it and saves it.
    ```
