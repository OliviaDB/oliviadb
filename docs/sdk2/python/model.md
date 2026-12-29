<!-- SPDX-License-Identifier: Apache-2.0 -->
# Python: the model

Your classes are what the SDK reads, writes and returns. A mark on a class or a field says what the
database needs to know: the key, the sizes, what belongs to what. From the marks comes the schema;
[ten minutes to a first object](start.md) shows the whole path, this page shows the marks.

A marked class is a dataclass or a pydantic model. The words:

| Word | Is |
|---|---|
| aggregate | a root object and everything that belongs to it: stored and guarded together |
| child | a node that belongs to one parent |
| key | what names a node among its siblings |
| address | the chain of types and keys from the root: `db.ref(Customer, "c1").child(Order, "o-1")` |

## A model with all the marks

`shop.py`:

<!-- test: guide-model-python-classes/shop.py -->
```python
from __future__ import annotations

import enum
from dataclasses import dataclass
from decimal import Decimal

from oliviadb import schema as olv
from oliviadb.model import Children, Ref, Refusal, Version


class EmailTaken(Exception):
    def __init__(self, refusal: Refusal) -> None:
        super().__init__("another customer has this email")


class CreditExceeded(Exception):
    def __init__(self, refusal: Refusal) -> None:
        super().__init__("over the credit limit")


@olv.value
class Email:
    """A value type: your own class, stored as its one field."""

    text: str = olv.field("string(120)")

    def __post_init__(self) -> None:
        if "@" not in self.text:
            raise ValueError(f"not an email address: {self.text!r}")


class Segment(enum.Enum):
    """The value of a member is the code that is stored."""

    RETAIL = "R"
    BUSINESS = "B"


@olv.aggregate()
@dataclass
class Manager:
    id: str = olv.key("string(8)")
    name: str = olv.field("string(80)")


@olv.aggregate()
@dataclass
class Customer:
    id: str = olv.key("string(32)")
    email: Email = olv.field()
    segment: Segment = olv.field()
    manager: Ref[Manager] | None = olv.field()
    owed: Decimal = olv.field("decimal(12,2)")
    credit: Decimal = olv.field("decimal(12,2)")
    note: str | None = olv.field("string(200)", pii=True)
    orders: Children[Order] = olv.children()
    version: Version = olv.version()

    within_credit = olv.condition("within_credit", "after owed <= credit", raises=CreditExceeded)


@olv.child(Customer, unique=True)
@dataclass
class Order:
    number: str = olv.key("string(36)")
    total: Decimal = olv.field("decimal(12,2)")


@olv.projection(Customer)
@dataclass
class CustomerContact:
    """Part of a customer, to read only."""

    id: str = olv.key()
    email: Email = olv.field()


SHOP = olv.Schema(
    "shop",
    1,
    Manager,
    Customer,
    Order,
    indexes=[olv.Index("customer_by_email", Customer, ["email"], unique=True, raises=EmailTaken)],
    profiles=[
        olv.Profile(
            "app",
            [
                "get Manager/{id}",
                "insert Manager",
                "get Customer/{id}/**",
                "insert Customer",
                "update Customer/{id}",
                "insert Customer/{id}/Order",
                "list Customer/{id}/Order limit 100",
                "lookup customer_by_email -> Customer",
            ],
            service="dev",
            settings=["consistency strong", "idempotency keep 1d", "txn scope cross"],
        )
    ],
)
```

The **profile** says what a program with the key may do: here the service `dev`, the principal of
the development server's key. In your deployment name the principal of your own key. A grant that is
missing refuses the call with 403. `idempotency keep 1d` lets the server remember a write for a day,
so that the SDK can send it again safely when an answer is lost.

## The marks

| Mark | Says | Note |
|---|---|---|
| `@olv.aggregate()` | a root type | `not_found=`, `already_exists=` name your exceptions |
| `@olv.child(Parent)` | a child type of `Parent` | `unique=True`: one child per key; `duplicate=True`: twins may share a key |
| `olv.key(type)` | a key part, in the order of the class | |
| `olv.field(type)` | a field | `pii="name"` or `pii=True` marks personal data; `label=`, `renamed_from=` |
| `olv.children()` | the fetched children of one type | not a stored field |
| `olv.version()` | the version the node was read at | not a stored field |
| `olv.condition(name, text, raises=)` | a rule the server can check | `after ...` speaks of the result of a write |
| `olv.value` | a value type of one field | its constructor runs when it is read |
| `olv.projection(Of)` | a class that reads part of a node | read only |
| `olv.Index(name, on, fields, unique=, raises=)` | an index | a unique one gives `find_by` |
| `olv.Profile(name, grants, service=, settings=)` | what a principal may do | see [the access language](../../schema-language.md) |

### Types

| Python | Stored as |
|---|---|
| `str` | `text`; give `"string(n)"` for a bounded one |
| `bool`, `int`, `float` | `bool`, `int64`, `float64` |
| `datetime.date`, `datetime.datetime` | `date`, `timestamp` |
| `Decimal` | give `"decimal(precision,scale)"` |
| an `enum.Enum` with string values | `enum`: each value is the code that is stored |
| `Ref[T]` | a stored reference to a `T` |
| a `@olv.value` class | the type of its one field |
| `X \| None` | an optional field |

A field whose type has no size in the mark and none in the annotation (pydantic's
`StringConstraints(max_length=)`, `Field(max_digits=, decimal_places=)`) stops the emitter with an
error that names it.

## Model your domain

Say `unique=True` on a child whose key identifies it: there is one such child per parent, and you can
insert it with its own children in one transaction. Say `duplicate=True` where several children may
have the same key; the server then names each by the key and an ordinal, which is known once the
insert has committed.

The address of a `unique=True` child is known before it is stored, so its own children go in the same
transaction (here `Order` under `Customer`, and a `unique=True` child `Line` under `Order`):

```python
def place(tx):
    tx.insert_under(ann, Order("o-1"))
    order = ann.child(Order, "o-1")
    tx.insert_under(order, Line("1", "lamp"))
    tx.insert_under(order, Line("2", "chair"))

db.run_txn(place)
```

A `@olv.value` class holds **one** field. A value of several parts, such as an amount with its
currency or a postal address, is not a field type: store its parts as fields and give the value back
from a method, as `Purchase.total()` does below. Where a node has several of them, make them
children.

An index on a child type lists the nodes of **all** parents. `list_by` names an index by its fields
and walks it in its order, so an index on `placed desc` gives the newest first. With
`(status, placed)` and one value, for `status`, it gives the nodes of that status, newest first. A node in such a list does not say which parent it belongs to: keep the
parent's key in a field. Give a child that you list this way a key that is unique under its parent
(`unique=True`), and grant the index to the profile (`lookup <index> -> <aggregate>`).

`delete` removes a node with everything below it.

`domain.py`:

<!-- test: guide-domain-python/domain.py -->
```python
from __future__ import annotations

import datetime
import enum
from dataclasses import dataclass
from decimal import Decimal

from oliviadb import schema as olv
from oliviadb.model import Children


@dataclass
class Money:
    """Not a field type: the node stores its parts and gives the value back."""

    amount: Decimal
    currency: str


class Status(enum.Enum):
    OPEN = "OPEN"
    PAID = "PAID"


@olv.aggregate()
@dataclass
class Buyer:
    id: str = olv.key("string(32)")
    name: str = olv.field("string(120)")
    purchases: Children[Purchase] = olv.children()


@olv.child(Buyer, unique=True)
@dataclass
class Purchase:
    number: str = olv.key("string(36)")
    status: Status = olv.field()
    placed: datetime.datetime = olv.field()
    buyer_id: str = olv.field("string(32)")  # a listing shows the node, not its parent
    amount: Decimal = olv.field("decimal(12,2)")
    currency: str = olv.field("string(3)")

    def total(self) -> Money:
        return Money(self.amount, self.currency)


DOMAIN = olv.Schema(
    "orders",
    1,
    Buyer,
    Purchase,
    indexes=[
        olv.Index("purchase_by_status", Purchase, ["status", "placed desc"]),
        olv.Index("purchase_by_time", Purchase, ["placed desc"]),
    ],
    profiles=[
        olv.Profile(
            "app",
            [
                "get Buyer/{id}/**",
                "insert Buyer",
                "delete Buyer/{id}",
                "insert Buyer/{id}/Purchase",
                "lookup purchase_by_status -> Buyer",
                "lookup purchase_by_time -> Buyer",
            ],
            service="dev",
            settings=["consistency strong", "idempotency keep 1d", "txn scope cross"],
        )
    ],
)
```

<!-- test: guide-domain-python/01-server.sh -->
```sh
python3 -m oliviadb.schema domain:DOMAIN --out domain.olv
oliviadb dev domain.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-domain-python/newest.py -->
```python
import os
from datetime import datetime, timezone
from decimal import Decimal

from domain import DOMAIN, Buyer, Purchase, Status
from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, DOMAIN)

db.insert(Buyer("b1", "Ann"))
db.insert(Buyer("b2", "Bob"))
for number, buyer, day in [("p-1", "b1", 1), ("p-2", "b2", 2), ("p-3", "b1", 3)]:
    placed = datetime(2026, 1, day, 10, tzinfo=timezone.utc)
    db.insert_under(db.ref(Buyer, buyer), Purchase(number, Status.OPEN, placed, buyer, Decimal("10.00"), "EUR"))

purchases = db.repository(Purchase)
for p in purchases.list_by(lambda p: p.placed).limit(2).page().items:
    print(p.number, "of", p.buyer_id, p.total().amount)
print("open:", [p.number for p in purchases.list_by((lambda p: p.status, lambda p: p.placed), (Status.OPEN,))])

db.delete(db.ref(Buyer, "b1"))
print("left:", [p.number for p in purchases.list_by(lambda p: p.placed)])
```

<!-- test: guide-domain-python/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 newest.py
```

<!-- test: guide-domain-python/02-run.out -->
```text
p-3 of b1 10.00
p-2 of b2 10.00
open: ['p-3', 'p-2', 'p-1']
left: ['p-2']
```

## Using it

<!-- test: guide-model-python-classes/01-server.sh -->
```sh
python3 -m oliviadb.schema shop:SHOP --out schema.olv
oliviadb dev schema.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-model-python-classes/try_model.py -->
```python
import os
from decimal import Decimal

from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb, Ref
from shop import SHOP, Customer, CustomerContact, Email, EmailTaken, Manager, Order, Segment

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, SHOP)

db.insert(Manager("m1", "Grace"))
grace = db.ref(Manager, "m1")
ann = Customer("c1", Email("ann@example.com"), Segment.RETAIL, Ref(grace), Decimal("0"), Decimal("500.00"), None)
db.insert(ann)
db.insert_under(ann, Order("o-1", Decimal("40.00")))

found = db.repository(Customer).find_by(lambda c: c.email, Email("ann@example.com"))
assert found is not None
print(found.id, found.segment.name, found.email.text)
print("manager:", db.repository(Manager).get(found.manager).name)
print("contact:", db.repository(CustomerContact).get(db.ref(CustomerContact, "c1")).email.text)

try:
    db.insert(Customer("c2", Email("ann@example.com"), Segment.BUSINESS, None, Decimal("0"), Decimal("0"), None))
except EmailTaken as refused:
    print("refused:", refused)
```

<!-- test: guide-model-python-classes/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 try_model.py
```

<!-- test: guide-model-python-classes/02-run.out -->
```text
c1 RETAIL ann@example.com
manager: Grace
contact: ann@example.com
refused: another customer has this email
```

## Arithmetic on money

A `decimal(12,2)` field is a `decimal.Decimal`, so the arithmetic is Python's own and exact. Make
numbers from text, not from floats, and choose the rounding where a result has more places than the
field:

<!-- test: guide-money-python/money.py -->
```python
from decimal import ROUND_HALF_UP, Decimal

price = Decimal("19.99")
total = price * 3 + Decimal("4.50")
net = (total * Decimal("0.9")).quantize(Decimal("0.01"), ROUND_HALF_UP)  # 10% off, to the cent
print(total, net)
credit = Decimal("50.00")
if net > credit:
    print("over the credit of", credit)
```

<!-- test: guide-money-python/01-run.sh -->
```sh
python3 money.py
```

<!-- test: guide-money-python/01-run.out -->
```text
64.47 58.02
over the credit of 50.00
```

## What is read, and when

* A `Ref` loads nothing: `get(found.manager)` reads it. A target that is gone is the target's
  not-found error.
* `ref.keys` is the target's key as text, level by level with `/` between the levels and `,` between
  the parts of one key; a `/`, `,` or space inside a part is percent-encoded.
* The version of a node you read is the version of that read, not a counter of the node: it moves
  with writes anywhere. To refuse a later request's write when the node changed, see
  [transactions](transactions.md#if-version).
* Children are read when a fetch names them: `repo.get(address, fetch=lambda c: [c.orders])`.
  Iterating a collection that was not fetched raises `NotLoaded`; nothing is shown as empty when it
  was not read.
* An object is built without running `__init__` or pydantic validators. A field that the answer
  does not have raises `NotLoaded` when used.
* Where your access profile hides an optional field, it reads as absent. A masked field reads as
  its mask and is never written. A **projection** reads only the fields it declares, for a profile
  that shows part of a node.

## Objects in memory

Adding to or removing from a collection changes nothing on the server: insert and delete the child
itself. A key cannot be changed. The equality of your class stays as you wrote it.

## Variants: cases as subclasses

A node whose fields depend on its kind is one base class and a subclass for each case. The base has
the key and the common fields and names the discriminator in `discriminator=`; `olv.case` gives a
subclass its value. A read gives the object of the right subclass, so `match` or `isinstance` tells
them apart. A repository of a case class reads only that case, and
raises `OtherCase` for a node of another.

`parties.py`:

<!-- test: guide-variants-python/parties.py -->
```python
from __future__ import annotations

from dataclasses import dataclass

from oliviadb import schema as olv


@olv.aggregate(discriminator="kind")
@dataclass
class Party:
    id: str = olv.key("string(32)")
    name: str = olv.field("string(80)")


@olv.case(Party, person="P")
class Person(Party):
    nick: str = olv.field("string(20)")


@olv.case(Party, company="C")
class Company(Party):
    reg_no: str = olv.field("string(20)")


PARTIES = olv.Schema(
    "parties",
    1,
    Party,
    profiles=[
        olv.Profile(
            "app",
            ["get Party/{id}", "insert Party", "update Party/{id}"],
            service="dev",
            settings=["consistency strong", "idempotency keep 1d", "txn scope cross"],
        )
    ],
)
```

<!-- test: guide-variants-python/01-server.sh -->
```sh
python3 -m oliviadb.schema parties:PARTIES --out parties.olv
oliviadb dev parties.olv --port 8443 > server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fs -o /dev/null http://127.0.0.1:8443/readyz; do sleep 0.2; done
```

<!-- test: guide-variants-python/try_variants.py -->
```python
import os

from oliviadb import OliviaDbClient
from oliviadb.model import EntityDb, OtherCase
from parties import PARTIES, Company, Party, Person

client = OliviaDbClient(os.environ.get("OLIVIADB_URL", "http://127.0.0.1:8443"), api_key=os.environ["OLIVIADB_API_KEY"])
db = EntityDb.open(client, PARTIES)

db.insert(Person("p1", "Ann Lee", nick="ann"))
db.insert(Company("c1", "Acme", reg_no="77-1"))

for key in ["p1", "c1"]:
    match db.repository(Party).get(db.ref(Party, key)):
        case Person(nick=nick):
            print(key, "is a person,", nick)
        case Company(reg_no=number):
            print(key, "is a company,", number)

try:
    db.repository(Person).get(db.ref(Person, "c1"))
except OtherCase as other:
    print(other)
```

<!-- test: guide-variants-python/02-run.sh -->
```sh
OLIVIADB_API_KEY=$(cat oliviadb-dev/api-key) python3 try_variants.py
```

<!-- test: guide-variants-python/02-run.out -->
```text
p1 is a person, ann
c1 is a company, 77-1
Party/c1: asked for a Person, the node is of case company
```

A case can hold several values (`olv.case(Party, company="C", trust="T")`): the class then declares
`kind: Literal["company", "trust"] = olv.discriminator()`. `olv.unknown_case(Party)` marks the class
that a value written by a newer schema is read as. A repository's `change_case` turns a stored node
into another case ([API reference](reference.md)).

The rules of cases:

* Field numbers are one set for the whole aggregate: the common fields, the fields of every case and
  the discriminator each take one.
* A field that several cases have belongs to the common part, the base class.
* A field of a case is required: it cannot be optional and takes no `backfill`. To add something that
  may be absent, add an optional field to the common part. A required field added to a case reads as
  the empty value of its type (`""`, 0) in the nodes written before, and code of the older version
  can no longer insert that case; `schema plan` says so.

## Objects as JSON

An entity is the database's object: besides its fields it holds its key, its version and its links to
other nodes. To answer a web request with JSON, copy the fields you publish into a type of your own (a
Pydantic model or dataclass) and serialize that: your response then stays the same when the model grows, and a field that
must not leave the service is never copied. The guides for [FastAPI](../frameworks/fastapi.md), [Django](../frameworks/django.md) and [Flask](../frameworks/flask.md) do so.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, mark the classes of our <domain> for oliviadb.schema: one
    aggregate per thing that is changed together, a condition for each rule that must always hold,
    and a unique index for each business key. Write schema.olv, start `oliviadb dev` with it and
    show me the schema and the output of one insert and one read.
    ```
