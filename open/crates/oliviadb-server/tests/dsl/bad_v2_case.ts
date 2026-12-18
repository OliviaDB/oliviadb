// SPDX-License-Identifier: Apache-2.0
// Must not type-check: the fields of the corporate case are not those of the retail case.
import { Customer } from "./bank_admin_v2.ts";
export function f(c: Customer): unknown {
  return c.kind.case === "retail" ? c.kind.regNo : undefined;
}
