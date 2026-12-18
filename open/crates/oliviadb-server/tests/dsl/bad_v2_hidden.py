# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: the teller's read has no tax_id (not in `fields(name, branch, kind)`)."""

from bank_teller_v2 import Customer


def f(c: Customer) -> object:
    return c.tax_id
