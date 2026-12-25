# SPDX-License-Identifier: Apache-2.0
"""Must not type-check: `sum` takes an integer or decimal field, and `note` is a string (spec sdk-dsl 3.5)."""

import shop_lister_v2 as lister
from oliviadb import v2


def f(db: v2.Db) -> object:
    return db.sum(lister.list_customer_orders(lister.CustomerKey(id="C1")), lister.OrderFields.note)
