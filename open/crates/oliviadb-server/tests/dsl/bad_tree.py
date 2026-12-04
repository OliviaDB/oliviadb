# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""Must not type-check: the teller profile reads a customer's own fields, not its tree."""

from bank_teller import Customer, Db


def f(db: Db) -> None:
    db.get(Customer.key("C1"), tree=True)
