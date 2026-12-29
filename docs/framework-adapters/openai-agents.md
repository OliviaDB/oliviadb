---
description: "OpenAI Agents SDK with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# OpenAI Agents SDK

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

```sh
python -m pip install oliviadb-openai-agents
```

`OliviaDBSession` is the SDK's session protocol: a conversation's items in order. Pass it to the
runner and the SDK reads the history before each turn and appends the new items after it:
`await Runner.run(agent, "Where is my order?", session=session)`. The example adds and reads
items directly, so it needs no model or API key.

<!-- test: adapters/openai-agents/1-session.py -->
```python
import asyncio
import os

from oliviadb import OliviaDbClient
from oliviadb_openai_agents import OliviaDBSession

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)

async def main():
    session = OliviaDBSession("support-demo", client)
    await session.clear_session()  # start clean when you run this page again
    await session.add_items([{"role": "user", "content": "Give me an email receipt."}])
    # A session object made later (in another process, say) sees the same items.
    resumed = OliviaDBSession("support-demo", client)
    print([i["content"] for i in await resumed.get_items()])

asyncio.run(main())
```

<!-- test: adapters/openai-agents/1-session.py.out -->
```text
['Give me an email receipt.']
```

## What is stored

One document per item under `root` (default `["openai-agents", "sessions"]`,
  one namespace per session id); `ttl_ms=` makes items expire.

## Options

`OliviaDBSession(session_id, client, *, root=..., session_settings=None, ttl_ms=None)`

| Option | Default | Effect |
|---|---|---|
| `session_id` | required | The conversation; the same id gives the same history |
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("openai-agents", "sessions")` | Namespace prefix of everything the adapter stores; two roots share nothing |
| `session_settings` | `None` | The SDK's `SessionSettings` (how many items a read returns) |
| `ttl_ms` | `None` | Items expire this long after they are written |

## Errors

The server's refusals reach you as the client's exceptions (`oliviadb.OliviaDbError` and its
subclasses): `AuthenticationError` (401, the key does not authenticate), `ForbiddenError` (403, the
key's profile does not allow the namespace or field), `TooLargeError` (413), `InvalidRequestError`
(400 or 422), `UnavailableError` and `RateLimitedError` (503 or 429, not done, safe to send again),
`OutcomeUnknownError` (a write was sent and no answer came: read before writing again). The client's
own settings (`retry_for`, `timeout`) apply to every call of the adapter.

## Limits

* **Nesting:** an item's `content` nests at most 99 levels of objects and arrays; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** a single item over 1 MiB is refused with 413. `add_items` is all or nothing only where the
  server refuses an item and within one process: a batch is appended item by item under a lock of the process,
  and the items already appended are deleted again when one fails. Two processes that add to one session
  interleave their items, and a connection that drops mid-batch can leave part of it (the deletes are
  best effort).

## Versions and source

Source: [`adapters/openai-agents`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/openai-agents).
Tested with openai-agents 0.26.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, replace the SQLite session of our OpenAI Agents SDK app with
    OliviaDBSession (one session id per customer) and test that a second process continues the
    conversation.
    ```
