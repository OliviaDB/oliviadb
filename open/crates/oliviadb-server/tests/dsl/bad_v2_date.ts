// SPDX-License-Identifier: Apache-2.0
// Must not type-check: v2 has no public raw constructor of a date (OliviaDB/oliviadb#341).
import { PlainDate } from "@olivia-db/client/v2";
export const d = new PlainDate(2026);
