// SPDX-License-Identifier: Apache-2.0
// SIGN LEADING and COMP-5 in the TypeScript generated from ../../flags, against the bytes of
// ../check_flags.py.

import assert from "node:assert/strict";
import { Runtime } from "@olivia-db/dli";
import { Decimal, flagdb } from "./flags_dli/index.js";

const record: flagdb.Flags = {
  k: "AB",
  a: -123,
  b: Decimal.parse("-12.50"),
  d: 120,
  e: -2,
  f: 513,
  g: Decimal.parse("-5"),
  h: 120,
  t: Decimal.parse("-123.45"),
  l: 120,
};
const ascii = "4142" + "7030313233" + "7031323530" + "7800" + "feffffff" + "0102" + "fbffffffffffffff" + "0078" + "31323334352d" + "2b3030313230";
const ebcdic = "c1c2" + "d0f0f1f2f3" + "d0f1f2f5f0" + "0078" + "fffffffe" + "0201" + "fffffffffffffffb" + "0078" + "f1f2f3f4f560" + "4ef0f0f1f2f0";

for (const [runtime, hex] of [
  [Runtime.ASCII_BE, ascii],
  [Runtime.EBCDIC, ebcdic],
] as const) {
  const data = Buffer.from(hex, "hex");
  assert.deepStrictEqual(flagdb.Flags.fromBytes(data, runtime), record);
  assert.equal(flagdb.Flags.toBytes(record, runtime).toString("hex"), hex);
}
console.log("typescript (SIGN LEADING, COMP-5): ok");
