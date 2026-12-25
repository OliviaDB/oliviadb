# SPDX-License-Identifier: Apache-2.0
"""Declared conditions, index names, a field of another node and the conflicts of a 409 in the generated
Python (spec/sdk-dsl.md 3.1), over HTTP and over the native protocol. Expected outcomes are worked out
from spec/schema.md 4.21 and spec/native-protocol.md 4.11 and the data written here."""

from __future__ import annotations

import os
from decimal import Decimal
from typing import assert_never

from cond_app import Account, AccountStatus, Customer, Db, IndexName
from oliviadb import ConditionFailedError, ConflictError, OliviaDbClient
from oliviadb.dsl import RequestRefusedError, Cmp, fld
from oliviadb.native import NativeClient


def why(e: ConditionFailedError) -> str:
    c = Account.Condition.of(e)
    match c:
        case Account.Condition.OPEN:
            return "closed"
        case Account.Condition.FUNDS:
            return "no funds"
        case None:
            return "other"
        case _:
            assert_never(c)


def refused(f: object) -> ConditionFailedError:
    try:
        f()  # type: ignore[operator]
    except ConditionFailedError as e:
        return e
    raise AssertionError("not refused")


def run(db: Db, cid: str) -> None:
    db.insert(Customer.all(), Customer.New(id=cid, name="n"))
    mine = Customer.key(cid)
    eur = mine.account("eur")
    usd = mine.account("usd")
    for no, cur, status in (("eur", "EUR", AccountStatus.OPEN), ("usd", "USD", AccountStatus.CLOSED)):
        db.insert(mine.accounts(), Account.New(no=no, balance=Decimal("10.00"), status=status, currency=cur, iban=cid + no, secret=1))
    both = [Account.Condition.OPEN, Account.Condition.FUNDS]
    db.update(eur, Account.Patch(add_balance=Decimal("-4.00")), require=both)
    assert db.get(eur).balance == Decimal("6.00")
    e = refused(lambda: db.update(eur, Account.Patch(add_balance=Decimal("-100.00")), require=both))
    assert why(e) == "no funds" and e.condition_index == 1, e
    e = refused(lambda: db.update(usd, Account.Patch(add_balance=Decimal("1.00")), require=both))
    assert why(e) == "closed", e
    e = refused(lambda: db.delete(usd, require=[Account.Condition.OPEN]))
    assert why(e) == "closed", e
    # An ad-hoc condition is no declared one.
    e = refused(lambda: db.update(eur, Account.Patch(add_balance=Decimal("1.00")), where={"balance": Cmp(gt=Decimal("100"))}))
    assert why(e) == "other", e

    # In a transaction.
    def post(t: object) -> None:
        with_t = t
        with_t.update(usd, Account.Patch(add_balance=Decimal("1.00")), require=[Account.Condition.OPEN])  # type: ignore[attr-defined]

    assert why(refused(lambda: db.run_txn(post))) == "closed"
    # A field of another node: the currencies differ.
    e = refused(lambda: db.update(eur, Account.Patch(add_balance=Decimal("1.00")), where={"currency": Cmp(eq=fld("currency", of=usd))}))
    assert e.problem.get("expected") == "USD", e.problem
    db.update(eur, Account.Patch(add_balance=Decimal("1.00")), where={"currency": Cmp(eq=fld("currency", of=eur))})
    # A condition of another node type is refused before anything is sent.
    try:
        db.update(mine, Customer.Patch(name="x"), require=[Account.Condition.OPEN])
    except (RequestRefusedError, AttributeError, TypeError):
        pass
    else:
        raise AssertionError("a condition of another type was sent")

    # Index names and every conflict of a transaction.
    def twice(t: object) -> None:
        for no in ("eur", "usd"):
            t.insert(mine.accounts(), Account.New(no=no + "2", balance=Decimal("0"), status=AccountStatus.OPEN, currency="X", iban=cid + no, secret=1))  # type: ignore[attr-defined]

    try:
        db.run_txn(twice)
    except ConflictError as c:
        assert c.index == IndexName.ACCOUNT_IBAN, c.problem
        assert [(x["op_index"], x["index"]) for x in c.conflicts] == [(0, IndexName.ACCOUNT_IBAN), (1, IndexName.ACCOUNT_IBAN)], c.conflicts
    else:
        raise AssertionError("the duplicates were written")


def main() -> None:
    key = os.environ["OLIVIADB_KEY"]
    run(Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=key)), "c1")
    host, port = os.environ["OLIVIADB_NATIVE_ADDR"].split(":")
    native = NativeClient.connect_tcp(host, int(port), "token", key)
    try:
        run(Db(native), "c2")
    finally:
        native.close()
    print("cond ok")


if __name__ == "__main__":
    main()
