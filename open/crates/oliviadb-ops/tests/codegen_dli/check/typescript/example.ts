// SPDX-License-Identifier: Apache-2.0
// The example of docs/dli-codegen.md; tools/codegen_dli_check.sh runs it on an empty store.
// docs:begin
import { Library } from "@olivia-db/dli";
import { Autupd, Decimal, authdb } from "./auth_dli/index.js";

const account: authdb.Autsum = {
  sumAcctId: 12345678901,
  sumCustId: 42,
  sumStatus: authdb.Autsum.SUM_OPEN,
  sumFlag1: "A1",
  sumFlag2: "B2",
  sumFlag3: "C3",
  sumLimit: Decimal.parse("5000.00"),
  sumCount: 1,
  sumTotal: 100,
};
const detail: authdb.Autdtl = {
  autkey: Uint8Array.from(Buffer.from("23001C123456789C", "hex")),
  dtlDate: 23001,
  dtlTime: 123456789,
  dtlKind: "C",
  dtlAmount: Decimal.parse("19.99"),
  dtlCardText: "4111111111111111",
  dtlCardBin: "411111",
  dtlCardRest: "1111111111",
  dtlMerchant: "SHOP",
};

const system = await Library.load().open("store");
await Autupd.schedule(system, async (db) => {
  // committed when the function returns
  await db.autsum.insert(account);
  await db.autdtl.insert(account.sumAcctId, detail);
});
await Autupd.schedule(system, async (db) => {
  const found = await db.autsum.get(12345678901);
  if (!found) return;
  for (const d of await db.autdtl.list(found.sumAcctId)) console.log(d.dtlMerchant, d.dtlAmount.toString());
  await db.autsum.replace({ ...found, sumCount: found.sumCount + 1 });
  const after = await db.autsum.get(12345678901);
  console.log(after?.sumCount, after?.sumLimit.toString());
});
await system.close();
// docs:end
