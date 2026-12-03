// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Checked by tsc only: what the profiles do not grant does not type-check.
import type { AccountPatch, CustomerFields } from "./teller/client.ts";
import type { Client as KycClient } from "./kyc_agent/client.ts";

// @ts-expect-error: `update ... fields(status)` grants no balance.
export const patch: AccountPatch = { balance: "0" };
// @ts-expect-error: teller's get shows no tax_id.
export const taxId: CustomerFields["tax_id"] = "x";
// @ts-expect-error: `propose insert` is no method.
export type Propose = KycClient["insertCustomerNote"];
