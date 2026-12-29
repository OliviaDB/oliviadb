---
description: "Claude Agent SDK with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Claude Agent SDK

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-claude-agent-sdk
```

Python 3.10 or later.

`OliviaDBSessionStore` is a [`SessionStore`](https://code.claude.com/docs/en/agent-sdk/session-storage)
of the Claude Agent SDK: the SDK mirrors each session transcript to it (`ClaudeAgentOptions(session_store=store)`)
and a session is resumed from it on any host that reaches the server
(`ClaudeAgentOptions(session_store=store, resume=session_id)`, from a working directory matching the first run's).
`append`, `load` and the optional `list_sessions`, `list_session_summaries`, `delete` and `list_subkeys`
(subagent transcripts) are implemented.

<!-- test: adapters/claude-agent-sdk/1-example.py -->
```python
import asyncio
import os

from claude_agent_sdk import get_session_messages_from_store, list_sessions_from_store, project_key_for_directory
from oliviadb import OliviaDbClient
from oliviadb_claude_agent_sdk import OliviaDBSessionStore

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
SID = "11111111-2222-4333-8444-555555555555"
entry = {
    "type": "user",
    "uuid": "00000000-0000-4000-8000-000000000001",
    "parentUuid": None,
    "sessionId": SID,
    "timestamp": "2024-05-01T10:00:01.000Z",
    "cwd": "/work/docs",
    "isSidechain": False,
    "message": {"role": "user", "content": "Where is my order?"},
}

async def main():
    key = {"project_key": project_key_for_directory("/work/docs"), "session_id": SID}
    await OliviaDBSessionStore(client, root=["claude-agent-sdk", "docs"]).append(key, [entry])
    # Another store object (another host would do) reads the session.
    store = OliviaDBSessionStore(client, root=["claude-agent-sdk", "docs"])
    for info in await list_sessions_from_store(store, directory="/work/docs"):
        print(info.session_id, info.first_prompt)
    print([m.type for m in await get_session_messages_from_store(store, SID, directory="/work/docs")])

asyncio.run(main())
```

<!-- test: adapters/claude-agent-sdk/1-example.py.out -->
```text
11111111-2222-4333-8444-555555555555 Where is my order?
['user']
```

## What is stored

`<root>/s/<project_key>/<session_id>`: transcript parts (a batch of entries as JSON
  text, so floats round-trip exactly; an entry above the document size is several parts), subagent
  transcripts under their `subpath`, and a metadata document (write time, the summary sidecar kept by
  compare-and-swap). A retried batch is stored once; `delete` of a session takes its subagents and
  summary with it.

## Options

`OliviaDBSessionStore(client, *, root=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("claude-agent-sdk",)` | Namespace prefix of everything the adapter stores; two roots share nothing |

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
| `RuntimeError` | The summary of a session is busy: too many concurrent appends |

## Limits

* **Nesting:** entries are stored as text, so the server's limit of 100 levels per state document does not apply (160 levels were accepted).
* **Limits:** the SDK still writes the transcript to local disk first (the store is a mirror; a run
  resumed from the store leaves no local copy). Retention is yours: the store never expires anything.

## Versions and source

Source: [`adapters/claude-agent-sdk`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/claude-agent-sdk).
Built and tested against claude-agent-sdk 0.2.200 with the SDK's conformance suite.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, mirror our Claude Agent SDK sessions to OliviaDB with
    OliviaDBSessionStore and test that a second process resumes a session by its id.
    ```
