// SPDX-License-Identifier: Apache-2.0
// The JSON Schemas of the generated TypeScript (`New<Type>Schema`, OliviaDB/oliviadb#270) accept
// the values the server accepts and refuse the ones it refuses, checked with a JSON Schema
// validator (ajv). What is valid is taken from spec/sdk-dsl.md 2 and the network API's value forms
// (docs/network-api.md, "Values"): `null` for an optional field, a 64-bit integer as a decimal
// string (or a number where a JavaScript number holds it), a decimal as a string.
import { createRequire } from "node:module";
import { NewAccountSchema, NewDocSchema, newDocJson, newAccountJson } from "./ledger.ts";

const require = createRequire(process.argv[2]);
const Ajv = require("ajv");
const ajv = new Ajv({ allErrors: true });
// ajv 6 knows draft-07; the schema's keywords are the common ones.
const { $schema, ...schema } = NewAccountSchema;
if (!String($schema).includes("2020-12")) throw new Error(`the dialect: ${$schema}`);
const validate = ajv.compile(schema);

const base = { id: "A1", name: "Ann", balance: "12.50" };
const accept = (what, v) => {
  if (!validate(v)) throw new Error(`${what}: refused: ${ajv.errorsText(validate.errors)}`);
};
const refuse = (what, v) => {
  if (validate(v)) throw new Error(`${what}: accepted`);
};

accept("a required-only node", base);
accept("null for an optional text", { ...base, nickname: null });
accept("a text", { ...base, nickname: "Annie" });
accept("null for an optional int64", { ...base, visits: null });
accept("an int64 as a string", { ...base, visits: "9007199254740993" });
accept("the largest int64 as a string", { ...base, visits: "9223372036854775807" });
accept("the smallest int64 as a string", { ...base, visits: "-9223372036854775808" });
accept("an int64 as a small number", { ...base, visits: 7 });
accept("a uint32 as a string", { ...base, tries: "4294967295" });
accept("an int32 as a number", { ...base, age: 2147483647 });
accept("null for an optional enum", { ...base, tier: null });

refuse("a missing required field", { id: "A1", name: "Ann" });
refuse("null for a required field", { ...base, name: null });
refuse("an unknown member", { ...base, extra: 1 });
refuse("an int64 that is not digits", { ...base, visits: "12x" });
refuse("an int64 past the largest", { ...base, visits: "9223372036854775808" });
refuse("an int64 of 20 digits", { ...base, visits: "10000000000000000000" });
refuse("an int64 below the smallest", { ...base, visits: "-9223372036854775809" });
refuse("a uint32 past its range", { ...base, tries: "4294967296" });
refuse("a leading zero", { ...base, visits: "012" });
refuse("a negative uint32 string", { ...base, tries: "-1" });
refuse("an int32 past its range", { ...base, age: 2147483648 });
refuse("an int32 as a string", { ...base, age: "7" });
refuse("a text past its characters", { ...base, name: "x".repeat(21) });

// A decimal(9,2) has at most 7 integer digits and 2 fraction digits (the server's `parse_decimal`).
accept("a decimal of 7 integer digits", { ...base, balance: "1234567.89" });
accept("a decimal with leading zeros", { ...base, balance: "0000012.5" });
accept("a decimal without an integer part", { ...base, balance: ".5" });
refuse("a decimal of 8 integer digits", { ...base, balance: "12345678.00" });
refuse("a decimal of 3 fraction digits", { ...base, balance: "1.234" });

// The variant: the discriminator is one of the enum's members, and each case has its own fields
// (what the TypeScript interface of NewDoc allows). Properties are named as the network API names
// them (snake case): the schema describes the wire form, which `newDocJson` makes of the interface
// (its variant nested as `kind: { kind, size }`, camel case) .
const doc = ajv.compile((({ $schema, ...rest }) => rest)(NewDocSchema));
const docOk = (what, v) => {
  if (!doc(v)) throw new Error(`${what}: refused: ${ajv.errorsText(doc.errors)}`);
};
const docNo = (what, v) => {
  if (doc(v)) throw new Error(`${what}: accepted`);
};
docOk("a small case", { id: "D1", total_due: "1.50", kind: "small", size: 3 });
docOk("a large case", { id: "D1", total_due: "1.50", kind: "large", floors: 40 });
docNo("an unknown member", { id: "D1", total_due: "1.50", kind: "huge" });
docNo("a case without its field", { id: "D1", total_due: "1.50", kind: "small" });
docNo("another case's field", { id: "D1", total_due: "1.50", kind: "small", size: 3, floors: 4 });
docNo("a field out of its range", { id: "D1", total_due: "1.50", kind: "small", size: 300 });
if (!("total_due" in NewDocSchema.properties) || "totalDue" in NewDocSchema.properties) throw new Error("the wire name of total_due");
// The serializer and the schema agree (OliviaDB/oliviadb#270): what the generated function makes of the
// interface's value validates, with a variant's case nested in the interface and flat on the wire.
docOk("newDocJson of a small case", newDocJson({ id: "D1", totalDue: "1.50", kind: { kind: "small", size: 3 } }));
docOk("newDocJson of a large case", newDocJson({ id: "D1", totalDue: "1.50", kind: { kind: "large", floors: 40 } }));
accept("newAccountJson", newAccountJson({ id: "A1", name: "Ann", balance: "12.50", visits: 9007199254740993n }));

// No bound is written as a number a JavaScript number cannot hold: the schema text has none of
// the rounded 64-bit limits.
const text = JSON.stringify(NewAccountSchema);
for (const rounded of ["9223372036854776000", "-9223372036854776000", "18446744073709552000", "4294967295e"]) {
  if (text.includes(rounded)) throw new Error(`a rounded bound ${rounded} in ${text}`);
}
console.log("ts json schema: all checks passed");
