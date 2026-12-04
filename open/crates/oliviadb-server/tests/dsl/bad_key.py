# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
"""Must not type-check: a customer's key is a string."""

from bank import Customer

p = Customer.key(42)
