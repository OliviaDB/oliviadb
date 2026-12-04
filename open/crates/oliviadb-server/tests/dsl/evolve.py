# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""Code generated from the next version of bank.olv (Account with field 4 ``memo``) against the
server restarted with that version, whose accounts C1/A1 and C1/A2 were written under the older
one: read by field number, the new field with its declared default (an empty string); an update
writes the node back in the generated layout. The same as evolve.rs."""

from __future__ import annotations

import dataclasses
import os
from decimal import Decimal

from bank_next import Account, AccountStatus, Customer, Db, Path
from oliviadb import OliviaDbClient
from oliviadb.native import NativeClient


def layout(db: Db, n: str) -> str:
    return db.get_untyped(Path.root("Customer").key("C1").child("Account").key(n)).layout


key = os.environ["OLIVIADB_KEY"]
host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
native = NativeClient.connect_tcp(host, int(port), "token", key)
http = Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=key))
rows = Db(native)
try:
    old = layout(http, "A1")
    for db in (http, rows):
        a = db.get(Customer.key("C1").account("A1"))
        assert (a.number, a.balance, a.status, a.memo) == ("A1", Decimal("100.00"), AccountStatus.OPEN, ""), a
        c = db.get(Customer.key("C1"), tree=True)
        assert [(x.number, x.memo) for x in c.accounts] == [("A1", ""), ("A2", "")], c.accounts
    # update_checked over HTTP: read by the older layout, written back in the generated one.
    with http.txn() as t:
        t.update_checked(Customer.key("C1").account("A1"), lambda a: dataclasses.replace(a, memo="moved"))
    new = layout(http, "A1")
    assert new != old, "A1 written back in the generated layout"
    # A patch over the native protocol, the same.
    assert layout(rows, "A2") == old
    rows.update(Customer.key("C1").account("A2"), Account.Patch(memo="n2"))
    assert layout(rows, "A2") == new
    for db in (http, rows):
        c = db.get(Customer.key("C1"), tree=True)
        got = [(x.number, x.balance, x.memo) for x in c.accounts]
        assert got == [("A1", Decimal("100.00"), "moved"), ("A2", Decimal("0.00"), "n2")], got
finally:
    native.close()
print("dsl evolve.py: older versions read by field number, written back in the generated layout")
