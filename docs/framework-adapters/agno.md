---
description: "Agno with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Agno

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-agno
```

Python 3.10 or later.

`OliviaDb` is an Agno [database](https://docs.agno.com/database/overview) (`db=`) for the sessions,
runs, user memories, metrics, evals, knowledge content and traces of agents, teams and workflows. It is
Agno's own `JsonDb` with the table files replaced by OliviaDB documents, so every `BaseDb` method is
Agno's code.

<!-- test: adapters/agno/1-example.py -->
```python
import os

from agno.db.schemas.memory import UserMemory
from oliviadb import OliviaDbClient
from oliviadb_agno import OliviaDb

client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
db = OliviaDb(client, root=["agno", "docs"])
db.upsert_user_memory(UserMemory(memory_id="m1", memory="Likes tea.", user_id="u1", topics=["drinks"]))

# Another database object (another process would do) reads the same rows.
other = OliviaDb(client, root=["agno", "docs"])
print([m.memory for m in other.get_user_memories(user_id="u1")])
print(other.get_all_memory_topics())
```

<!-- test: adapters/agno/1-example.py.out -->
```text
['Likes tea.']
['drinks']
```

With an agent: `Agent(model=..., db=OliviaDb(client), session_id="ticket-1", add_history_to_context=True)`.

## What is stored

A row of an Agno table is a document of the namespace `[*root, "t", <table>]` (default
  root `["agno"]`), as JSON text; a write stores the rows that changed and deletes the rows that the
  table it read had and the new one does not, so two processes that change different rows keep both.

## Options

`OliviaDb(client, *, root=..., ...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("agno",)` | Namespace prefix of everything the adapter stores; two roots share nothing |
| `lock_dir` | a directory of temporary files named after `root` | Where the lock file of a metrics calculation is |
| `id` | `None` | Agno's database id |
| `session_table`, `runs_table`, `memory_table`, `metrics_table`, `component_metrics_table`, `aggregate_metrics_table`, `metrics_refreshes_table`, `eval_table`, `knowledge_table`, `traces_table`, `spans_table` | Agno's names | As Agno's other databases take them |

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
| `NotImplementedError` | `OliviaDb.from_dict` |
| `RuntimeError` | A row whose write is not complete |
| `ValueError` | Two rows with one identity in one write |

## Limits

* **Limits:** every call reads the whole table it works on, as `JsonDb` does (it suits the sessions of a
  service of moderate size). The metrics calculation's lock file is local (`lock_dir`); its table writes
  are compare-and-swap in the server. `OliviaDb.from_dict` is refused: build the database from your own
  configuration, as credentials are not serialised.

## Versions and source

Source: [`adapters/agno`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/agno).
Built and tested against agno 3.3.5 (tests compare every scenario with `JsonDb`).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, give our Agno agents OliviaDb as their db (one session id per
    ticket) and test that a second process continues a session.
    ```
