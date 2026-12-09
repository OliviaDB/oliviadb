// SPDX-License-Identifier: Apache-2.0
// Must not type-check: a customer's key is a string.
import { Customer } from "./bank.ts";
export const p = Customer.key(42);
