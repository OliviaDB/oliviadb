# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""The ``teller`` profile of spec/schema/examples/bank.olv through its typed Python code: the same
requests and hand-worked expectations as teller.rs."""

from __future__ import annotations

import os
from collections.abc import Callable
from typing import Any

from bank_teller import Account, AccountStatus, Customer, CustomerKindRetail, Db, Index, Note, Page, Txn
from oliviadb import OliviaDbClient, OliviaDbError

T1 = "2026-11-30T08:00:00.000000Z"
T2 = "2026-12-01T09:30:00.000000Z"


def status(f: Callable[[], Any]) -> int:
    try:
        f()
    except OliviaDbError as e:
        return e.status
    raise AssertionError("expected a refusal")


db = Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"]))

# get Customer/{id} fields(name, branch, kind): the case without the fields it hides.
n = db.get(Customer.key("C1"))
assert (n.id, n.name, n.branch, n.kind) == ("C1", "Ada Lovelace", "B1", CustomerKindRetail()), n
# A key that needs percent-encoding ("C 4/x" is Customer/C%204%2Fx).
assert Customer.key("C 4/x").path.text == "Customer/C%204%2Fx"
assert db.get(Customer.key("C 4/x")).name == "Di Slash"
# Another branch's customer is hidden by rows: 404, as if absent.
assert status(lambda: db.get(Customer.key("C2"))) == 404
assert status(lambda: db.get(Customer.key("C9"))) == 404

# list Customer/{id}/Account
p = db.list(Customer.key("C1").accounts())
assert (len(p.nodes), p.next) == (1, None)
a = p.nodes[0]
assert (a.number, a.currency, str(a.balance), a.status) == ("A1", "EUR", "100.00", AccountStatus.OPEN), a


# range Customer/{id}/Account/{n}/Txn by posted limit 100: newest first, equal keys in the order
# inserted; pages of two.
def amounts(pg: Page[Txn]) -> list[str]:
    return [str(t.amount) for t in pg.nodes]


txns = Customer.key("C1").account("A1").txns()
p1 = db.list(txns, limit=2)
assert amounts(p1) == ["-12.00", "-4.50"]
assert (p1.nodes[0].seq, p1.nodes[0].posted.isoformat(), p1.nodes[1].posted.isoformat()) == (
    1,
    "2026-12-01T09:30:00+00:00",
    "2026-11-30T08:00:00+00:00",
)
p2 = db.list(txns, limit=2, after=p1.next)
assert (amounts(p2), p2.next) == (["-3.00"], None)
everything = db.list(txns)
assert amounts(everything) == ["-12.00", "-4.50", "-3.00"]
assert (everything.nodes[1].merchant.text, everything.nodes[1].note) == ("M1", "flat white")
# The two twins with key (T1, 1) are distinct nodes, each named by its ordinal.
assert everything.nodes[1].ordinal and everything.nodes[1].ordinal != everything.nodes[2].ordinal
# prefix: the first key part.
assert amounts(db.list(txns, prefix=T1)) == ["-4.50", "-3.00"]
# More than the grant's limit is refused.
assert status(lambda: db.list(txns, limit=101)) == 403

# update Customer/{id}/Account/{n} fields(status): the patch has no other field.
db.update(Customer.key("C1").account("A1"), Account.Patch(status=AccountStatus.CLOSED))
assert db.list(Customer.key("C1").accounts()).nodes[0].status == AccountStatus.CLOSED

# insert Customer/{id}/Note: an unkeyed twin, at the end, then one before it.
w1 = db.insert(Customer.key("C1").notes(), Note.New(text="called back"))
o1 = (w1.path or "").removeprefix("Customer/C1/Note/~")
w2 = db.insert(Customer.key("C1").notes(), Note.New(text="first"), position=("before", o1))
o2 = (w2.path or "").removeprefix("Customer/C1/Note/~")
assert o1 and o2 < o1, (o2, o1)
# Under another branch's customer the parent is not visible.
assert status(lambda: db.insert(Customer.key("C2").notes(), Note.New(text="x"))) == 404

# lookup card_by_pan -> Customer: the record's root as the get grant shows it.
owner = db.lookup(Index.card_by_pan("4111111111111111"))
assert owner is not None and owner.name == "Ada Lovelace"
assert db.lookup(Index.card_by_pan("5500000000000004")) is None, "another branch's card"
print("dsl teller.py: ok")
