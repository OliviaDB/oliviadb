# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: a customer's key is a string."""

from bank import Customer

p = Customer.key(42)
