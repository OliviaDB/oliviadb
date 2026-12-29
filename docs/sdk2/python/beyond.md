<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: changes, history and agent memory

The same client that the model uses also follows changes, reads the past and keeps an agent's memory
and state. These are calls of the client, beside your classes.

| You want | Call | Needs |
|---|---|---|
| to hear of each change | the change stream under a path | a `watch` grant for the path |
| the data as they were | a read with `as_of`, a version or an RFC 3339 time | `as_of allowed` in the profile; versions are kept for the schema's `history` |
| what an agent was told about somebody | `remember`, `recall` | a key with `write`, `read` |
| a document an agent keeps between runs | state: put, get, search | a key with `write`, `read` |

The classes are those of [the first ten minutes](start.md), with `as_of allowed` and one more grant,
`watch Account/{id}/**`.

??? example "bank.py"

    <!-- test: guide-beyond-python/bank.py -->
    ```python
    from __future__ import annotations

    from dataclasses import dataclass
    from decimal import Decimal

    from oliviadb import schema as olv
    from oliviadb.model import Children, Refusal


    class InsufficientFunds(Exception):
        """What the condition `funds` raises when it refuses a write."""

        def __init__(self, refusal: Refusal) -> None:
            super().__init__("insufficient funds")


    @olv.aggregate()
    @dataclass
    class Account:
        number: str = olv.key("string(12)")
        owner: str = olv.field("string(80)")
        balance: Decimal = olv.field("decimal(12,2)")
        postings: Children[Posting] = olv.children()

        funds = olv.condition("funds", "after balance >= 0", raises=InsufficientFunds)


    @olv.child(Account, unique=True)
    @dataclass
    class Posting:
        ref: str = olv.key("string(36)")
        amount: Decimal = olv.field("decimal(12,2)")


    SCHEMA = olv.Schema(
        "bank",
        1,
        Account,
        Posting,
        profiles=[
            olv.Profile(
                "app",
                [
                    "get Account/{id}/**",
                    "insert Account",
                    "update Account/{id}",
                    "insert Account/{id}/Posting",
                    "watch Account/{id}/**",
                ],
                service="dev",
                settings=["consistency strong, as_of allowed", "idempotency keep 1d"],
            )
        ],
    )
    ```

## The server

<!-- test: guide-beyond-python/01-server.sh -->
```sh
python3 -m oliviadb.schema bank:SCHEMA --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

## The program

`beyond.py`:

<!-- test: guide-beyond-python/beyond.py -->
```python
import os
from decimal import Decimal

from bank import SCHEMA, Account
from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SCHEMA)
ann = db.ref(Account, "A-1")

# Changes: open the stream, then write. Each event is one committed change.
stream = client.change_stream(["Account/A-1"])
opened = db.insert(Account("A-1", "Ann", Decimal("100.00")))
change = next(iter(stream))
print("changed:", change.data["op"], change.data["path"])
stream.close()

# History: the version of a write reads the state at that moment.
account = db.repository(Account).get(ann)
account.balance = Decimal("70.00")
db.save(account)
then = client.request("GET", f"/v1/aggregates/Account/A-1?as_of={opened.version}")
print("balance then:", then["fields"]["balance"], "now:", db.repository(Account).get(ann).balance)

# Agent memory: what was said about a person, recalled within a token budget.
client.remember(
    thread="support-1",
    step_id="support-1-1",
    text="Ann prefers email.",
    facts=[{"entity": "Ann", "attr": "contact", "value": "email"}],
)
print("recalled:", "email" in client.recall("How should we contact Ann?", budget=200)["text"])

# Agent state: a document an agent keeps between runs.
client.state_put(["support", "ann"], "case", {"step": "waiting for the customer"})
print("state:", client.state_get(["support", "ann"], "case")["value"]["step"])
```

<!-- test: guide-beyond-python/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 beyond.py
```

<!-- test: guide-beyond-python/02-run.out -->
```text
changed: insert Account/A-1
balance then: 100.00 now: 70.00
recalled: True
state: waiting for the customer
```

## More of each

* **Changes.** An event carries the change (`op`, `path`, the values the profile lets you see) and its
  position: keep the position and open the stream there to miss nothing
  ([the change stream](../../network-api.md)). Events are those of committed transactions.
* **History.** `repo.list(parent)` takes `as_of` too, with the version of any receipt
  ([reads as of a version](../../network-api.md)). A version older than the history kept is a 410.
* **Memory** has corrections, recall as of a moment, erasure of a person, teams and more
  ([agent memory](../../agent-memory.md)); **state** has lists, search, expiry and revisions
  ([agent state](../../agent-memory.md)).
  Where you have a private and a tenant document of one key, `state_delete(ns, key, visibility="tenant")` deletes that one.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add to our service: a worker that follows the changes under
    <path> and keeps its position, and a read of <entity> as it was at a given time. Grant exactly
    what they need in the profile, and show me the output of a run.
    ```
