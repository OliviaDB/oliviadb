---
description: "Google ADK with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Google ADK

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

```sh
python -m pip install oliviadb-google-adk
```

`OliviaDBSessionService` keeps ADK sessions with their events and the session, user (`user:`) and
app (`app:`) state; `OliviaDBMemoryService` is the long-term memory with ranked search per app and
user. Give both to the `Runner`:
`Runner(agent=agent, app_name="concierge", session_service=sessions, memory_service=memory)`.
The example uses the services directly, so it needs no model.

<!-- test: adapters/google-adk/1-session.py -->
```python
import asyncio
import os

from google.adk.events.event import Event
from google.genai import types
from oliviadb import OliviaDbClient
from oliviadb_google_adk import OliviaDBMemoryService, OliviaDBSessionService

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
ROOT = ("google-adk", "docs")

async def main():
    sessions = OliviaDBSessionService(client, root=ROOT)
    session = await sessions.create_session(app_name="concierge", user_id="ann", state={"user:name": "Ann"})
    said = types.Content(role="user", parts=[types.Part(text="I am allergic to peanuts.")])
    await sessions.append_event(session, Event(author="user", content=said))

    # A new service instance (a new process would do) reads the session back.
    again = await OliviaDBSessionService(client, root=ROOT).get_session(
        app_name="concierge", user_id="ann", session_id=session.id
    )
    print(len(again.events), again.state["user:name"])

    # Long-term memory: add the session, then search it from another session of the same user.
    memory = OliviaDBMemoryService(client, root=ROOT)
    await memory.add_session_to_memory(again)
    found = await memory.search_memory(app_name="concierge", user_id="ann", query="peanuts")
    print(found.memories[0].content.parts[0].text)

asyncio.run(main())
```

<!-- test: adapters/google-adk/1-session.py.out -->
```text
1 Ann
I am allergic to peanuts.
```

## What is stored

Under `root` (default `["google-adk"]`): a document per session, the session's
  events appended one document each, one document of app state and one per user's state; memory
  is one searchable document per event with text, per app and user.

## Options

`OliviaDBSessionService(client, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("google-adk",)` | Namespace prefix of everything the adapter stores; two roots share nothing |

`OliviaDBMemoryService(client, *, root=..., only_matches=True, min_score=None)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("google-adk",)` | Namespace prefix of everything the adapter stores; two roots share nothing |
| `only_matches` | `True` | Return only memories that share a word with the query, as ADK's in-memory service does; `False` ranks every memory of the user |
| `min_score` | `None` | Drop memories that score below it (rank-fusion scores, about 0.01 to 0.05) |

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
| ADK's `AlreadyExistsError` | Creating a session with an id that exists |
| ADK's `SessionNotFoundError` | A session that is not there |
| ADK's `StaleSessionError` | Appending to a `Session` object that is behind the stored one; load it again |
| `RuntimeError` | Too many concurrent updates of one state document |

## Limits

* **Nesting:** a value in session state nests at most 98 levels of objects and arrays, one in an event's `state_delta` 97; a deeper one is refused (422), because the server's state documents nest at most 100.
* **Limits:** one event over 1 MiB is refused with 413. `append_event` raises ADK's `StaleSessionError` for a
  `Session` object that is behind the stored session (another writer appended since it was loaded, or two
  appends on one `Session` object at once), and stores nothing; as of 0.6.0, load the session again and append
  to that. `OliviaDBMemoryService(client, root=..., only_matches=True, min_score=None)`: by default only
  memories that share a word with the query are returned (as ADK's in-memory service does); `only_matches=False`
  ranks every memory of the user, so an unrelated query still returns some. `min_score` is on the rank-fusion
  scale, about 0.01 to 0.05, so a value such as 0.5 returns nothing, even for an exact match.

## Versions and source

Source: [`adapters/google-adk`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/google-adk).
Built and tested against google-adk 2.15.1 (accepts 2.15 up to 3); needs Python 3.11 or later.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, pass OliviaDBSessionService and OliviaDBMemoryService to our
    ADK Runner under their own root namespace, and test that user state set in one session is
    visible in the next and that add_session_to_memory then search_memory finds the session.
    ```
