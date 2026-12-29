<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: ten minutes to a first object

You write two classes, start a development server with the schema they give, and run a program that
saves an account, withdraws money in a transaction and is refused when the balance would go below
zero.

You need Python 3.10 or later and the OliviaDB binaries `oliviadb` and `oliviadb-server` on your `PATH`
(from a release archive, Homebrew or a source build: [run the server](../../run.md)).

## 1. Install

```sh
python3 -m venv .venv && . .venv/bin/activate
pip install "oliviadb>=0.7.1"
```

## 2. The classes

`bank.py`. An **aggregate** is a root object with its key; a **child** belongs to one parent and is
stored with it. `funds` is a **condition** the server checks on every write that asks for it, and
`raises` is the exception your program gets when it refuses. The **profile** says what the program
may do; `dev` is the principal of the key below.

<!-- test: guide-model-python/bank.py -->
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
            ["get Account/{id}/**", "insert Account", "update Account/{id}", "insert Account/{id}/Posting"],
            service="dev",
            settings=["consistency strong", "idempotency keep 1d"],
        )
    ],
)
```

## 3. The server

The first command writes the schema from the classes. The second starts a server for this machine
only, with that schema and a key in `oliviadb-dev/api-key`.
It runs in the background; `kill $(cat oliviadb.pid)` stops it.

<!-- test: guide-model-python/01-server.sh -->
```sh
python3 -m oliviadb.schema bank:SCHEMA --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

`oliviadb dev` is for your own machine: plain HTTP on the loopback address. For a server that others
reach, see [connect](../../connect.md) and [run the server](../../run.md).

### With Docker only

The image holds the server, so you need no `oliviadb` command. After `python3 -m oliviadb.schema bank:SCHEMA --out schema.olv`, this starts a server
with your schema, a new key for the principal `dev`, and copies the certificate the server made.
`docker rm -f oliviadb` removes it with its data.

```sh
export OLIVIADB_API_KEY=$(openssl rand -hex 24)
docker run -d --name oliviadb -p 127.0.0.1:8443:8443 \
  -e OLIVIADB_API_KEY -e OLIVIADB_PRINCIPAL=dev -e OLIVIADB_DEMO=0 \
  -e OLIVIADB_SCHEMA=/schema.olv -v "$PWD/schema.olv:/schema.olv:ro" \
  ghcr.io/oliviadb/oliviadb:0.7.1
until docker cp oliviadb:/data/tls/server.pem server.pem 2>/dev/null &&
  curl -fs --cacert server.pem -o /dev/null https://localhost:8443/readyz; do sleep 0.5; done
export OLIVIADB_URL=https://localhost:8443
```

The server speaks TLS, so pass the certificate to the client in `app.py`, and run it in the same shell:

```python
client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_API_KEY"], ca_file="server.pem")
```

## 4. The program

`app.py`:

<!-- test: guide-model-python/app.py -->
```python
import os
from decimal import Decimal

from bank import SCHEMA, Account, InsufficientFunds, Posting
from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb, Tx

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SCHEMA)  # fails here if the classes and the server's schema differ
accounts = db.repository(Account)
ann = db.ref(Account, "A-1")  # an address: nothing is read yet

db.insert(Account("A-1", "Ann", Decimal("100.00")))

account = accounts.get(ann)
account.owner = "Ann Baker"
db.save(account)  # refused if somebody else changed the account since it was read


def withdraw(tx: Tx, amount: Decimal, ref: str) -> None:
    tx.increment(ann, lambda a: a.balance, -amount)
    tx.require(ann, lambda a: a.funds)  # balance >= 0 after the transaction, or nothing is written
    tx.insert_under(ann, Posting(ref, -amount))


db.run_txn(lambda tx: withdraw(tx, Decimal("30.00"), "p-1"))
try:
    db.run_txn(lambda tx: withdraw(tx, Decimal("500.00"), "p-2"))
except InsufficientFunds as refused:
    print("refused:", refused)

account = accounts.get(ann, fetch=lambda a: [a.postings])
print(account.owner, account.balance, [(p.ref, str(p.amount)) for p in account.postings])
```

<!-- test: guide-model-python/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 app.py
```

It prints:

<!-- test: guide-model-python/02-run.out -->
```text
refused: insufficient funds
Ann Baker 70.00 [('p-1', '-30.00')]
```

What happened:

* `insert` created the account. A second run is refused as "already exists": the development server
  keeps its data in `oliviadb-dev/data`.
* `save` sent the one field that changed, on the condition that the node was as read.
* `run_txn` ran `withdraw` and sent the balance change, the condition and the new posting as one
  request. The second withdrawal broke `funds`, so nothing of it was written.
* The last read fetched the account with its postings.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to this Python project: model our <entity> and
    its children as dataclasses marked for oliviadb.schema, write schema.olv from them, start
    `oliviadb dev` with it, and add a test that inserts, saves and reads one object against that
    server. Run the test and show me its output.
    ```
