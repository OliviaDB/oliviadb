// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
// Must not type-check: a customer's key is a string.
import { Customer } from "./bank.ts";
export const p = Customer.key(42);
