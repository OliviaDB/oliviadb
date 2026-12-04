# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""Must not type-check: the teller profile updates an account's status only (no balance)."""

from decimal import Decimal

from bank_teller import Account, Customer, Db


def f(db: Db) -> None:
    db.update(Customer.key("C1").account("A1"), Account.Patch(add_balance=Decimal("1")))
