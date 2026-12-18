# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: a masked value is never a value of the plain type."""

from bank_kyc_agent_v2 import Customer


def f(c: Customer) -> str:
    return c.tax_id
