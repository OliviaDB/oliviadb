// SPDX-License-Identifier: Apache-2.0
// Declared conditions through the API 2 types (spec/sdk-dsl.md 3.1), as cond_v2.py.
import * as app from "./cond_v2.ts";
import { ConditionFailedError, OliviaDbClient } from "@olivia-db/client";
import { Db2 } from "@olivia-db/client/v2";

declare const process: { env: Record<string, string | undefined> };

const db = new Db2(new OliviaDbClient({ baseUrl: process.env.OLIVIADB_URL!, apiKey: process.env.OLIVIADB_KEY! }));
const customer = app.CustomerKey.at({ id: "v2t" });
const account = app.AccountKey.at({ no: "a" });
await db.transaction((t) => {
  t.insert({ name: "n" }, app.CustomerDraft.toFields, [customer]);
  t.insert(
    { balance: app.Decimal.parse("1.00"), status: "closed" as const, currency: "EUR", iban: "v2ta", secret: 1 },
    app.AccountDraft.toFields,
    [customer, account],
  );
});
const patch = { currency: app.Change.set("USD") };
try {
  await db.update(patch, app.AccountPatch, [customer, account], { require: [app.AccountCondition.open] });
  throw new Error("not refused");
} catch (e) {
  if (!(e instanceof ConditionFailedError)) throw e;
  if (app.declaredCondition(e, app.AccountCondition) !== app.AccountCondition.open) throw e;
}
await db.update(patch, app.AccountPatch, [customer, account], { require: [app.AccountCondition.funds] });
if (app.IndexName.accountIban !== "account_iban") throw new Error("index name");
console.log("cond v2 ok");
