# SPDX-License-Identifier: Apache-2.0
"""Declared conditions through the API 2 types (spec/sdk-dsl.md 3.1; the refusals are those of
spec/schema.md 4.21 for the data written here)."""

from __future__ import annotations

import os
from decimal import Decimal

import cond_v2_app as app
from oliviadb import ConditionFailedError, OliviaDbClient, v2

db = v2.Db(OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"]))
customer = app.CustomerKey(id="v2")
db.insert(app.CustomerDraft(name="n"), customer)
account = app.AccountKey(no="a")
db.insert(
    app.AccountDraft(balance=Decimal("1.00"), status="closed", currency="EUR", iban="v2a", secret=1), customer, account
)
try:
    db.update(app.AccountPatch(currency=v2.Set("USD")), customer, account, require=[app.AccountCondition.OPEN])
except ConditionFailedError as e:
    assert app.AccountCondition.of(e) is app.AccountCondition.OPEN, e.problem
else:
    raise AssertionError("not refused")
db.update(app.AccountPatch(currency=v2.Set("USD")), customer, account, require=[app.AccountCondition.FUNDS])
assert app.IndexName.ACCOUNT_IBAN == "account_iban"
print("cond v2 ok")
