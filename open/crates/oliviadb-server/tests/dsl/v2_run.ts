// SPDX-License-Identifier: Apache-2.0
// Expected values are worked out from the bank schema and the grants of its profiles by hand.
import assert from "node:assert/strict";
import * as admin from "./bank_admin_v2.ts";
import * as teller from "./bank_teller_v2.ts";
import * as kyc from "./bank_kyc_agent_v2.ts";

// The admin code reads every field plain; a variant is a union of its cases.
const node = {
  type: "Customer",
  key: { id: "C1" },
  fields: { name: "Ada", tax_id: "123-45-6789", branch: "B1", kind: "retail", birth_date: "1990-02-03" },
};
const c = admin.Customer.fromWire(node);
assert.equal(c.key.id, "C1");
assert.equal(c.taxId, "123-45-6789");
if (c.kind.case === "retail") assert.equal(c.kind.birthDate.toString(), "1990-02-03");
else assert.fail("a retail customer decodes to the retail case");
// The corporate case needs its reg_no; the retail field is not read.
assert.throws(
  () => admin.Customer.fromWire({ key: { id: "C2" }, fields: { name: "X", tax_id: "t", branch: "B1", kind: "corporate", birth_date: "1990-02-03" } }),
  /reg_no: missing/,
);
// The KYC code shows tax_id and name as display text only.
const masked = {
  type: "Customer",
  key: { id: "C1" },
  fields: { name: "A**", tax_id: "tok_91", branch: "B1", kind: "retail", birth_date: "1990-02-03" },
};
const k = kyc.Customer.fromWire(masked);
assert.equal(k.taxId.display(), "tok_91");
// The teller code has no tax_id member at all, and sees the kind but no case field.
const t = teller.Customer.fromWire(node);
assert.equal(t.branch, "B1");
assert.equal(t.kind.case, "retail");
assert.ok(!("taxId" in t));
assert.throws(() => teller.Customer.fromWire({ key: { id: "C1" }, fields: { name: "x" } }), /branch: missing/);
// A patch sets what the grant allows (`update Customer/{id}/Account/{n} fields(status)`).
assert.deepEqual(teller.AccountPatch.toFields({ status: teller.Change.set("closed") }), { status: "closed" });
// A required field cannot be cleared, before any send.
assert.throws(() => teller.AccountPatch.toFields({ status: teller.Change.clear }), /cannot be cleared/);
// The insert grant of the teller is a note, with its text.
assert.deepEqual(teller.NoteDraft.toFields({ text: "hello" }), { text: "hello" });
// A typed find (#114): `lookup card_by_pan -> Customer` is the teller's; the KYC profile has no lookup
// and `txn_by_merchant` is async, so neither has a find.
const f = teller.findCardByPan("4111");
assert.deepEqual([f.typePath, f.by, f.key], ["Customer/Card", ["pan"], ["4111"]]);
const a = f.answer({
  index: "card_by_pan",
  results: [
    { path: "Customer/C1/Card/1", record: "Customer/C1", root: node },
    { path: "Customer/C2/Card/1", record: "Customer/C2" },
  ],
});
assert.equal(a.hits[0].root?.branch, "B1");
assert.equal(a.hits[1].root, undefined);
assert.equal(a.next, undefined);
assert.ok(!("findCardByPan" in kyc) && !("findTxnByMerchant" in admin) && "findCardByPan" in admin);
console.log("ok");
