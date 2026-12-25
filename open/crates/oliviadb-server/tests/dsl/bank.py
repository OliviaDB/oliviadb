# SPDX-License-Identifier: Apache-2.0
"""The four tasks of spec/sdk-dsl.md section 5 on the whole-schema package of bank.olv, over HTTP
and over the native protocol, against the data tests/codegen_python.rs loads: the same tasks and
hand-worked expectations as bank.rs."""

from __future__ import annotations

import dataclasses
import datetime
import os
import time
from decimal import Decimal

from bank import Account, AccountStatus, Customer, CustomerKindRetail, Db, Index, MerchantKey, Path
from bank import AccountPath
from bank import Txn as TxnModel
from oliviadb import OliviaDbClient
from oliviadb.dsl import Cmp, Ref, RequestRefusedError, Txn
from oliviadb.native import NativeClient


def tasks(db: Db) -> Customer:
    # 1. A customer with all accounts, their transactions and the cards.
    c = db.get(Customer.key("C1"), tree=True)
    assert (c.id, c.name, c.branch) == ("C1", "Ada Lovelace", "B1"), c
    assert c.kind == CustomerKindRetail(birth_date=datetime.date(1815, 12, 10)), c.kind
    assert c.is_tree
    # node() checks that the path names the model's own key (OliviaDB/oliviadb#343).
    assert c.node().path.text == "Customer/C1"
    try:
        dataclasses.replace(c, path="Customer/OTHER").node()
    except RequestRefusedError as e:
        assert "Customer/OTHER" in str(e), e
    else:
        raise AssertionError("a model with the path of another customer was accepted")
    assert [a.number for a in c.accounts] == ["A1", "A2"]
    a1: Account = c.accounts[0]
    assert (a1.currency, a1.status) == ("EUR", AccountStatus.OPEN)
    # Every level of the path is the one the server gave (OliviaDB/oliviadb#557): a child whose path names
    # another parent, or a twin suffix, is refused; a copy with other fields is not.
    assert a1.node().path.text == "Customer/C1/Account/A1"
    assert dataclasses.replace(a1, currency="USD").node().path.text == "Customer/C1/Account/A1"
    for forged in ("Customer/OTHER/Account/A1", "Customer/C1/Account/A1~01"):
        try:
            dataclasses.replace(a1, path=forged).node()
        except RequestRefusedError:
            pass
        else:
            raise AssertionError(f"a model with the path {forged} was accepted")
    # The path another record was read with (the same number under another customer), and a key
    # changed after the read, are refused.
    other = db.get(Customer.key("C5").account("A1"))
    for what, wrong in (
        ("another record's path", dataclasses.replace(a1, path=other.path)),
        ("a changed key", dataclasses.replace(a1, number="A2")),
    ):
        try:
            wrong.node()
        except RequestRefusedError:
            pass
        else:
            raise AssertionError(f"a model with {what} was accepted")
    # Newest first (posted desc); the two twins of T1 newest first too (spec/path-keys.md, twins under a desc key).
    assert [str(t.amount) for t in a1.txns] == ["-12.00", "-3.00", "-4.50"], a1.txns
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
    assert owner is not None and owner.root is not None and owner.root.id == "C1"
    assert db.lookup(Index.card_by_pan("0000")) is None
    # count and where on a listing; an index range: txn_by_merchant (merchant, posted desc), M1's two
    # entries then M2's one (the index is async: its entries appear after the maintenance pass).
    txns = Customer.key("C1").account("A1").txns()
    assert db.count(txns) == 3
    assert db.count(txns, where=TxnModel.Where(merchant=Ref("M1"))) == 2
    # A reference gives the typed key of its target, which `get` takes (OliviaDB/oliviadb#344).
    t1 = db.list(txns, where=TxnModel.Where(merchant=Ref("M1")))
    mk: MerchantKey = t1.nodes[0].merchant.key()
    assert db.get(mk).id == "M1" and mk.path.text == "Merchant/M1" and t1.nodes[0].merchant.key_parts == ("M1",)
    assert [str(t.amount) for t in db.list(txns, where=TxnModel.Where(merchant=Ref("M2"))).nodes] == ["-12.00"]
    # An enum member and a comparison as where values.
    accounts = Customer.key("C1").accounts()
    assert db.count(accounts, where=Account.Where(status=AccountStatus.OPEN)) == 2
    assert db.count(txns, where=TxnModel.Where(merchant=Cmp(ne=Ref("M1")))) == 1
    by_m1 = Index.txn_by_merchant_range("M1")
    for _ in range(100):
        if db.lookup_count(by_m1) == 2:
            break
        time.sleep(0.1)
    assert db.lookup_count(by_m1) == 2
    r1 = db.lookup_page(by_m1, limit=1)
    r2 = db.lookup_page(by_m1, limit=1, after=r1.next)
    assert len(r1.nodes) == 1 and len(r2.nodes) == 1 and r1.nodes[0].path != r2.nodes[0].path
    assert db.lookup_count(Index.txn_by_merchant_range("M2")) == 1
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
        # A path the server gave as text (``existing``, a lookup hit) is the typed path again (#356);
        # text that names another type, or a listing, is refused.
        text = Customer.key("C1").account("A1").path.text
        assert http.get(AccountPath.from_text(text)).balance == Decimal("80.00")
        for wrong in ("Customer/C1", "Customer/C1/Account", "Customer/C1/Card/A1"):
            try:
                AccountPath.from_text(wrong)
            except RequestRefusedError:
                pass
            else:
                raise AssertionError(wrong)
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
