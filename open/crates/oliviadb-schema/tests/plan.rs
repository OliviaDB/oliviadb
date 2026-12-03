// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Schema evolution plans (spec/schema.md 4.5) and profile checks, on cases derived by
//! hand from the rules.

use oliviadb_schema::{check, load, plan};

fn bank() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv")).unwrap()
}

fn has(p: &plan::Plan, what: &str, breaking: bool) -> bool {
    p.changes.iter().any(|c| c.what == what && c.breaking == breaking)
}

#[test]
fn allowed_changes_and_codes_of_new_types() {
    let old = load(&bank()).unwrap();
    let new_src = bank()
        .replace("schema bank version 3", "schema bank version 4")
        .replace("  child Card [pan: string(19)] unique {", "  child Alert ordered { 1 text: text }\n\n  child Card [pan: string(19)] unique {")
        .replace(
            "  4 kind:    enum { retail = \"R\", corporate = \"C\" }",
            "  4 kind:    enum { retail = \"R\", corporate = \"C\", public = \"P\" }\n  7 email: string(60) pii",
        )
        .replace("index txn_by_merchant on Customer/Account/Txn(merchant, posted desc) async\n", "index cust_by_branch on Customer(branch) async\n");
    let new = load(&new_src).unwrap();
    let p = plan::plan(&old, &new);
    assert!(!p.breaking(), "{}", p.to_text());
    assert!(has(&p, "node Customer/Alert", false));
    assert!(has(&p, "field Customer.email", false));
    assert!(has(&p, "field Customer.kind", false), "enum widened: {}", p.to_text());
    assert!(has(&p, "index txn_by_merchant", false));
    assert_eq!(p.build, ["cust_by_branch"]);
    // Deployed codes: Customer 0x100, Account 0x200, Txn 0x300, Card 0x400, Note 0x500
    // keep theirs. Alert stands between Account (0x200) and Card (0x400); the middle,
    // 0x300, is Txn's, so the nearest free code below it is taken: 0x2FF.
    let c = oliviadb_schema::core::core_schema(p.deployed.aggregate("Customer").unwrap(), 0).unwrap();
    let codes: Vec<(&str, u16)> = c.types.iter().map(|t| (t.name.as_str(), t.code)).collect();
    assert_eq!(codes, [("Customer", 0x100), ("Account", 0x200), ("Txn", 0x300), ("Alert", 0x2FF), ("Card", 0x400), ("Note", 0x500)]);
    // Planning the deployed schema against itself changes nothing.
    let again = plan::plan(&p.deployed, &p.deployed);
    assert!(again.changes.is_empty(), "{}", again.to_text());
}

#[test]
fn breaking_changes_are_refused() {
    let old = load(&bank()).unwrap();
    let new_src = bank()
        .replace("schema bank version 3", "schema bank version 4")
        // A field number reused with another type.
        .replace("  3 branch:  string(4)", "  3 branch:  string(6)")
        // A field a profile names (teller masks tax_id) removed.
        .replace("  2 tax_id:  string(12)   pii(tax_id)\n", "")
        .replace("  mask Customer.tax_id partial(4)\n", "")
        .replace("  mask Customer.tax_id token\n", "")
        // A key's direction changes.
        .replace("[posted: timestamp desc, seq: int32]", "[posted: timestamp, seq: int32]")
        // A discriminator value moves to the other case.
        .replace(
            "    retail    { 5 birth_date: date pii }\n    corporate { 6 reg_no: string(20) }",
            "    retail    { 6 reg_no: string(20) }\n    corporate { 5 birth_date: date pii }",
        )
        // Merchant removed (and what refers to it).
        .replace("aggregate Merchant {\n  key id: string(15)\n  1 name: string(60)\n  2 mcc:  string(4)\n}\n", "")
        .replace("      2 merchant: ref Merchant on delete restrict\n", "")
        .replace("index txn_by_merchant on Customer/Account/Txn(merchant, posted desc) async\n", "")
        // An index becomes unique ... no: a unique index stays; Card moves under Account.
        .replace("  child Card [pan: string(19)] unique {\n    1 account: ref ../Account\n  }\n", "")
        .replace(
            "      tier cold after 400d\n    }\n",
            "      tier cold after 400d\n    }\n    child Card [pan: string(19)] unique { 1 account: string(20) }\n",
        )
        .replace("index card_by_pan     on Customer/Card(pan) unique", "index card_by_pan     on Customer/Account/Card(pan) unique");
    let new = load(&new_src).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("new", &e)));
    let p = plan::plan(&old, &new);
    let t = p.to_text();
    assert!(p.breaking());
    assert!(has(&p, "field Customer.branch", true), "{t}");
    assert!(has(&p, "field Customer.tax_id", true), "{t}");
    assert!(has(&p, "node Customer/Account/Txn", true), "{t}");
    assert!(has(&p, "node Customer", true), "variant value moved: {t}");
    assert!(has(&p, "aggregate Merchant", true), "{t}");
    assert!(has(&p, "node Customer/Card", true), "parent changes: {t}");
    assert!(t.ends_with("plan refused: breaking changes\n"));
}

#[test]
fn same_version_with_changes_is_refused() {
    let old = load(&bank()).unwrap();
    let new = load(&bank().replace("  3 branch:  string(4)", "  3 branch:  string(4)\n  8 phone: string(20)")).unwrap();
    let p = plan::plan(&old, &new);
    assert!(has(&p, "schema", true), "{}", p.to_text());
}

#[test]
fn profile_check_needs_a_cheap_plan_or_a_declared_scan() {
    let src = bank().replace(
        "  lookup card_by_pan -> Customer\n",
        "  lookup card_by_pan -> Customer\n  list Customer\n  list Customer limit 50\n  get Customer/*/Account/{n}\n  range Customer/{id}/Account/{n}/Txn by merchant\n  range Customer/{id}/Account by currency\n  range Customer/{id}/Account by currency scan\n",
    );
    let sc = load(&src).unwrap();
    let r = check::check(&sc, Some("teller"));
    let by = |g: &str| r.iter().find(|p| p.grant == g).unwrap_or_else(|| panic!("{g} in {r:#?}"));
    assert!(!by("get Customer/{id} fields(name, branch, kind)").scans);
    assert!(!by("range Customer/{id}/Account/{n}/Txn by posted limit 100").scans);
    assert_eq!(by("lookup card_by_pan -> Customer").plan, "index card_by_pan");
    assert!(by("list Customer").fails, "every root without a limit");
    assert!(!by("list Customer limit 50").scans);
    assert!(by("get Customer/*/Account/{n}").fails);
    // merchant is the first field of txn_by_merchant on Customer/Account/Txn.
    assert_eq!(by("range Customer/{id}/Account/{n}/Txn by merchant").plan, "index txn_by_merchant");
    assert!(by("range Customer/{id}/Account by currency").fails);
    let declared = by("range Customer/{id}/Account by currency scan");
    assert!(declared.scans && !declared.fails);
    assert_eq!(r.iter().filter(|p| p.fails).count(), 3, "{}", check::to_text(&r));
}
