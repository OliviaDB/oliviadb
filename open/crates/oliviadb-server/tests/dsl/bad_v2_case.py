# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: the fields of the corporate case are not those of the retail case."""

from bank_admin_v2 import Customer, CustomerKindCaseRetail


def f(c: Customer) -> object:
    if isinstance(c.kind, CustomerKindCaseRetail):
        return c.kind.reg_no
    return None
