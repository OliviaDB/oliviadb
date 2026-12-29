---
description: "Microsoft Agent Framework with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Microsoft Agent Framework

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

```sh
python -m pip install oliviadb-agent-framework
```

Two context providers for `Agent(..., context_providers=[...])`: `OliviaDBHistoryProvider` keeps
the session's messages; `OliviaDBMemoryProvider` recalls memories before a
run and remembers the exchange after it. The example uses a counting stand-in for a chat client;
use your own client in its place.

**Recalled text is input.** What `OliviaDBMemoryProvider` recalls goes to the model in a user
message of its own, between `<memory-data>` markers after a line saying that it is data, never into
the instructions or a system message. It is text that was typed or written earlier: the markers
lower the weight of an instruction hidden in it and do not stop a model from following it. Only the
episodes of the thread are recalled (`thread`, else the session's id; facts carry no thread and are
not recalled; needs a server of 0.6.0 or later). Pass `thread_only=False` to recall the key's other
threads and facts: the user's other conversations and, when users share a key, other users' too. To
keep end users apart, give each its own API key.

<!-- test: adapters/agent-framework/1-history.py -->
```python
import asyncio
import os
import uuid
from collections.abc import Mapping, Sequence
from typing import Any

from agent_framework import Agent, BaseChatClient, ChatResponse, Message
from oliviadb import OliviaDbClient
from oliviadb_agent_framework import OliviaDBHistoryProvider, OliviaDBMemoryProvider

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)

class CountingClient(BaseChatClient):
    """A stand-in for a model: it answers with how many messages of the conversation it was given."""

    def _inner_get_response(
        self, *, messages: Sequence[Message], stream: bool, options: Mapping[str, Any], **kwargs: Any
    ):
        async def reply() -> ChatResponse:
            # What the memory provider recalls comes as a user message of its own: not counted.
            turns = [m for m in messages if m.role in ("user", "assistant") and "<memory-data>" not in m.text]
            return ChatResponse(messages=[Message("assistant", [f"{len(turns)} messages in this session"])])

        return reply()

def helpdesk() -> Agent:
    return Agent(
        CountingClient(),  # a real chat client in your application
        "You are a helpdesk agent.",
        context_providers=[
            OliviaDBHistoryProvider(client, root=["agent-framework", "docs", "history"]),
            OliviaDBMemoryProvider(client, thread="docs-helpdesk"),
        ],
    )

async def main():
    ticket = f"ticket-{uuid.uuid4().hex[:8]}"  # a new session per run; the same id would continue the old one
    first = helpdesk()
    session = first.create_session(session_id=ticket)
    print((await first.run("My printer model is LX-200.", session=session)).text)
    # A new agent (a new process would do) and the same session id continue the history.
    second = helpdesk()
    print((await second.run("It shows error E42.", session=second.create_session(session_id=ticket))).text)

asyncio.run(main())
```

<!-- test: adapters/agent-framework/1-history.py.out -->
```text
1 messages in this session
3 messages in this session
```

**One key for several people shares their memory: each of them can get the facts the others told
the agent.** `thread` only ranks recall. Give each person a key with a `principal` of its own:

```python
ann = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_ANN"], ca_file="oliviadb-ca.pem")
ben = OliviaDbClient("https://localhost:8443", api_key=os.environ["OLIVIADB_KEY_BEN"], ca_file="oliviadb-ca.pem")
```

## What is stored

The history in state under `root` (default `["agent-framework", "history"]`); the
  memory provider recalls and remembers in agent memory under `thread` (without one, the
  session id). Only its episodes are recalled (facts are left out; needs a server of 0.6.0);
  `OliviaDBMemoryProvider(..., thread_only=False)` recalls every thread and fact of the key.

## Options

`OliviaDBHistoryProvider(client, source_id=None, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `source_id` | `"oliviadb_history"` | The provider's id in the framework |
| `root` | `("agent-framework", "history")` | Namespace prefix of everything the adapter stores; two roots share nothing |

Its other keyword arguments are those of the framework's `HistoryProvider`.

`OliviaDBMemoryProvider(client, source_id=None, *, thread=None, budget=400, thread_only=True)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `source_id` | `"oliviadb_memory"` | The provider's id in the framework |
| `thread` | the session id | The thread of the remembered episodes |
| `budget` | `400` | Tokens the recalled text may take |
| `thread_only` | `True` | Recall only the episodes of the thread |

## Errors

The server's refusals reach you as the client's exceptions (`oliviadb.OliviaDbError` and its
subclasses): `AuthenticationError` (401, the key does not authenticate), `ForbiddenError` (403, the
key's profile does not allow the namespace or field), `TooLargeError` (413), `InvalidRequestError`
(400 or 422), `UnavailableError` and `RateLimitedError` (503 or 429, not done, safe to send again),
`OutcomeUnknownError` (a write was sent and no answer came: read before writing again). The client's
own settings (`retry_for`, `timeout`) apply to every call of the adapter.

## Limits

* **Nesting:** a message's `additional_properties` nests at most 99 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** the example prints a warning that the chat client does not support function
  invoking; it comes from the stand-in client, not from OliviaDB.

## Versions and source

Source: [`adapters/agent-framework`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/agent-framework).
Built and tested against agent-framework-core 1.26.0 (accepts 1.26 up to 2); needs Python 3.11 or later.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDBHistoryProvider and OliviaDBMemoryProvider to our
    Agent Framework agent's context_providers and test that a new agent object with the same
    session id continues the history and recalls a remembered fact.
    ```
