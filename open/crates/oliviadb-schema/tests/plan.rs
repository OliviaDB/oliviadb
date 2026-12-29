// SPDX-License-Identifier: Apache-2.0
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
    // Issue 13: an added field is accepted, but the plan warns that an insert of a client
    // of the older version, which does not give it, is refused.
    let e = p.changes.iter().find(|c| c.what == "field Customer.email").unwrap();
    assert!(e.warning && e.change.contains("inserts that do not give it are refused"), "{}", p.to_text());
    assert!(p.to_text().contains("warn    field Customer.email: added"), "{}", p.to_text());
    assert!(has(&p, "field Customer.kind", false), "enum widened: {}", p.to_text());
    // Issue 85: the older code refuses a node holding the new member, and the plan says so.
    let k = p.changes.iter().find(|c| c.what == "field Customer.kind" && c.warning).expect("a warning for the new member");
    assert!(k.change.contains("new member public") && k.change.contains("SchemaMismatch"), "{}", p.to_text());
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
    // Issue 20 & #921: a changed type is named as a type change in schema syntax, with the way out; not as a reused number.
    assert!(
        t.contains("REFUSED field Customer.branch: type change string(4) -> string(6) is not allowed") && t.contains("add a new field with a new number"),
        "{t}"
    );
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
        "  lookup card_by_pan -> Customer\n  insert Customer\n  insert Customer/{id}/Account\n  list Customer\n  list Customer limit 50\n  get Customer/*/Account/{n}\n  range Customer/{id}/Account/{n}/Txn by merchant\n  range Customer/{id}/Account by currency\n  range Customer/{id}/Account by currency scan\n",
    );
    let sc = load(&src).unwrap();
    let r = check::check(&sc, Some("teller"));
    let by = |g: &str| r.iter().find(|p| p.grant == g).unwrap_or_else(|| panic!("{g} in {r:#?}"));
    assert!(!by("get Customer/{id} fields(name, branch, kind)").scans);
    // Issue 21: a root has no parent; a child's insert does.
    assert_eq!(by("insert Customer").plan, "key (insert at the root)");
    assert!(r.iter().any(|p| p.plan == "key (insert under a named parent)"), "{}", check::to_text(&r));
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

/// A primary-key page of non-leaf roots must seek past each subtree unless a listing
/// index is present. A listing index recommendation is advisory, not a failed profile.
#[test]
fn issue_174_profile_check_suggests_listing_index_for_subtrees() {
    let src = r#"schema ledger version 1
aggregate Account {
  key id: string(12)
  1 label: string(20)
  child Entry [seq: int64] unique { 1 amount: decimal(18,2) }
}
profile ledger for service "teller" {
  list Account limit 100
  list Account/{id}/Entry limit 100
}
"#;
    for (schema, suggest) in [(src.to_string(), true), (src.replace("1 label:", "listing index\n  1 label:"), false)] {
        let sc = load(&schema).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("ledger", &e)));
        let plans = check::check(&sc, None);
        assert_eq!(plans.len(), 2);
        assert!(!plans[0].fails && !plans[1].fails);
        assert_eq!(plans[0].warn.as_deref().is_some_and(|warning| warning.contains("listing index")), suggest);
        assert!(plans[1].warn.is_none(), "a leaf listing has no subtree to skip");
    }
}

/// Issues 16 and 27: a subtree grant over a child type the profile also pages through is
/// reported (a tree read above 1000 nodes is refused, docs/network-api.md), and a search
/// grant names its ceiling. A subtree grant with no paged child says nothing.
#[test]
fn profile_check_warns_of_unbounded_subtrees_and_names_the_search_ceiling() {
    let src = "schema ledger version 1\naggregate Customer {\n  key id: string(12)\n  1 name: string(80)\n  child Account [n: string(20)] unique {\n    1 cur: string(3)\n    child Entry [seq: int64] unique { 1 amount: decimal(18,2) }\n  }\n}\n\
        profile teller for service \"teller\" {\n  get Customer/{id}/**\n  range Customer/{id}/Account/{n}/Entry by seq limit 100\n  search Customer by text budget 2000 tokens\n}\n\
        profile viewer for service \"viewer\" {\n  get Customer/{id}/**\n}\n";
    let sc = load(src).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("ledger", &e)));
    let r = check::check(&sc, None);
    let t = check::to_text(&r);
    let teller = r.iter().find(|p| p.profile == "teller" && p.grant.starts_with("get ")).unwrap();
    assert!(!teller.fails && teller.warn.as_deref().is_some_and(|w| w.starts_with("includes Account/Entry,")), "{t}");
    assert!(t.contains("warn teller: get Customer/{id}/** includes Account/Entry, which"), "{t}");
    let viewer = r.iter().find(|p| p.profile == "viewer").unwrap();
    assert!(viewer.warn.is_none(), "{t}");
    assert!(t.contains("-> BM25 scan (at most 100 000 nodes of the aggregate; 501 beyond)"), "{t}");
}

/// Issue 16 (reopened): a subtree grant plus an `insert` of a child type, with no list or range
/// grant, still has a child type that can only grow.
#[test]
fn an_insert_grant_on_a_child_makes_the_subtree_unbounded() {
    let src = "schema ledger version 1\naggregate Customer {\n  key id: string(12)\n  1 name: string(80)\n  child Note [n: int64] unique { 1 text: string(200) }\n}\n\
        profile writer for service \"w\" {\n  get Customer/{id}/**\n  insert Customer/{id}/Note\n}\n\
        profile reader for service \"r\" {\n  get Customer/{id}/**\n}\n";
    let sc = load(src).unwrap_or_else(|e| panic!("{}", oliviadb_schema::report("ledger", &e)));
    let r = check::check(&sc, None);
    let t = check::to_text(&r);
    let w = r.iter().find(|p| p.profile == "writer" && p.grant.starts_with("get ")).unwrap();
    assert!(w.warn.as_deref().is_some_and(|x| x.starts_with("includes Note,")), "{t}");
    assert!(r.iter().find(|p| p.profile == "reader").unwrap().warn.is_none(), "{t}");
}

/// Changes that drop data or weaken a guarantee are warnings, and a rule that only matters for
/// later deletes is not a breaking type change (issue 128). The wording of each warning follows
/// from the rule it names: history older than the window is collected (spec/schema.md 4.8),
/// `pii` masks (schema-language, Data protection), an `on delete` rule is applied when a node is deleted
/// (spec/schema.md 3, `Ref`).
#[test]
fn plan_warns_about_changes_that_drop_data_or_weaken_a_guarantee() {
    let base = |history: &str, pii: &str, rule: &str, index: &str, twins: &str| {
        format!(
            "schema s version 1
aggregate Owner {{ key id: string(4)  1 n: string(8) }}
aggregate X {{
  key id: string(4)
  history {history}
  1 name: string(20) {pii}
  2 owner: ref Owner on delete {rule}
  child Item {twins} {{ 1 v: string(4) }}
}}
index by_name on X(name) {index}
"
        )
    };
    let old = load(&base("7y", "", "keep", "unique", "ordered")).unwrap();
    let new = load(&base("1d", "pii", "cascade", "unique async", "ordered")).unwrap();
    let mut new = new;
    new.version = 2;
    let p = plan::plan(&old, &new);
    let t = p.to_text();
    assert!(!p.breaking(), "{t}");
    let warn = |what: &str, part: &str| p.changes.iter().any(|c| c.what == what && c.warning && !c.breaking && c.change.contains(part));
    assert!(warn("aggregate X", "history older than 1d is dropped"), "{t}");
    assert!(warn("field X.name", "see this field masked"), "{t}");
    // `unique async` is checked at commit like `unique` (issue 219): no warning.
    assert!(!t.contains("uniqueness is no longer checked"), "{t}");
    assert!(warn("field X.owner", "on delete keep -> cascade"), "{t}");
    // A longer history is no warning; a changed kind of twins is refused for its own reason.
    let longer = load(&base("30y", "", "keep", "unique", "ordered")).unwrap();
    let mut longer = longer;
    longer.version = 2;
    let p = plan::plan(&old, &longer);
    assert!(p.changes.iter().all(|c| !c.warning), "{}", p.to_text());
    let keyed = base("7y", "", "keep", "unique", "[k: string(2)] unique");
    let mut keyed = load(&keyed).unwrap();
    keyed.version = 2;
    let p = plan::plan(&old, &keyed);
    let t = p.to_text();
    assert!(p.changes.iter().any(|c| c.breaking && c.change.contains("twins ordered -> unique")), "{t}");
    assert!(!t.contains("key format"), "{t}");
}

// ---- optional fields (spec/schema.md 4.5) ----

fn base(extra: &str) -> oliviadb_schema::ir::Schema {
    base_v(1, extra)
}

fn base_v(v: u32, extra: &str) -> oliviadb_schema::ir::Schema {
    load(&format!("schema o version {v}\naggregate A {{\n key id: string(4)\n 1 a: int8\n 2 nick: string(5){extra}\n}}")).unwrap()
}

#[test]
fn a_required_field_may_become_optional() {
    let p = plan::plan(&base(""), &base_v(2, " optional"));
    assert!(!p.breaking(), "{}", p.to_text());
    assert!(has(&p, "field A.nick", false), "{}", p.to_text());
    assert!(p.changes.iter().any(|c| c.warning && c.change.contains("regenerate")), "{}", p.to_text());
}

#[test]
fn an_optional_field_does_not_become_required() {
    let p = plan::plan(&base(" optional"), &base_v(2, ""));
    assert!(p.breaking(), "{}", p.to_text());
    assert!(p.to_text().contains("optional -> required is refused") && p.to_text().contains("backfill"), "{}", p.to_text());
    // With a backfill clause the change is accepted: readers show the value (spec/schema.md 9).
    let p = plan::plan(&base(" optional"), &base_v(2, " backfill \"none\""));
    assert!(!p.breaking() && p.to_text().contains("backfill"), "{}", p.to_text());
    // A new field does not take one: it is for an optional field that becomes required.
    let p = plan::plan(
        &base(""),
        &load("schema o version 2\naggregate A {\n key id: string(4)\n 1 a: int8\n 2 nick: string(5)\n 3 b: int8 backfill \"1\"\n}").unwrap(),
    );
    assert!(p.breaking() && p.to_text().contains("added with a backfill"), "{}", p.to_text());
    // Text and ref values lie after the fixed area and take none.
    assert!(load("schema o version 1\naggregate A { key id: string(4)\n 1 a: text backfill \"x\" }").is_err());
    // A backfill that is no value of the type is a schema error; so is one on an optional field.
    assert!(load("schema o version 1\naggregate A { key id: string(4)\n 1 a: int8 backfill \"x\" }").is_err());
    assert!(load("schema o version 1\naggregate A { key id: string(4)\n 1 a: int8 optional backfill \"1\" }").is_err());
}

#[test]
fn an_added_optional_field_is_allowed_without_a_warning() {
    let old = base("");
    let new = load("schema o version 2\naggregate A {\n key id: string(4)\n 1 a: int8\n 2 nick: string(5)\n 3 more: int32 optional\n}").unwrap();
    let p = plan::plan(&old, &new);
    assert!(!p.breaking() && has(&p, "field A.more", false), "{}", p.to_text());
    assert!(!p.changes.iter().any(|c| c.warning), "{}", p.to_text());
}

#[test]
fn optional_is_refused_where_the_field_must_have_a_value() {
    for (src, what) in [
        ("schema o version 1\naggregate A { key id: string(4)\n 1 k: enum { a = \"A\" } optional\n variant on k { a { 2 x: int8 } } }", "discriminator"),
        ("schema o version 1\naggregate A { key id: string(4)\n 1 k: enum { a = \"A\" }\n variant on k { a { 2 x: int8 optional } } }", "variant case"),
    ] {
        let e = load(src).unwrap_err().iter().map(|d| d.to_string()).collect::<Vec<_>>().join("; ");
        assert!(e.contains("required") || e.contains("optional"), "{what}: {e}");
    }
}

#[test]
fn issue_248_an_added_required_field_names_the_value_old_nodes_read() {
    let old = base("");
    let add = |ty: &str| load(&format!("schema o version 2\naggregate A {{\n key id: string(4)\n 1 a: int8\n 2 nick: string(5)\n 3 more: {ty}\n}}")).unwrap();
    for (ty, reads) in [
        ("string(4)", "\"\""),
        ("int32", "read 0 for"),
        ("bool", "read false"),
        ("enum { open = \"O\", shut = \"S\" }", "open (the first member)"),
        ("date", "1970-01-01"),
    ] {
        let p = plan::plan(&old, &add(ty));
        let w = p.changes.iter().find(|c| c.warning && c.change.starts_with("added")).unwrap_or_else(|| panic!("{}", p.to_text()));
        assert!(w.change.contains(reads), "{ty}: {}", w.change);
        assert!(w.change.contains("`optional` plus a `backfill`"), "{}", w.change);
    }
}

// OliviaDB/oliviadb#288: a type that moves to another storage group (spec/schema.md 4.10: a
// layout change of a deployed type is not a compatible schema change, 4.5) is refused, whether
// the group is its own or inherited from a parent; the plan was "no changes" before.
#[test]
fn issue_288_a_regroup_is_a_layout_change() {
    let t = |g: &str, h: &str| {
        load(&format!(
            "schema g version 1\naggregate A {{\n key id: string(4)\n 1 a: int8\n child B [k: string(2)] unique {{\n{g}\n 1 b: int8\n child C [k: string(2)] unique {{\n{h}\n 1 c: int8\n }}\n }}\n}}"
        ))
        .unwrap()
    };
    let plain = t("", "");
    let grouped = t(" group bs", "");
    let p = plan::plan(&plain, &grouped);
    assert!(p.breaking(), "{}", p.to_text());
    assert!(has(&p, "node A/B", true) && p.to_text().contains("primary -> bs"), "{}", p.to_text());
    // C inherits B's group, so it moves too.
    assert!(has(&p, "node A/B/C", true), "{}", p.to_text());
    // And back, in the other direction.
    assert!(plan::plan(&grouped, &plain).breaking());
    // The same group written in another case, or `primary` spelled out, is no change.
    assert!(!plan::plan(&grouped, &t(" group BS", "")).breaking());
    assert!(!plan::plan(&plain, &t(" group primary", "")).breaking());
}

// ---- the default twin kind of a keyed child (issue 247; spec/schema.md "Defaults") ----

fn entry_schema(kind: &str) -> String {
    format!(
        "schema t version 1\naggregate Party {{\n  key id: string(4)\n  1 name: string(8)\n  child Entry [posted: timestamp desc, seq: int32] {kind} {{ 1 amount: decimal(18,2) }}\n}}\n"
    )
}

fn twins_of(src: &str) -> &'static str {
    let s = load(src).unwrap();
    s.aggregates[0].root.children[0].twins.word()
}

/// A keyed child that says neither `unique` nor `duplicate` is unique, as the root's key is; each word
/// still means what it says. Moving a schema written for 0.5 (default `duplicate`) to the new default
/// is a change of twin kind: refused, with the way out named.
#[test]
fn a_keyed_child_that_says_nothing_is_unique() {
    assert_eq!(twins_of(&entry_schema("")), "unique");
    assert_eq!(twins_of(&entry_schema("unique")), "unique");
    assert_eq!(twins_of(&entry_schema("duplicate")), "duplicate");
    let old = load(&entry_schema("duplicate")).unwrap();
    let mut new = load(&entry_schema("")).unwrap();
    new.version = 2;
    let t = plan::plan(&old, &new).to_text();
    assert!(t.contains("twins duplicate -> unique") && t.contains("write `duplicate` to keep the stored kind"), "{t}");
    // Said or not, a unique child is unchanged against a unique one.
    let mut same = load(&entry_schema("unique")).unwrap();
    same.version = 2;
    assert!(!plan::plan(&load(&entry_schema("")).unwrap(), &same).breaking());
}

/// A renamed type (issue 314): the plan refuses it as a removal and an addition, and the
/// refusal names the likely rename and the way out; a removal with no look-alike says nothing more.
#[test]
fn a_renamed_type_is_refused_with_a_hint() {
    let v1 = "schema t version 1\naggregate Customer {\n  key id: string(12)\n  child Account [number: string(20)] unique {\n    1 balance: decimal(18,2)\n    child Entry [seq: int64] unique {\n      1 amount: decimal(18,2)\n      2 ref: string(32)\n    }\n  }\n}\n";
    let v2 = v1.replace("child Entry", "child Posting");
    let p = plan::plan(&load(v1).unwrap(), &load(&v2).unwrap());
    assert!(p.breaking());
    let text = p.to_text();
    assert!(text.contains("REFUSED node Customer/Account/Entry: removed (its stored nodes would be orphaned); Posting has the same key and fields"), "{text}");
    assert!(text.contains("a type cannot be renamed"), "{text}");
    // A different key: not a look-alike.
    let v3 = v2.replace("[seq: int64]", "[seq: int32]");
    let text = plan::plan(&load(v1).unwrap(), &load(&v3).unwrap()).to_text();
    assert!(text.contains("Entry: removed (its stored nodes would be orphaned)\n") && !text.contains("cannot be renamed"), "{text}");
}

/// An optional index part (issue 217): the schema loads, and a required indexed field may become
/// optional (every stored node has a value, so the index holds all of them).
#[test]
fn an_optional_index_part_loads_and_a_required_one_may_become_optional() {
    let src = |opt: &str, v: u32| format!("schema o version {v}\naggregate A {{ key id: string(4)\n 1 n: string(3){opt} }}\nindex i on A(n) unique");
    let old = load(&src("", 1)).unwrap();
    let new = load(&src(" optional", 2)).unwrap();
    let p = plan::plan(&old, &new);
    assert!(!p.breaking(), "{}", p.to_text());
}

/// A partial index (issue 217): adding, changing or removing the `where` condition of an index
/// is a rebuild of the index, not a breaking change (spec/schema.md 4.5).
#[test]
fn a_changed_index_condition_rebuilds_the_index() {
    let src = |cond: &str, v: u32| {
        format!(
            "schema o version {v}\naggregate A {{ key id: string(4)\n 1 s: enum {{ open = \"O\", shut = \"S\" }}\n 2 n: string(3) }}\nindex i on A(n){cond}"
        )
    };
    let old = load(&src("", 1)).unwrap();
    for (cond, v) in [(" where s = open", 2), (" where s != open", 3)] {
        let new = load(&src(cond, v)).unwrap();
        let p = plan::plan(&old, &new);
        assert!(!p.breaking(), "{}", p.to_text());
        assert_eq!(p.build, ["i"], "{}", p.to_text());
        // And back: the condition removed also rebuilds it.
        let p = plan::plan(&new, &old.clone());
        assert!(!p.breaking() || p.to_text().contains("version"), "{}", p.to_text());
    }
    let a = load(&src(" where s = open", 2)).unwrap();
    let b = load(&src(" where s = shut", 3)).unwrap();
    let p = plan::plan(&a, &b);
    assert!(!p.breaking(), "{}", p.to_text());
    assert_eq!(p.build, ["i"]);
}

/// OliviaDB/oliviadb#455: a changed profile is itemized, and what it loses is marked. Each case
/// changes one thing of the bank example's profiles; the expected lines follow from the rules of
/// spec/schema.md 6 (a grant removed or narrowed takes access away, a grant added gives it).
fn profile_lines(edit: impl Fn(String) -> String) -> (plan::Plan, String) {
    let old = load(&bank()).unwrap();
    let new = load(&edit(bank())).unwrap();
    let p = plan::plan(&old, &new);
    let t = p.to_text();
    (p, t)
}

#[test]
fn a_changed_profile_says_what_it_loses_and_what_it_gains() {
    let (p, t) = profile_lines(|s| s.replace("  lookup card_by_pan -> Customer\n", ""));
    assert!(t.contains("warning profile teller: loses lookup card_by_pan"), "{t}");
    assert!(p.loses_access() && !t.contains("profile teller changed"), "{t}");
    for (line, verb) in [
        ("  get    Customer/{id}                       fields(name, branch, kind)\n", "get Customer/{id}"),
        ("  list   Customer/{id}/Account\n", "list Customer/{id}/Account"),
        ("  range  Customer/{id}/Account/{n}/Txn by posted limit 100\n", "range Customer/{id}/Account/{n}/Txn"),
        ("  update Customer/{id}/Account/{n}           fields(status)\n", "update Customer/{id}/Account/{n}"),
        ("  insert Customer/{id}/Note\n", "insert Customer/{id}/Note"),
    ] {
        let (p, t) = profile_lines(|s| s.replace(line, ""));
        assert!(t.contains(&format!("warning profile teller: loses {verb}")), "{verb}: {t}");
        assert!(p.loses_access());
    }
    let (p, t) = profile_lines(|s| s.replace("  lookup card_by_pan -> Customer\n", "  lookup card_by_pan -> Customer\n  delete Customer/{id}/Note/{n}\n"));
    assert!(t.contains("ok      profile teller: gains delete Customer/{id}/Note/{n}"), "{t}");
    assert!(!p.loses_access(), "{t}");
    let (_, t) = profile_lines(|s| s.replace("fields(name, branch, kind)", "fields(name)"));
    assert!(t.contains("warning profile teller: loses part of get Customer/{id} fields(name, branch, kind) -> get Customer/{id} fields(name)"), "{t}");
    let (p, t) = profile_lines(|s| s.replace("by posted limit 100", "by posted limit 500"));
    assert!(t.contains("ok      profile teller: gains range") && !p.loses_access(), "{t}");
    let (_, t) = profile_lines(|s| s.replace("by posted limit 100", "by posted limit 10"));
    assert!(t.contains("warning profile teller: loses part of range"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("  rows Customer where branch = $user.branch\n", ""));
    assert!(t.contains("ok      profile teller: gains: rows Customer where branch"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("  mask Customer.tax_id partial(4)\n", ""));
    assert!(t.contains("ok      profile teller: gains: mask on Customer.tax_id removed"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("  mask Customer.tax_id partial(4)\n", "  mask Customer.tax_id partial(4)\n  mask Customer.name token\n"));
    assert!(t.contains("warning profile teller: loses the plain value of Customer.name"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("  pii masked\n", ""));
    assert!(t.contains("ok      profile kyc_agent: gains: pii masked"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("60 calls/min", "30 calls/min"));
    assert!(t.contains("warning profile kyc_agent: quota 60 calls per min -> 30 calls per min"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("  quota  60 calls/min\n", ""));
    assert!(t.contains("ok      profile kyc_agent: quota 60 calls per min -> no quota"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("except Customer/Account/Txn.note", "except Customer/Account/Txn.note, Customer.tax_id"));
    assert!(t.contains("warning profile kyc_agent: loses part of get"), "{t}");
    let (_, t) = profile_lines(|s| s.replace("  txn scope cross max 4 records on (Customer)\n", "  txn scope aggregate\n"));
    assert!(t.contains("warning profile payments: loses transactions over several aggregates"), "{t}");
    let (p, t) = profile_lines(|s| s);
    assert!(p.profile_changes.is_empty() && !p.loses_access() && t == "no changes\nplan accepted\n", "{t}");
}

/// OliviaDB/oliviadb#323: a type that gains `auto per_parent` or `auto commit_time` is listed in the plan (spec/schema.md
/// 4.11: the server then assigns the key part and writes the time; stored nodes keep what they have).
#[test]
fn a_type_that_gains_auto_keys_and_times_is_listed() {
    let old_src = "schema autos version 1\naggregate Account {\n  key id: string(4)\n  1 balance: decimal(9,2)\n  child Posting [seq: int64] unique {\n    1 posted: timestamp\n    2 amount: decimal(9,2)\n  }\n}\n";
    let new_src = old_src
        .replace("version 1", "version 2")
        .replace("[seq: int64]", "[seq: int64 auto per_parent]")
        .replace("1 posted: timestamp", "1 posted: timestamp auto commit_time");
    let p = plan::plan(&load(old_src).unwrap(), &load(&new_src).unwrap());
    assert!(!p.breaking(), "{}", p.to_text());
    let text = p.to_text();
    assert!(text.contains("key part seq is now `auto per_parent`"), "{text}");
    assert!(text.contains("field Account/Posting.posted: is now `auto commit_time`") || text.contains("posted: is now `auto commit_time`"), "{text}");
    // And back.
    let back = plan::plan(&load(&new_src).unwrap(), &load(&old_src.replace("version 1", "version 3")).unwrap());
    assert!(back.to_text().contains("no longer `auto per_parent`") && back.to_text().contains("no longer `auto commit_time`"), "{}", back.to_text());
}

/// Issue 280: a backfill on a field that was required and stays required has no effect, and the
/// plan says so (it is a warning, not a refusal); the change that does use one gets none.
#[test]
fn a_backfill_on_a_field_that_was_already_required_is_noted() {
    let p = plan::plan(&base(""), &base_v(2, " backfill \"x\""));
    assert!(!p.breaking(), "{}", p.to_text());
    assert!(p.changes.iter().any(|c| c.warning && c.change.contains("has no effect") && c.what == "field A.nick"), "{}", p.to_text());
    let p = plan::plan(&base(" optional"), &base_v(2, " backfill \"x\""));
    assert!(!p.changes.iter().any(|c| c.change.contains("has no effect")), "{}", p.to_text());
}

/// Refs OliviaDB/oliviadb#921: plan texts (unique index, removed-profile without `no changes`,
/// unchanged profile round-tripped through canonical JSON, enum schema syntax and reordered enum)
/// and error spans (`decimal(5,6)` and `ref Rel -> B`).
#[test]
fn plan_texts_and_spans_for_issue_921() {
    // 1. decimal(5,6) on line 4 reports line 4 (not line 5:1).
    let bad_dec = "schema s version 1\naggregate A {\n  key id: string(4)\n  1 x: decimal(5,6)\n}\n";
    let errs = load(bad_dec).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].line, 4, "decimal(5,6) span: {errs:?}");
    assert!(errs[0].msg.contains("scale"), "{errs:?}");

    // 2. `ref Rel -> B` on line 5 reports line 5 (not the aggregate line 2).
    let bad_ref = "schema s version 1\naggregate A {\n  key id: string(4)\n  1 x: string(4)\n  ref Rel -> B\n}\naggregate B {\n  key id: string(4)\n}\n";
    let errs = oliviadb_schema::load_new(bad_ref, &Default::default()).unwrap_err();
    assert!(errs.iter().any(|d| d.line == 5 && d.msg.contains("ref statements")), "{errs:?}");

    // 3. Unique index added says `added (unique, sync)`.
    let v1 = "schema s version 1\naggregate A {\n  key id: string(4)\n  1 email: string(40)\n  2 status: enum { active = \"A\", closed = \"C\" }\n}\nprofile app for service \"app\" {\n  get A/{id}\n}\nprofile extra for service \"extra\" {\n  get A/{id}\n}\n";
    let v2 = v1.replace("version 1", "version 2") + "index by_email on A(email) unique\n";
    let p = plan::plan(&load(v1).unwrap(), &load(&v2).unwrap());
    assert!(p.to_text().contains("ok      index by_email: added (unique, sync)"), "{}", p.to_text());

    // 4. Profile-only removal does NOT print `no changes`.
    let v2_rm = v1.replace("version 1", "version 2").replace("profile extra for service \"extra\" {\n  get A/{id}\n}\n", "");
    let p = plan::plan(&load(v1).unwrap(), &load(&v2_rm).unwrap());
    let t = p.to_text();
    assert!(!t.contains("no changes"), "{t}");
    assert!(t.contains("profile extra removed (its callers are refused)"), "{t}");

    // 5. Same file planned against its canonical JSON (as stored on deploy) prints no profile change.
    let parsed = load(v1).unwrap();
    let stored = oliviadb_schema::canon::parse_json(&oliviadb_schema::canon::canonical(&parsed)).unwrap();
    let p = plan::plan(&stored, &parsed);
    assert_eq!(p.to_text(), "no changes\nplan accepted\n");

    // 6. Narrowed enum prints schema syntax, not internal JSON; reordered enum says `enum members reordered`.
    let v2_narrow = v1.replace("version 1", "version 2").replace("active = \"A\", closed = \"C\"", "active = \"A\"");
    let p = plan::plan(&load(v1).unwrap(), &load(&v2_narrow).unwrap());
    let t = p.to_text();
    assert!(p.breaking() && t.contains(r#"enum { active = "A", closed = "C" } -> enum { active = "A" }"#), "{t}");
    assert!(!t.contains("{\"enum\":"), "{t}");

    let v2_reorder = v1.replace("version 1", "version 2").replace("active = \"A\", closed = \"C\"", "closed = \"C\", active = \"A\"");
    let p = plan::plan(&load(v1).unwrap(), &load(&v2_reorder).unwrap());
    let t = p.to_text();
    assert!(!p.breaking() && t.contains("enum members reordered") && !t.contains("enum widened"), "{t}");
}

// OliviaDB/oliviadb#920: the refusal of a granted field names the deployed profile and grant, and the way in
// two versions.
#[test]
fn a_granted_field_is_refused_with_the_grant_and_the_way_out() {
    let v1 = "schema p version 1\naggregate Person {\n  key id: string(6)\n  1 name: string(20)\n  2 city: string(20)\n}\nprofile app for service \"svc\" {\n  get Person/{id}\n  insert Person\n  update Person/{id} fields(city)\n}\n";
    let renamed = v1.replace("version 1", "version 2").replace("2 city:", "2 town:").replace("fields(city)", "fields(town)");
    let gone = v1.replace("version 1", "version 2").replace("  2 city: string(20)\n", "").replace("  update Person/{id} fields(city)\n", "");
    for (new, verb) in [(renamed, "rename"), (gone, "remove")] {
        let p = plan::plan(&load(v1).unwrap(), &load(&new).unwrap());
        let text = p.to_text();
        let line = text.lines().find(|l| l.contains("field Person.city")).unwrap_or_else(|| panic!("{text}"));
        for part in [
            "the deployed profile app grants it (update Person/{id} fields(city))",
            &format!("remove the grant in one version, then {verb} the field in the next"),
        ] {
            assert!(line.contains(part), "{part}: {line}");
        }
    }
}

/// The plan names what a change of a `backfill` does to records without a stored value, and the
/// indexes that are built again for it.
#[test]
fn a_change_of_a_backfill_is_told_with_its_indexes() {
    let ix = "\nindex by_nick on A(nick)\n";
    let of =
        |how: &str, v: u32| load(&format!("schema o version {v}\naggregate A {{\n key id: string(4)\n 1 a: int8\n 2 nick: string(5){how}\n}}{ix}")).unwrap();
    let text = |old: &str, new: &str| {
        let p = plan::plan(&of(old, 1), &of(new, 2));
        assert!(!p.breaking(), "{}", p.to_text());
        p.to_text()
    };
    for (old, new, said) in [
        (" optional", " backfill \"x\"", "or before it existed"),
        (" backfill \"x\"", " backfill \"y\"", "reads \"y\" from now on"),
        (" backfill \"x\"", "", "removed"),
    ] {
        let t = text(old, new);
        assert!(t.contains(said) && t.contains("index by_nick: holds a field whose backfill changes: built again online"), "{old} -> {new}: {t}");
        assert!(!t.contains("no effect"), "{t}");
    }
    assert!(!text("", " backfill \"x\"").contains("by_nick"));
}
