# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""The four tasks of spec/sdk-dsl.md section 5 on the whole-schema package of bank.olv, over HTTP
and over the native protocol, against the data tests/codegen_python.rs loads: the same tasks and
hand-worked expectations as bank.rs."""

from __future__ import annotations

import dataclasses
import datetime
import os
from decimal import Decimal

from bank import Account, AccountStatus, Customer, CustomerKindRetail, Db, Index, Path
from oliviadb import OliviaDbClient
from oliviadb.dsl import Txn
from oliviadb.native import NativeClient


def tasks(db: Db) -> Customer:
    # 1. A customer with all accounts, their transactions and the cards.
    c = db.get(Customer.key("C1"), tree=True)
    assert (c.id, c.name, c.branch) == ("C1", "Ada Lovelace", "B1"), c
    assert c.kind == CustomerKindRetail(birth_date=datetime.date(1815, 12, 10)), c.kind
    assert c.is_tree
    assert [a.number for a in c.accounts] == ["A1", "A2"]
    a1: Account = c.accounts[0]
    assert (a1.currency, a1.status) == ("EUR", AccountStatus.OPEN)
    # Newest first (posted desc); the two twins of T1 in their insertion order.
    assert [str(t.amount) for t in a1.txns] == ["-12.00", "-4.50", "-3.00"], a1.txns
    assert a1.txns[0].merchant.text == "M2"
    assert [(k.pan, k.account.text) for k in c.cards] == [("4111111111111111", "A1")]
    # A node read leaves the child listings empty and says so.
    n = db.get(Customer.key("C1"))
    assert not n.is_tree and n.accounts == []
    # 2. A page of accounts after a key.
    page = db.list(Customer.key("C1").accounts(), after="A1", limit=50)
    assert [a.number for a in page.nodes] == ["A2"] and page.next is None, page
    # 4. The customer of a card through the unique index, and an untyped read.
    owner = db.lookup(Index.card_by_pan("4111111111111111"))
    assert owner is not None and owner.id == "C1"
    assert db.lookup(Index.card_by_pan("0000")) is None
    anything = db.get_untyped(Path.root("Customer").key("C1"))
    assert (anything.type, anything.fields["name"]) == ("Customer", "Ada Lovelace")
    return c


def balance(db: Db, n: str) -> Decimal:
    return db.get(Customer.key("C1").account(n)).balance


def main() -> None:
    key = os.environ["OLIVIADB_KEY"]
    host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
    http = Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=key))
    native = NativeClient.connect_tcp(host, int(port), "token", key)
    rows = Db(native)
    try:
        # The same reads decoded from JSON (HTTP) and from rows (native) give equal models.
        assert tasks(http) == tasks(rows)
        # 3. A transfer between two accounts of the customer in one transaction, relative.
        for db in (http, rows):
            with db.txn() as t:
                t.update(Customer.key("C1").account("A1"), Account.Patch(add_balance=Decimal("-10.00")))
                t.update(Customer.key("C1").account("A2"), Account.Patch(add_balance=Decimal("10.00")))
            assert t.written is not None
        assert (balance(http, "A1"), balance(http, "A2")) == (Decimal("80.00"), Decimal("20.00"))
        # update_checked: read, change, write back unchanged since the read. Another writer
        # changes the account between the first read and the commit: 412, the function runs again.
        runs = 0

        def bump(t: Txn) -> None:
            nonlocal runs
            runs += 1
            t.update_checked(
                Customer.key("C1").account("A2"), lambda a: dataclasses.replace(a, balance=a.balance + Decimal("1.00"))
            )
            if runs == 1:
                rows.update(Customer.key("C1").account("A2"), Account.Patch(add_balance=Decimal("5.00")))

        http.run_txn(bump)
        assert runs == 2, runs
        # 20.00 + 5.00 by the other writer, then + 1.00 once.
        assert balance(http, "A2") == Decimal("26.00")
        # A transfer between two customers in one transaction (profile ops: txn scope cross),
        # over each transport: 26.00 - 2 x 6.00 on C1's A2, 2 x 6.00 on C5's A5.
        for db in (http, rows):
            with db.txn() as t:
                t.update(Customer.key("C1").account("A2"), Account.Patch(add_balance=Decimal("-6.00")))
                t.update(Customer.key("C5").account("A5"), Account.Patch(add_balance=Decimal("6.00")))
        assert balance(http, "A2") == Decimal("14.00")
        assert http.get(Customer.key("C5").account("A5")).balance == Decimal("12.00")
    finally:
        native.close()
    print("dsl bank.py: all tasks passed over HTTP and the native protocol")


main()
