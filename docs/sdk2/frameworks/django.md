<!-- SPDX-License-Identifier: Apache-2.0 -->
# Django

A Django application that keeps its accounts in OliviaDB. The classes are plain dataclasses, not Django models: the Django ORM, admin and migrations do not apply to them; Django keeps serving requests, and its own apps keep their own database if they need one.

In a virtual environment, with the file `requirements.txt` below:

```sh
python3 -m venv .venv && . .venv/bin/activate
pip install "oliviadb>=0.7.1" -r requirements.txt
```

The configuration is three environment variables: `OLIVIADB_URL`, `OLIVIADB_API_KEY` and, for a
private certificate authority, `OLIVIADB_CA_FILE` ([every option](../python/connect.md)). In
production, deploy the schema of the classes first ([schema changes](../python/deploy.md)); the
profile's `service=` is the principal of your key.

`requirements.txt`:

<!-- test: guide-django/requirements.txt -->
```text
django==6.1.4
```

## The model and the use cases

The same small bank in each framework guide: accounts, postings, one rule. See
[the model](../python/model.md) for the marks and [transactions](../python/transactions.md) for
`run_txn`.

`bank.py`:

<!-- test: guide-django/bank.py -->
```python
from __future__ import annotations

from dataclasses import dataclass
from decimal import Decimal

from oliviadb import schema as olv
from oliviadb.model import Children, Refusal


class AccountNotFound(Exception):
    def __init__(self, refusal: Refusal) -> None:
        super().__init__("no such account")


class AccountExists(Exception):
    def __init__(self, refusal: Refusal) -> None:
        super().__init__("the account exists already")


class InsufficientFunds(Exception):
    def __init__(self, refusal: Refusal) -> None:
        super().__init__("insufficient funds")


@olv.aggregate(not_found=AccountNotFound, already_exists=AccountExists)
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
                "list Account/{id}/Posting limit 100",
                "watch Account/{id}/**",
            ],
            service="dev",
            settings=["consistency strong", "idempotency keep 1d"],
        )
    ],
)
```

The use cases know nothing of the web framework. `withdraw` takes the request's own key, so a
repeated request is done once:

`service.py`:

<!-- test: guide-django/service.py -->
```python
"""The use cases, with no web framework in them."""

from decimal import Decimal

from bank import Account, Posting
from oliviadb.model import AlreadyCommitted, EntityDb, Tx
from oliviadb.v2 import Cursor


def open_account(db: EntityDb, number: str, owner: str, balance: Decimal) -> None:
    db.insert(Account(number, owner, balance))


def account(db: EntityDb, number: str) -> dict[str, str]:
    a = db.repository(Account).get(db.ref(Account, number))
    return {"number": a.number, "owner": a.owner, "balance": str(a.balance)}


def withdraw(db: EntityDb, number: str, amount: Decimal, ref: str) -> None:
    address = db.ref(Account, number)

    def work(tx: Tx) -> None:
        tx.increment(address, lambda a: a.balance, -amount)
        tx.require(address, lambda a: a.funds)
        tx.insert_under(address, Posting(ref, -amount))

    try:
        db.run_txn(work, key=f"withdraw:{number}:{ref}")
    except AlreadyCommitted:
        pass  # the same request again: it was done


def postings(db: EntityDb, number: str, after: str | None, limit: int) -> dict[str, object]:
    listing = db.repository(Posting).list(db.ref(Account, number)).limit(limit)
    if after:
        listing = listing.after(Cursor(after))
    page = listing.page()
    return {
        "items": [{"ref": p.ref, "amount": str(p.amount)} for p in page.items],
        "next": str(page.cursor) if page.cursor else None,
    }
```

## The project

* **Lifecycle:** one client and one `EntityDb` per process, opened at the first request.
* **Errors:** a middleware maps the refusals to status codes for every view.
* **Validation:** use your forms or serializers as usual before the use case.

`database.py`:

<!-- test: guide-django/database.py -->
```python
import atexit
import functools
import os

import telemetry
from bank import SCHEMA
from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb


@functools.cache
def database() -> EntityDb:
    """One client and one EntityDb per process, opened at the first request: after a server's
    worker processes have forked, and not while `manage.py` runs other commands."""
    client = OliviaDbClient(
        os.environ["OLIVIADB_URL"],
        api_key=os.environ["OLIVIADB_API_KEY"],
        ca_file=os.environ.get("OLIVIADB_CA_FILE"),
        timeout=5.0,
        **telemetry.CLIENT,
    )
    atexit.register(client.close)
    return EntityDb.open(client, SCHEMA)
```

`errors.py`:

<!-- test: guide-django/errors.py -->
```python
from decimal import InvalidOperation

import telemetry
from bank import AccountExists, AccountNotFound, InsufficientFunds
from django.http import JsonResponse
from oliviadb import InvalidRequestError, UnavailableError
from oliviadb.model import ConcurrentUpdate, InvalidCursorError, OutcomeUnknown

STATUS = {AccountNotFound: 404, AccountExists: 409, InsufficientFunds: 422, OutcomeUnknown: 504, UnavailableError: 503, InvalidCursorError: 400, InvalidRequestError: 400, ConcurrentUpdate: 409, InvalidOperation: 400}


class Refusals:
    """Middleware: the refusals of the database as responses, in one place."""

    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        telemetry.TRACEPARENT.set(request.headers.get("traceparent"))
        return self.get_response(request)

    def process_exception(self, request, e):
        status = next((code for kind, code in STATUS.items() if isinstance(e, kind)), None)
        return None if status is None else JsonResponse({"detail": str(e)}, status=status)
```

`views.py`:

<!-- test: guide-django/views.py -->
```python
import json
from decimal import Decimal

import service
import telemetry
from database import database
from django.http import HttpResponse, JsonResponse
from django.views.decorators.csrf import csrf_exempt
from django.views.decorators.http import require_GET, require_POST


# csrf_exempt: an API for programs, which authenticate with a header and not with a cookie.
@csrf_exempt
@require_POST
def create(request):
    body = json.loads(request.body)
    service.open_account(database(), body["number"], body["owner"], Decimal(body["balance"]))
    return HttpResponse(status=201)


@require_GET
def metrics(request):
    return HttpResponse(telemetry.metrics(), content_type="text/plain")


@require_GET
def read(request, number):
    return JsonResponse(service.account(database(), number))


@csrf_exempt
@require_POST
def withdraw(request, number):
    amount = Decimal(json.loads(request.body)["amount"])
    if amount < 0:
        return JsonResponse({"detail": "amount must not be negative"}, status=400)
    service.withdraw(database(), number, amount, request.headers["Idempotency-Key"])
    return HttpResponse(status=201)


@require_GET
def postings(request, number):
    limit = min(int(request.GET.get("limit", 20)), 100)
    return JsonResponse(service.postings(database(), number, request.GET.get("after"), limit))
```

`urls.py`:

<!-- test: guide-django/urls.py -->
```python
from django.urls import path

import views

urlpatterns = [
    path("metrics", views.metrics),
    path("accounts", views.create),
    path("accounts/<str:number>", views.read),
    path("accounts/<str:number>/withdrawals", views.withdraw),
    path("accounts/<str:number>/postings", views.postings),
]
```

`settings.py`:

<!-- test: guide-django/settings.py -->
```python
# Only what OliviaDB needs; keep the rest of your settings.
SECRET_KEY = "only-for-development"
ALLOWED_HOSTS = ["localhost", "127.0.0.1", "testserver"]
ROOT_URLCONF = "urls"
MIDDLEWARE = ["errors.Refusals"]
DATABASES = {}  # the accounts are in OliviaDB
```

## Test it

Django's test client against a server of its own (needs `oliviadb-server` and `openssl`,
[testing](../python/testing.md)):

`test_views.py`:

<!-- test: guide-django/test_views.py -->
```python
import os
import unittest

import django
from bank import SCHEMA
from oliviadb.testing import OliviaDbServer

os.environ.setdefault("DJANGO_SETTINGS_MODULE", "settings")
django.setup()

from django.test import Client  # noqa: E402  (after django.setup)


class ViewsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        SCHEMA.write("test-schema.olv")
        cls.server = OliviaDbServer(schema="test-schema.olv", principal="dev").start()
        os.environ.update(OLIVIADB_URL=cls.server.http_url, OLIVIADB_API_KEY=cls.server.key, OLIVIADB_CA_FILE=cls.server.ca_file)

    @classmethod
    def tearDownClass(cls):
        cls.server.stop()

    def test_the_flow(self):
        web = Client()

        def post(url, body, **headers):
            return web.post(url, body, content_type="application/json", headers=headers)

        new = {"number": "A-1", "owner": "Ann", "balance": "100.00"}
        self.assertEqual(post("/accounts", new).status_code, 201)
        self.assertEqual(post("/accounts", new).status_code, 409)
        self.assertEqual(web.get("/accounts/none").status_code, 404)
        url = "/accounts/A-1/withdrawals"
        for _ in range(2):  # the second call is the same request: done once
            self.assertEqual(post(url, {"amount": "30.00"}, **{"Idempotency-Key": "w-1"}).status_code, 201)
        self.assertEqual(post(url, {"amount": "500.00"}, **{"Idempotency-Key": "w-2"}).status_code, 422)
        self.assertEqual(web.get("/accounts/A-1").json()["balance"], "70.00")
        self.assertEqual(web.get("/accounts/A-1/postings").json()["items"], [{"ref": "w-1", "amount": "-30.00"}])
        self.assertEqual(web.get("/accounts/A-1/postings?after=junk").status_code, 400)
        self.assertIn('oliviadb_requests_total{status="200"}', web.get("/metrics").content.decode())


if __name__ == "__main__":
    unittest.main()
```

<!-- test: guide-django/01-test.sh -->
```sh
OLIVIADB_SERVER_BIN=$(command -v oliviadb-server) python3 -m unittest test_views
```

## Run it

A development server with the schema of the classes, and the application against it
([ten minutes to a first object](../python/start.md) explains the first two lines):

The script starts both, calls the service and stops it; to keep the service up, run its line
without the lines after it.

<!-- test: guide-django/02-run.sh -->
```sh
python3 -m oliviadb.schema bank:SCHEMA --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
OLIVIADB_URL=http://127.0.0.1:8443 OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) django-admin runserver 8000 --pythonpath=. --settings=settings --noreload > app.log 2>&1 &
app=$!
trap 'kill $app' EXIT
until curl -s -o /dev/null http://127.0.0.1:8000/accounts/none; do kill -0 $app; sleep 0.5; done
curl -fsS -X POST http://127.0.0.1:8000/accounts -H 'Content-Type: application/json' \
  -d '{"number":"A-1","owner":"Ann","balance":"100.00"}'
echo
curl -fsS http://127.0.0.1:8000/accounts/A-1
```

## Deploy it

Run it as any Django service (WSGI or ASGI server). Each worker process opens its own client at its
first request. Under ASGI, plain views run on a thread; in `async def` views use `AsyncEntityDb`.

## A later request: ETag and If-Match

A client reads in one request and writes in a later one. Send the version of what you showed as the
`ETag` of the `GET` (the node's `version` in double quotes), take it back from the `If-Match` header of
the write, and give it to the write:

```python
db.save(customer, if_version=if_match.strip('"'))
```

Answer 412 to the concurrent update that follows when the node was written since, and 400 to a text
that is not a version. The rules, and a program that runs them:
[transactions](../python/transactions.md#if-version).

## Settings

| Variable | Default | What it is |
|---|---|---|
| `OLIVIADB_URL` | none | the server |
| `OLIVIADB_API_KEY` | none | the service's key |
| `OLIVIADB_CA_FILE` | the system's trust | the certificate authority of a private server certificate |

Timeouts, retries and the other options of the client are on [connect and configure](../python/connect.md).

## Metrics and traces

`telemetry.py` counts the requests to the database and those sent again, and hands the caller's W3C
`traceparent` on with each of them, so the server's spans join your trace. The application serves the
counts at `/metrics`; keep that route away from your users. The server has its own
[metrics](../../observability.md).

`telemetry.py`:

<!-- test: guide-django/telemetry.py -->
```python
"""What the application tells about its use of the database: counts and the caller's trace."""

from collections import Counter
from contextvars import ContextVar
from typing import Any

from oliviadb import RequestEvent, RetryEvent

COUNTS: Counter[str] = Counter()
TRACEPARENT: ContextVar[str | None] = ContextVar("traceparent", default=None)


def requested(e: RequestEvent) -> None:
    COUNTS[f'oliviadb_requests_total{{status="{e.status}"}}'] += 1


def retried(_: RetryEvent) -> None:
    COUNTS["oliviadb_retries_total"] += 1


# given to the client: every request carries the trace of the request being served
CLIENT: dict[str, Any] = {"traceparent": TRACEPARENT.get, "on_request": requested, "on_retry": retried}


def metrics() -> str:
    """Prometheus text format."""
    return "".join(f"{name} {n}\n" for name, n in sorted(COUNTS.items()))
```

## Follow the changes

A worker of its own reads the [change stream](../python/beyond.md). Its key needs the `watch` grant
of the profile.

`follow.py`:

<!-- test: guide-django/follow.py -->
```python
"""Follows the changes of one account. The position is kept after each change is handled, so
that a restart misses nothing; a change may then be seen twice, never lost."""

import os
import pathlib
import sys

from oliviadb import OliviaDbClient

client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_API_KEY"])
saved = pathlib.Path("follow.position")
start = saved.read_text() if saved.exists() else "now"
stream = client.change_stream([f"Account/{sys.argv[1]}"], start)
print("following", flush=True)
for change in stream:
    print(change.data["op"], change.data["path"], flush=True)  # your handler
    saved.write_text(change.id)
```

`write.py` makes something to follow:

<!-- test: guide-django/write.py -->
```python
import os
import sys
from decimal import Decimal

from bank import SCHEMA, Account
from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb

client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SCHEMA)
number = sys.argv[1]
if sys.argv[2] == "open":
    db.insert(Account(number, "Ann", Decimal("1.00")))
else:
    account = db.repository(Account).get(db.ref(Account, number))
    account.balance += Decimal("1.00")
    db.save(account)
```

With the server of the run above: the follower is stopped, a change is made, and the next start
gets it.

<!-- test: guide-django/03-follow.sh -->
```sh
export OLIVIADB_URL=http://127.0.0.1:8443 OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key)
lines() { until [ "$(wc -l < follow.log)" -ge $1 ]; do sleep 0.2; done; sleep 0.5; }

python3 follow.py F-1 > follow.log &
follower=$!
lines 1
python3 write.py F-1 open
lines 2
kill $follower
python3 write.py F-1 add    # nobody is following
python3 follow.py F-1 >> follow.log &
follower=$!
lines 4
kill $follower
cat follow.log
```

<!-- test: guide-django/03-follow.out -->
```text
following
insert Account/F-1
following
replace Account/F-1
```

## Users and permissions

The service talks to OliviaDB with its own key, so the server sees the service's principal and its
profile. Your application authenticates its users and decides what each may do, before it calls the
use case. To have the database itself limit what a user's request can touch, see
[identity and access](../../identity-access.md).

## Change streams, totals, search

Use the client's own methods or the generated client beside the model
([queries](../../queries.md), [typed clients](../../typed-clients.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, add OliviaDB to our Django project as on the Django page of the
    SDK 2.0 guides: our classes as the model, one client per process, the refusals mapped to HTTP
    status codes in one place, and a test against OliviaDbServer. Run it and show me the output.
    ```
