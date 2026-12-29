---
description: "Memori with OliviaDB: how to install the adapter, what it keeps and how users and sessions are kept apart."
---
<!-- SPDX-License-Identifier: Apache-2.0 -->
# Memori

Part of the [framework adapters](../framework-adapters.md). How a framework's user, session or thread
argument separates data: [Users and tenants](../framework-adapters.md#users).

## Install and use

On PyPI since 0.7.0:

```sh
pip install oliviadb-memori
```

Python 3.10 or later. The example below also uses the OpenAI client (`pip install openai`), which Memori does not install.

[Memori](https://memorilabs.ai/docs/memori-byodb/databases/cockroachdb) with your own database:
`Memori(conn=OliviaDBConnection(client))` keeps conversations, facts, the knowledge graph and
process attributes in OliviaDB. The model below is a stand-in that answers with the number of
messages it got: the second turn gets the first one back from the database.

<!-- test: adapters/memori/1-session.py -->
```python
import contextlib
import io
import json
import os
import threading
import uuid
from http.server import BaseHTTPRequestHandler, HTTPServer

# Memori's fact extraction is its hosted service and receives the conversation. This example
# points it at a closed port, so nothing leaves the machine.
os.environ["MEMORI_API_URL_BASE"] = "http://127.0.0.1:9"

from memori import Memori
from oliviadb import OliviaDbClient
from oliviadb_memori import OliviaDBConnection
from openai import OpenAI

class Model(BaseHTTPRequestHandler):  # a stand-in for the model; use your own
    def do_POST(self):
        n = len(json.loads(self.rfile.read(int(self.headers["Content-Length"])))["messages"])
        body = json.dumps({"id": "1", "object": "chat.completion", "created": 0, "model": "m",
                           "choices": [{"index": 0, "finish_reason": "stop",
                                        "message": {"role": "assistant", "content": f"I got {n} message(s)."}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass

server = HTTPServer(("127.0.0.1", 0), Model)
threading.Thread(target=server.serve_forever, daemon=True).start()
client = OliviaDbClient(
    os.environ["OLIVIADB_URL"],
    api_key=os.environ["OLIVIADB_KEY"],
    ca_file=os.environ["OLIVIADB_CA_FILE"],
)
visit = uuid.uuid4()
for text in ("I am allergic to peanuts.", "What can I not eat?"):
    llm = OpenAI(api_key="unused", base_url=f"http://127.0.0.1:{server.server_port}/v1")
    mem = Memori(conn=OliviaDBConnection(client, root=["memori", "docs"])).llm.register(llm)
    mem.attribution(entity_id="docs-ann", process_id="assistant")
    mem.set_session(visit)
    with contextlib.redirect_stdout(io.StringIO()):  # it prints a banner
        mem.config.storage.build()
    answer = llm.chat.completions.create(model="m", messages=[{"role": "user", "content": text}])
    print(answer.choices[0].message.content)
server.shutdown()
```

<!-- test: adapters/memori/1-session.py.out -->
```text
I got 1 message(s).
I got 3 message(s).
```

## What is stored

| Memori data | Where it is kept |
| --- | --- |
| entities, processes, sessions, conversations, summaries, messages | agent state under `[*root, ...]` (default root `["memori"]`) |
| facts with embeddings, mentions | `[*root, "fact", <entity id>]` |
| knowledge graph triples, process attributes | `[*root, "graph", <entity id>]`, `[*root, "attribute", <process id>]` |
| embeddings are computed | on your host, by Memori |

## Options

`OliviaDBConnection(client, *, root=...)`, given to `Memori(conn=...)`

| Option | Default | Effect |
|---|---|---|
| `client` | required | An `OliviaDbClient`: the address, key and TLS settings are its |
| `root` | `("memori",)` | Namespace prefix of everything the adapter stores; two roots share nothing |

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
| `RuntimeError` | A record that others keep changing: the write is given up |
| `NotImplementedError` | Executing a query: this storage has no query language |

## Limits

* **Limits:** no transaction spans several records (as with Memori's MongoDB driver); recall reads
  an entity's facts and Memori ranks them; the adapter is for the Python SDK.

## Versions and source

Source: [`adapters/memori`](https://github.com/OliviaDB/oliviadb-python/tree/main/adapters/memori).
Built and tested against memori 3.3.6 (tests compare the driver with Memori's SQLite driver).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, connect our Memori app to OliviaDB with OliviaDBConnection
    and test that a second process recalls what the first one was told.
    ```
