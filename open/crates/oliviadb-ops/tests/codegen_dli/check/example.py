# SPDX-License-Identifier: Apache-2.0
# The example of docs/dli-codegen.md; tools/codegen_dli_check.sh runs it on an empty store.
# docs:begin
import dataclasses
from decimal import Decimal

from auth_dli import authdb
from auth_dli.psb.autupd import Autupd
from oliviadb_dli import Library

account = authdb.Autsum(
    sum_acct_id=12345678901, sum_cust_id=42, sum_status=authdb.Autsum.SUM_OPEN,
    sum_flag1="A1", sum_flag2="B2", sum_flag3="C3",
    sum_limit=Decimal("5000.00"), sum_count=1, sum_total=100,
)
detail = authdb.Autdtl(
    autkey=bytes.fromhex("23001C123456789C"), dtl_date=23001, dtl_time=123456789, dtl_kind="C",
    dtl_amount=Decimal("19.99"), dtl_card_text="4111111111111111",
    dtl_card_bin="411111", dtl_card_rest="1111111111", dtl_merchant="SHOP",
)

with Library.load().open("store") as system:
    with Autupd.schedule(system) as db:  # committed at the end of the block
        db.autsum.insert(account)
        db.autdtl.insert(account.sum_acct_id, detail)
    with Autupd.schedule(system) as db:
        found = db.autsum.get(12345678901)
        assert found is not None
        for d in db.autdtl.list(found.sum_acct_id):
            print(d.dtl_merchant, d.dtl_amount)
        db.autsum.replace(dataclasses.replace(found, sum_count=found.sum_count + 1))
        after = db.autsum.get(12345678901)
        assert after is not None
        print(after.sum_count, after.sum_limit)
# docs:end
