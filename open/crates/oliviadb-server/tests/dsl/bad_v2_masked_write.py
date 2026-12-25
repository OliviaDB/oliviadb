# SPDX-License-Identifier: Apache-2.0
"""Must not type-check (OliviaDB/oliviadb#357): a masked value goes into neither a draft nor a patch."""

import bank_admin_v2 as admin
import bank_kyc_agent_v2 as kyc
from oliviadb import v2


def draft(c: kyc.Customer) -> admin.CustomerDraft:
    kind = admin.CustomerDraftKindCaseCorporate(reg_no="r")
    return admin.CustomerDraft(name="n", tax_id=c.tax_id, branch="b", kind=kind)


def patch(c: kyc.Customer) -> admin.CustomerPatch:
    return admin.CustomerPatch(tax_id=v2.Set(c.tax_id))
