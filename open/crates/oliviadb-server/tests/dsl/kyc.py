# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""The ``kyc_agent`` profile of spec/schema/examples/bank.olv through its typed Python code, after
teller.py ran: the same requests and hand-worked expectations as kyc.rs."""

from __future__ import annotations

import itertools
import os
from collections.abc import Callable
from typing import Any

from bank_kyc_agent import (
    Account,
    AccountChange,
    AccountStatus,
    Customer,
    CustomerKindCorporate,
    CustomerKindRetail,
    Db,
    Txn,
)
from oliviadb import OliviaDbClient, OliviaDbError
from oliviadb.dsl import Change
from oliviadb.native import NativeClient


def status(f: Callable[[], Any]) -> int:
    try:
        f()
    except OliviaDbError as e:
        return e.status
    raise AssertionError("expected a refusal")


key = os.environ["OLIVIADB_KEY"]
db = Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=key))

# get Customer/{id}/** except Customer/Account/Txn.note
t = db.get(Customer.key("C2"), tree=True)
assert (t.name, t.branch, t.kind) == ("[masked]", "B2", CustomerKindCorporate(reg_no="HRB 1")), t
assert t.tax_id.startswith("tok:"), t.tax_id
assert [(x.number, x.currency, str(x.balance), x.txns) for x in t.accounts] == [("A9", "USD", "5.50", [])]
assert [(c.pan, c.account.text) for c in t.cards] == [("5500000000000004", "A9")] and t.notes == []

c1 = db.get(Customer.key("C1"), tree=True)
assert c1.kind == CustomerKindRetail(birth_date="[masked]"), c1.kind
a1 = c1.accounts[0]
assert a1.status == AccountStatus.CLOSED, "teller closed it"
assert [(str(x.amount), x.merchant.text) for x in a1.txns] == [("-12.00", "M2"), ("-4.50", "M1"), ("-3.00", "M1")]
assert [x.text for x in c1.notes] == ["first", "called back"], "teller put the second note before the first"
# as_of allowed: the account before teller's update.
old = db.get(Customer.key("C1"), tree=True, as_of=int(os.environ["OLIVIADB_BEFORE"]))
assert old.accounts[0].status == AccountStatus.OPEN
# `get Customer/{id}/**` grants each node of the subtree by its own path, with its subtree.
a1 = db.get(Customer.key("C1").account("A1"), tree=True)
assert (a1.status, len(a1.txns)) == (AccountStatus.CLOSED, 3), a1
# Branch B3 is outside the agent's rows.
assert status(lambda: db.get(Customer.key("C3"), tree=True)) == 404

# search Customer by text budget 4000 tokens
s = db.search(Customer.search(), "HRB")
assert len(s) == 1 and isinstance(s[0].hit, Customer), s
assert (s[0].path, s[0].hit.kind) == ("Customer/C2", CustomerKindCorporate(reg_no="HRB 1"))
assert db.search(Customer.search(), "Lovelace") == [], "a masked name does not rank"
assert status(lambda: db.search(Customer.search(), "HRB", budget=4001)) == 403, "over the budget"


# watch Customer/*/Account: the accounts and their transactions as loaded, then teller's update.
def seen(c: Change[AccountChange]) -> tuple[str, str]:
    return c.op, (c.path if isinstance(c.after or c.before, Account) else "Txn")


expected = [
    ("insert", "Customer/C1/Account/A1"),
    ("insert", "Customer/C2/Account/A9"),
    ("insert", "Txn"),
    ("insert", "Txn"),
    ("insert", "Txn"),
    ("replace", "Customer/C1/Account/A1"),
]
ch = db.watch(Customer.any().accounts(), from_="start", limit=100)
assert [seen(c) for c in ch.changes] == expected, ch.changes
b, a = ch.changes[5].before, ch.changes[5].after
assert isinstance(b, Account) and isinstance(a, Account) and (b.status, a.status) == (AccountStatus.OPEN, AccountStatus.CLOSED)
first = ch.changes[2].after
assert isinstance(first, Txn) and (str(first.amount), first.seq) == ("-4.50", 1)
# Resumed from the batch's position: nothing new.
assert db.watch(Customer.any().accounts(), from_=ch.position).changes == []
# The same records over the native protocol's stream, each with the same idempotency key.
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
with NativeClient.connect_tcp(host, int(port), "token", key) as nat:
    rows = Db(nat)
    stream = rows.watch_stream(Customer.any().accounts(), from_="start")
    got = list(itertools.islice(stream, 6))
    stream.close()
    assert [seen(c) for c in got] == expected
    assert [c.key for c in got] == [c.key for c in ch.changes]
    # A batch is an HTTP request; the stream needs the native protocol.
    try:
        rows.watch(Customer.any().accounts())
        raise AssertionError("a batch over the native protocol")
    except TypeError:
        pass
print("dsl kyc.py: ok")
