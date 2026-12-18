// SPDX-License-Identifier: Apache-2.0
// Must not type-check: the teller's read has no tax_id (not in `fields(name, branch, kind)`).
import { Customer } from "./bank_teller_v2.ts";
export function f(c: Customer): unknown {
  return c.taxId;
}
