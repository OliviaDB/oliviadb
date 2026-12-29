// SPDX-License-Identifier: Apache-2.0
//! What a generated client offers, worked out from the schema language's example
//! (`spec/schema/examples/bank.olv`) by hand: one method per grant (a proposal none),
//! the fields each profile shows (`fields(...)`, `except`, masks and `pii masked` turning
//! values into strings, variant fields optional), updates limited to the granted fields.
//! The typed code generated from it is built and run against a server in
//! `open/crates/oliviadb-server/tests/codegen_*.rs`.

use oliviadb_schema::codegen::dsl::{DslOptions, generate};
use oliviadb_schema::codegen::{Api, Kind, Lang, Scalar, model};

fn bank() -> oliviadb_schema::Schema {
    oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap()
}

fn names(api: &Api) -> Vec<String> {
    api.methods.iter().map(|m| m.words.join("_")).collect()
}

fn read<'a>(api: &'a Api, tpath: &str) -> Vec<(&'a str, &'a Scalar, bool)> {
    let n = api.nodes.iter().find(|n| n.tpath == tpath).unwrap();
    n.read.as_ref().unwrap().iter().map(|f| (f.name.as_str(), &f.ty, f.required)).collect()
}

#[test]
fn teller() {
    let api = model(&bank(), "teller").unwrap();
    assert_eq!(
        names(&api),
        ["get_customer", "list_customer_account", "range_customer_account_txn", "update_customer_account", "insert_customer_note", "lookup_card_by_pan"]
    );
    assert!(api.skipped.is_empty());
    // get Customer/{id} fields(name, branch, kind): nothing masked is shown; kind an enum.
    let c = read(&api, "Customer");
    assert_eq!(c.iter().map(|x| (x.0, x.2)).collect::<Vec<_>>(), [("name", true), ("branch", true), ("kind", true)]);
    assert!(matches!(c[2].1, Scalar::Enum(i) if api.enums[*i].members == ["retail", "corporate"]));
    // The listing shows every field of Account; the range every field of Txn; seq is int32.
    assert_eq!(read(&api, "Customer/Account").iter().map(|x| x.0).collect::<Vec<_>>(), ["currency", "balance", "status"]);
    assert_eq!(read(&api, "Customer/Account/Txn").iter().map(|x| x.0).collect::<Vec<_>>(), ["amount", "merchant", "note"]);
    let txn = api.nodes.iter().find(|n| n.tpath == "Customer/Account/Txn").unwrap();
    assert!(txn.twin, "duplicate keys");
    assert_eq!(
        txn.key.iter().map(|k| (k.name.as_str(), k.ty.clone())).collect::<Vec<_>>(),
        [("posted", Scalar::Str), ("seq", Scalar::Small { bits: 32, signed: true })]
    );
    // update ... fields(status): the patch has status alone.
    let acct = api.nodes.iter().find(|n| n.tpath == "Customer/Account").unwrap();
    assert_eq!(acct.patch.as_ref().unwrap().iter().map(|f| (f.name.as_str(), f.required)).collect::<Vec<_>>(), [("status", false)]);
    // insert Customer/{id}/Note: the new note's one field; Note is never read.
    let note = api.nodes.iter().find(|n| n.tpath == "Customer/Note").unwrap();
    assert!(note.read.is_none() && note.twin && note.key.is_empty());
    assert_eq!(note.new.as_ref().unwrap().iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["text"]);
    // range ... limit 100; lookup through card_by_pan with the root as get shows it.
    assert!(api.methods.iter().any(|m| matches!(m.kind, Kind::List { limit: Some(100), as_of: false, .. })));
    assert!(api.methods.iter().any(|m| matches!(&m.kind, Kind::Lookup { index, parts, root: Some(_) } if index == "card_by_pan" && parts.len() == 1)));
}

#[test]
fn kyc_agent() {
    let api = model(&bank(), "kyc_agent").unwrap();
    assert_eq!(names(&api), ["get_customer_tree", "search_customer", "watch_customer_account"]);
    assert_eq!(api.skipped.len(), 1, "propose insert is no method");
    // pii masked: name, tax_id (also masked by token) and birth_date are strings; the
    // variant's fields optional.
    let c = read(&api, "Customer");
    let want = [
        ("name", Scalar::Str, true),
        ("tax_id", Scalar::Str, true),
        ("branch", Scalar::Str, true),
        ("birth_date", Scalar::Str, false),
        ("reg_no", Scalar::Str, false),
    ];
    for (n, t, r) in want {
        let f = c.iter().find(|x| x.0 == n).unwrap();
        assert_eq!((f.1, f.2), (&t, r), "{n}");
    }
    // except Customer/Account/Txn.note: in the tree, in search hits and in changes.
    assert_eq!(read(&api, "Customer/Account/Txn").iter().map(|x| x.0).collect::<Vec<_>>(), ["amount", "merchant"]);
    // The tree: every child type; the search hits: every type of the aggregate; the
    // changes: Account and what is under it.
    let root = api.nodes.iter().find(|n| n.tpath == "Customer").unwrap();
    assert_eq!(root.tree.as_ref().unwrap().iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Account", "Card", "Note"]);
    let union = |name: &str| api.unions.iter().find(|u| u.name == name).unwrap().nodes.iter().map(|n| api.nodes[*n].tpath.clone()).collect::<Vec<_>>();
    assert_eq!(union("SearchCustomerHit"), ["Customer", "Customer/Account", "Customer/Account/Txn", "Customer/Card", "Customer/Note"]);
    assert_eq!(union("WatchCustomerAccountChange"), ["Customer/Account", "Customer/Account/Txn"]);
    // as_of allowed: the read takes a version; search within the grant's 4000 tokens.
    assert!(matches!(api.methods[0].kind, Kind::Get { tree: true, as_of: true, .. }));
    assert!(matches!(api.methods[1].kind, Kind::Search { budget: Some(4000), .. }));
    // No language offers the proposal: no collection of the profile may be inserted into.
    let opts = DslOptions { profile: Some("kyc_agent".into()), ..Default::default() };
    for (lang, grant) in [(Lang::Rust, "impl CanInsert"), (Lang::Ts, "[INSERT]"), (Lang::Python, "_d.Insertable"), (Lang::Java, "CanInsert")] {
        let text: String = generate(&bank(), lang, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
        assert!(!text.contains(grant), "{lang:?}");
    }
    // Under teller, notes may be inserted (the same check is not vacuous).
    let teller = DslOptions { profile: Some("teller".into()), ..Default::default() };
    for (lang, grant) in [(Lang::Rust, "impl CanInsert for NoteColl"), (Lang::Ts, "[INSERT]"), (Lang::Python, "_d.Insertable[Note"), (Lang::Java, "CanInsert")]
    {
        let text: String = generate(&bank(), lang, &teller).unwrap().into_iter().map(|(_, t)| t).collect();
        assert!(text.contains(grant), "{lang:?}");
    }
}

#[test]
fn refusals() {
    let e = model(&bank(), "nobody").unwrap_err();
    assert!(e.contains("no profile nobody") && e.contains("teller"), "{e}");
}

/// `put` (OliviaDB/oliviadb#115) is generated where the profile grants `insert` and an `update`
/// of every field a new node sets, on a type with a unique key: a `put` of a node that exists
/// sends all of them. Expected: the grant rules of `spec/sdk-dsl.md` 3 (the `put` row).
#[test]
fn put_is_generated_only_where_insert_and_a_full_update_are_granted() {
    let sc = oliviadb_schema::load(
        r#"schema shelves version 1
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  2 count: int32
  child Book [isbn: string(13)] unique { 1 title: string(80) 2 price: decimal(9,2) }
  child Log ordered { 1 note: text }
}
profile full for service "full" {
  insert Shelf
  insert Shelf/{id}/Book
  insert Shelf/{id}/Log
  update Shelf/{id} fields(label, count)
  update Shelf/{id}/Book/{n} fields(price)
  update Shelf/{id}/Log/{n} fields(note)
}
profile insert_only for service "io" {
  insert Shelf
}
"#,
    )
    .unwrap();
    let opts = DslOptions { profile: Some("full".into()), ..Default::default() };
    let gen_ = |lang, opts: &DslOptions| generate(&sc, lang, opts).unwrap().into_iter().map(|(_, t)| t).collect::<String>();
    for (lang, yes, no) in [
        (Lang::Rust, "impl CanPut for ShelfColl", "impl CanPut for BookColl"),
        (Lang::Ts, "declare readonly [PUT]: true;", "declare readonly [PUT]: true;\n  }\n\n  /** The `Shelf/Book`"),
        (Lang::Python, "_d.Puttable[Shelf, Shelf.New]", "_d.Puttable[Book"),
    ] {
        let text = gen_(lang, &opts);
        assert!(text.contains(yes), "{lang:?}: Shelf has insert and an update of every field");
        if lang != Lang::Ts {
            assert!(!text.contains(no), "{lang:?}: a Book's update does not grant the title, a Log is unkeyed");
        }
        assert!(!text.contains("CanPut for LogColl") && !text.contains("Puttable[Log"), "{lang:?}: an unkeyed type has no put");
    }
    let ts = gen_(Lang::Ts, &opts);
    assert_eq!(ts.matches("[PUT]: true").count(), 1, "only Shelf");
    let io = DslOptions { profile: Some("insert_only".into()), ..Default::default() };
    for lang in [Lang::Rust, Lang::Ts, Lang::Python] {
        let text = gen_(lang, &io);
        assert!(!text.contains("CanPut") && !text.contains("[PUT]: true") && !text.contains("Puttable"), "{lang:?}: no update, no put");
    }
    // Java: `CanPut` on the collection records (OliviaDB/oliviadb#115), the client's `put` takes only those.
    let java: std::collections::BTreeMap<String, String> = generate(&sc, Lang::Java, &opts).unwrap().into_iter().collect();
    let coll = |m: &std::collections::BTreeMap<String, String>, n: &str| {
        m.iter().find(|(k, _)| k.ends_with(&format!("/{n}.java"))).map(|(_, v)| v.clone()).unwrap_or_default()
    };
    assert!(coll(&java, "ShelfColl").contains("CanPut"), "Shelf has insert and an update of every field");
    assert!(!coll(&java, "BookColl").contains("CanPut") && !coll(&java, "LogColl").contains("CanPut"));
    let java_io: std::collections::BTreeMap<String, String> = generate(&sc, Lang::Java, &io).unwrap().into_iter().collect();
    assert!(java_io.values().all(|t| !t.contains("CanPut")), "no update, no put");
    // Without a profile every grant is given, so every keyed type has put.
    let all = gen_(Lang::Rust, &DslOptions::default());
    assert!(all.contains("impl CanPut for ShelfColl") && all.contains("impl CanPut for BookColl") && !all.contains("CanPut for LogColl"));
}

/// Each aggregate root has `of(ref)`, the typed path of the node a reference names, so that
/// `list(..).include(..)` and `get` take it (OliviaDB/oliviadb#116); a type that is not a root has
/// none (a reference names the key levels below where it starts, and a root has no level above).
/// Where the profile grants no read, the path has no `get` and the call does not compile.
#[test]
fn a_root_has_of_for_the_target_of_a_reference() {
    let sc = oliviadb_schema::load(
        r#"schema shelves version 1
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  child Book [isbn: string(13)] unique { 1 title: string(80) }
}
profile full for service "full" {
  get Shelf/{id}
  list Shelf
}
"#,
    )
    .unwrap();
    let opts = DslOptions { profile: Some("full".into()), ..Default::default() };
    for (lang, of, not) in [
        (Lang::Rust, "pub fn of(r: &Ref<Shelf>) -> ShelfPath", "Ref<Book>) -> BookPath"),
        (Lang::Ts, "of(ref: Ref<Shelf>): ShelfPath", "of(ref: Ref<Book>)"),
        (Lang::Python, "def of(ref: _d.Ref[Shelf]) -> ShelfPath:", "def of(ref: _d.Ref[Book])"),
    ] {
        let text = generate(&sc, lang, &opts).unwrap().into_iter().map(|(_, t)| t).collect::<String>();
        assert!(text.contains(of), "{lang:?}: {of}");
        assert!(!text.contains(not), "{lang:?}: only a root has of");
    }
}

/// `sum`, `min` and `max` of a listing (`spec/sdk-dsl.md` 3): a handle per field the profile shows
/// as stored that has an order; none for a masked field, a bool or an enum; `sum` only on integer
/// and decimal handles (a float has `min` and `max`).
#[test]
fn field_handles_exist_for_stored_ordered_fields_only() {
    let sc = oliviadb_schema::load(
        r#"schema shelves version 1
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  2 count: int32
  3 weight: float64
  4 price: decimal(9,2)
  5 open: bool
  6 secret: string(20)
}
profile full for service "full" {
  list Shelf
  mask Shelf.secret redact
}
profile none for service "none" {
  get Shelf/{id}
}
"#,
    )
    .unwrap();
    let opts = DslOptions { profile: Some("full".into()), ..Default::default() };
    let text = |lang| generate(&sc, lang, &opts).unwrap().into_iter().map(|(_, t)| t).collect::<String>();
    let rust = text(Lang::Rust);
    assert!(rust.contains("pub struct ShelfFields;"));
    assert!(rust.contains("pub fn count() -> Field<Shelf, i32>"), "{rust}");
    assert!(rust.contains("pub fn price() -> Field<Shelf, Decimal>"));
    assert!(rust.contains("pub fn weight() -> Field<Shelf, f64>"));
    assert!(!rust.contains("pub fn open() -> Field") && !rust.contains("pub fn secret() -> Field"));
    let ts = text(Lang::Ts);
    assert!(ts.contains("count: new SumField<Shelf, number, bigint>(\"count\", V.int, \"int\")"), "{ts}");
    assert!(ts.contains("price: new SumField<Shelf, Decimal, Decimal>"));
    assert!(ts.contains("weight: new OrdField<Shelf, number>(\"weight\", V.float)"));
    assert!(!ts.contains("secret: new") && !ts.contains("open: new"));
    let py = text(Lang::Python);
    assert!(py.contains("count: _d.SumField[\"Shelf\", int] = _d.SumField(\"count\", _d.c_int)"), "{py}");
    assert!(py.contains("weight: _d.Field[\"Shelf\", float] = _d.Field(\"weight\", _d.c_float)"));
    assert!(!py.contains("secret: _d.Field") && !py.contains("open: _d.Field"));
    let java = text(Lang::Java);
    assert!(java.contains("public static IntegerField<Shelf, Integer> count()"), "{java}");
    assert!(java.contains("public static DecimalField<Shelf> price()"));
    // The doc does not offer `sum` for every handle (OliviaDB/oliviadb#358: `Note` has only text).
    assert!(java.contains("{@code min} and {@code max} take, and {@code sum} when the field is an integer or a decimal."), "{java}");
    assert!(rust.contains("`min` and `max` take, and `sum` when the field is an integer or a decimal."), "{rust}");
    assert!(java.contains("public static OrderedField<Shelf, Double> weight()"));
    assert!(!java.contains(" secret() {\n            return new OrderedField") && !java.contains("open() {\n            return new"));
}

/// `update_checked` of the Rust client (OliviaDB/oliviadb#339) refuses what an update cannot
/// write: the generated model lists its key, path, masked fields and child listings (`fixed`), the
/// generated patch the fields the profile grants (`granted`) and their limits. Expected: the
/// grant rules of `spec/sdk-dsl.md` 3 (an update changes only the fields it names).
#[test]
fn the_rust_model_and_patch_say_what_update_checked_may_write() {
    let sc = oliviadb_schema::load(
        r#"schema shelves version 1
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  2 count: int32
  child Book [isbn: string(13)] unique { 1 title: string(80) }
}
profile app for service "app" {
  get Shelf/{id}
  get Shelf/{id}/Book/{n}
  update Shelf/{id} fields(count)
}
"#,
    )
    .unwrap();
    let opts = DslOptions { profile: Some("app".into()), ..Default::default() };
    let rust: String = generate(&sc, Lang::Rust, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(rust.contains("fn granted() -> Option<&'static [&'static str]> { Some(&[\"count\"]) }"), "{rust}");
    assert!(rust.contains("fn field_limits() -> &'static [(&'static str, &'static str)] {"), "{rust}");
    assert!(rust.contains("fn fixed(&self) -> Option<String> {"), "{rust}");
    assert!(rust.contains("(&self.id, &self.path,)"), "{rust}");
}

/// A node written by an older layout shows no value for a field the code added as optional: the
/// generated Rust model lists its optional fields, so the client reads them as absent, not as
/// the type's default (OliviaDB/oliviadb#316; `spec/schema.md` 4.5).
#[test]
fn the_rust_model_lists_its_optional_fields() {
    let sc = oliviadb_schema::load(
        r#"schema shelves version 2
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  2 tier: string(10) optional
}
profile app for service "app" {
  get Shelf/{id}
}
"#,
    )
    .unwrap();
    let opts = DslOptions { profile: Some("app".into()), ..Default::default() };
    let rust: String = generate(&sc, Lang::Rust, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(rust.contains("const OPTIONAL: &'static [&'static str] = &[\"tier\"];"), "{rust}");
    // The key parts by wire name, for the typed `returning` handle (OliviaDB/oliviadb#320).
    assert!(rust.contains("const KEY: &'static [&'static str] = &["), "{rust}");
}

// Issue 218: a lookup on an expression index is asked for in the function's result type
// (spec/schema.md 3): `year(joined)` is a whole number, `lower(email)` a string.
#[test]
fn lookup_on_an_expression_index_takes_the_result_type() {
    let sc = oliviadb_schema::load(
        "schema s version 1
aggregate C {
  key id: string(4)
  1 email: string(40)
  2 joined: timestamp
}
index by_email on C(lower(email))
index by_year on C(year(joined))
profile p for service \"svc\" {
  get C/{id}
  lookup by_email -> C
  lookup by_year -> C
}
",
    )
    .unwrap();
    let api = model(&sc, "p").unwrap();
    let part = |ix: &str| {
        api.methods
            .iter()
            .find_map(|m| match &m.kind {
                Kind::Lookup { index, parts, .. } if index == ix => Some(parts[0].ty.clone()),
                _ => None,
            })
            .unwrap()
    };
    assert!(matches!(part("by_email"), Scalar::Str));
    assert!(matches!(part("by_year"), Scalar::Small { bits: 32, signed: true }), "{:?}", part("by_year"));
}

/// OliviaDB/oliviadb#358: in 0.7.1, generated v1 TypeScript keeps `export * from "@olivia-db/client/dsl"`
/// and generated v1 Java keeps `public static final Map<String, String> LAYOUTS` so existing callers
/// still compile, but both are marked deprecated/internal and say what to import or use instead.
/// Rust keeps `#[doc(hidden)] pub use oliviadb::dsl::*;` alongside `pub mod prelude`, and Python
/// does no wildcard re-export of `oliviadb.dsl`.
#[test]
fn v1_hygiene_marks_compat_exports_deprecated_across_all_four_languages() {
    let opts = DslOptions { profile: Some("teller".into()), ..Default::default() };
    let ts: String = generate(&bank(), Lang::Ts, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(
        ts.contains("@deprecated since 0.7.1:")
            && ts.contains("@internal")
            && ts.contains("\"@olivia-db/client/dsl\"")
            && ts.contains("*/\nexport * from \"@olivia-db/client/dsl\";"),
        "{ts}"
    );
    let java: String = generate(&bank(), Lang::Java, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(
        java.contains("@deprecated since 0.7.1:")
            && java.contains("OliviaDbClient.catalog()")
            && java.contains("@Deprecated(since = \"0.7.1\")\n    public static final java.util.Map<String, String> LAYOUTS"),
        "{java}"
    );
    let rust: String = generate(&bank(), Lang::Rust, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(rust.contains("#[doc(hidden)]\npub use oliviadb::dsl::*;") && rust.contains("pub mod prelude {"), "{rust}");
    let py: String = generate(&bank(), Lang::Python, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(!py.contains("from oliviadb.dsl import *") && py.contains("from oliviadb import dsl as _d"), "{py}");
}

/// Refs OliviaDB/oliviadb#975: API 1 notes its deprecation in Rust, TypeScript and Python generated
/// outputs; Rust allows `deprecated` on its own re-exports so generated crates stay warning-free while
/// callers of `Db` get the lint. The Java `<Schema>Db`, `<Schema>HttpDb` and `<Schema>NativeDb` carry no
/// mark: the Spring integrations take them.
#[test]
fn api1_codegen_marks_deprecation_except_in_java() {
    let opts = DslOptions { profile: Some("kyc_agent".into()), ..Default::default() };
    let java_files = generate(&bank(), Lang::Java, &opts).unwrap();
    for cls in ["BankDb.java", "BankHttpDb.java", "BankNativeDb.java"] {
        let (_, text) = java_files.iter().find(|(p, _)| p.ends_with(cls)).unwrap_or_else(|| panic!("missing {cls}"));
        assert!(!text.contains("@Deprecated(since = \"0.7.1\")\npublic class "), "{cls}:\n{text}");
    }
    let rust: String = generate(&bank(), Lang::Rust, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(
        rust.contains("API 1 is deprecated since 0.7.1")
            && rust.contains("#[allow(deprecated)]\n#[doc(hidden)]\npub use oliviadb::dsl::*;")
            && rust.contains("#[allow(deprecated)]\n    pub use oliviadb::dsl::{Cmp, Date, Db, Decimal, Ref, Timestamp};"),
        "{rust}"
    );
    let ts: String = generate(&bank(), Lang::Ts, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(ts.contains("API 1 is deprecated since 0.7.1") && ts.contains("@olivia-db/client/model") && ts.contains("--api 2"), "{ts}");
    let py: String = generate(&bank(), Lang::Python, &opts).unwrap().into_iter().map(|(_, t)| t).collect();
    assert!(py.contains("API 1 is deprecated since 0.7.1") && py.contains("oliviadb.model") && py.contains("--api 2"), "{py}");
}
