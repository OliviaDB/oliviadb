# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""Must not type-check: the teller profile does not delete customers."""

from bank_teller import Customer, Db


def f(db: Db) -> None:
    db.delete(Customer.key("C1"))
