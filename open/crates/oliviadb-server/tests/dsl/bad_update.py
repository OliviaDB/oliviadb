# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: the teller profile updates an account's status only (no balance)."""

from decimal import Decimal

from bank_teller import Account, Customer, Db


def f(db: Db) -> None:
    db.update(Customer.key("C1").account("A1"), Account.Patch(add_balance=Decimal("1")))
