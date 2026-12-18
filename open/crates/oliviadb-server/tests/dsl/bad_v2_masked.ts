// SPDX-License-Identifier: Apache-2.0
// Must not type-check: a masked value is never a value of the plain type.
import { Customer } from "./bank_kyc_agent_v2.ts";
export function f(c: Customer): string {
  return c.taxId;
}
