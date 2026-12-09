# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: the teller profile does not delete customers."""

from bank_teller import Customer, Db


def f(db: Db) -> None:
    db.delete(Customer.key("C1"))
