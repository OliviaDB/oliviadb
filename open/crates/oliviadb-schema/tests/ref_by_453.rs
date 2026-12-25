// SPDX-License-Identifier: Apache-2.0
//! `ref ... by INDEX` (OliviaDB/oliviadb#453, spec/schema.md 4.16).

const OK: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  child Account [number: string(8)] unique { 1 iban: string(20) 2 bic: string(11) 3 city: string(20) }
}
index account_by_iban on Customer/Account(iban) unique
index account_by_city on Customer/Account(city)
index account_by_both on Customer/Account(iban, bic) unique
index account_by_lower on Customer/Account(lower(iban)) unique
index account_by_bic_de on Customer/Account(bic) unique where iban = "DE"
index customer_by_id on Customer(id) unique
aggregate Payment {
  key id: string(8)
  1 account: ref Customer/Account by account_by_iban on delete restrict
}
"#;

fn problems(src: &str) -> String {
    match oliviadb_schema::load(src) {
        Ok(_) => String::new(),
        Err(e) => e.iter().map(|d| d.msg.clone()).collect::<Vec<_>>().join("\n"),
    }
}

#[test]
fn a_ref_by_a_unique_index_of_its_target_is_accepted_and_round_trips() {
    assert_eq!(problems(OK), "");
    let sc = oliviadb_schema::load(OK).unwrap();
    let text = oliviadb_schema::fmt::format(&sc);
    assert!(text.contains("ref Customer/Account by account_by_iban on delete restrict"), "{text}");
    assert_eq!(oliviadb_schema::load(&text).unwrap().aggregates, sc.aggregates);
    // The canonical JSON carries the index, and reads back the same.
    let json = oliviadb_schema::canon::canonical(&sc);
    assert!(json.contains("\"by\":\"account_by_iban\""), "{json}");
    let back = oliviadb_schema::canon::parse_json(&json).unwrap();
    assert_eq!(back.aggregates, sc.aggregates);
}

#[test]
fn an_index_that_cannot_name_one_node_by_one_value_is_refused() {
    for (by, want) in [
        ("account_by_city", "is not a unique index"),
        ("account_by_both", "has 2 parts"),
        ("account_by_lower", "indexes a function"),
        ("account_by_bic_de", "is partial"),
        ("customer_by_id", "is on Customer, and the reference leads to Customer/Account"),
        ("nope", "names no index"),
    ] {
        let got = problems(&OK.replace("by account_by_iban", &format!("by {by}")));
        assert!(got.contains(want), "{by}: wanted {want:?}, got {got:?}");
    }
    let got = problems(
        &OK.replace("1 account: ref Customer/Account by account_by_iban on delete restrict", "1 account: ref ../Account by account_by_iban on delete restrict"),
    );
    assert!(got.contains("not a relative path") || got.contains("names no node type"), "{got}");
    let got = problems(&OK.replace("on delete restrict", "on delete restrict acyclic"));
    assert!(got.contains("acyclic"), "{got}");
}

#[test]
fn a_key_part_cannot_go_by_an_index() {
    let src = r#"schema k version 1
aggregate Part { key no: string(8) 1 sku: string(8) }
index part_by_sku on Part(sku) unique
aggregate Item { key no: string(4) child Uses [part: ref Part by part_by_sku] unique { 1 qty: int32 } }
"#;
    assert!(problems(src).contains("`by` (a reference through an index) is not offered on a key part"), "{}", problems(src));
}

#[test]
fn changing_what_a_reference_goes_by_is_a_breaking_change() {
    let old = oliviadb_schema::load(OK).unwrap();
    let new = oliviadb_schema::load(&OK.replace(" by account_by_iban", "")).unwrap();
    let p = oliviadb_schema::plan::plan(&old, &new);
    assert!(p.changes.iter().any(|c| c.breaking), "{:?}", p.changes);
}

#[test]
fn clients_take_the_value_as_text_and_rules_cannot_take_its_levels() {
    use oliviadb_schema::codegen::Lang;
    use oliviadb_schema::codegen::dsl::{DslOptions, generate};
    let src = format!("{OK}profile app for service \"app\" {{\n  get Payment/{{id}}\n  insert Payment\n}}\n");
    let sc = oliviadb_schema::load(&src).unwrap();
    let o = DslOptions { profile: Some("app".into()), api: 2, ..Default::default() };
    let rust = generate(&sc, Lang::Rust, &o).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n");
    assert!(rust.contains("account: String") && !rust.contains("Ref<Account>"), "{rust}");
    let py = generate(&sc, Lang::Python, &o).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n");
    assert!(py.contains("account: str"), "{py}");
    // `part()` takes the levels of a path; a reference by index has one value.
    let with_rule = OK.replace("on delete restrict\n}", "on delete restrict\n  check one_level: part(account, 1) = \"x\"\n}");
    let got = problems(&with_rule);
    assert!(got.contains("reference by index"), "{got}");
}
