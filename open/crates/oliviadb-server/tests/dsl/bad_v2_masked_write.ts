// SPDX-License-Identifier: Apache-2.0
// Must not type-check (OliviaDB/oliviadb#357): a masked value goes into neither a draft nor a patch.
import * as admin from "./bank_admin_v2.ts";
import * as kyc from "./bank_kyc_agent_v2.ts";

export function draft(d: admin.CustomerDraft, c: kyc.Customer): admin.CustomerDraft {
  return { ...d, taxId: c.taxId };
}

export function patch(c: kyc.Customer): admin.CustomerPatch {
  return { taxId: admin.Change.set(c.taxId) };
}
