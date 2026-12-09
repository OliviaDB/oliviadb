# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: the teller profile reads a customer's own fields, not its tree."""

from bank_teller import Customer, Db


def f(db: Db) -> None:
    db.get(Customer.key("C1"), tree=True)
