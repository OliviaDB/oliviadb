// SPDX-License-Identifier: Apache-2.0
//! `**` before a type name (OliviaDB/oliviadb#452, spec/schema.md 4.18).
//!
//! Expected values: a grant written with `**` is the grant with the levels written out and any
//! key at them ("no more access than the same full paths", the issue; the access path dependence
//! is E. F. Codd's, CACM 13(6), 1970).

const FLAT: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  child Account [number: string(8)] unique { 1 balance: int64 }
}
profile p for service "svc" {
  get Customer/{c}/**/Account/{a}
  update Customer/{c}/**/Account/{a} fields(balance)
}
"#;

fn deep() -> String {
    FLAT.replace("version 1", "version 2").replace(
        "  child Account [number: string(8)] unique { 1 balance: int64 }\n",
        "  child Contract [no: string(8)] unique {\n    child Account [number: string(8)] unique { 1 balance: int64 }\n  }\n",
    )
}

fn paths(src: &str) -> Vec<String> {
    oliviadb_schema::load(src).unwrap().profiles[0].grants.iter().map(|g| g.path.clone()).collect()
}

#[test]
fn a_grant_with_a_gap_is_the_full_path_of_the_schema_it_is_loaded_with() {
    assert_eq!(paths(FLAT), ["Customer/{c}/Account/{a}", "Customer/{c}/Account/{a}"]);
    assert_eq!(paths(&deep()), ["Customer/{c}/Contract/*/Account/{a}", "Customer/{c}/Contract/*/Account/{a}"]);
}

#[test]
fn the_schema_keeps_the_written_form() {
    let sc = oliviadb_schema::load(&deep()).unwrap();
    let text = oliviadb_schema::fmt::format(&sc);
    assert!(text.contains("get Customer/{c}/**/Account/{a}"), "{text}");
    assert_eq!(oliviadb_schema::load(&text).unwrap(), sc);
    let json = oliviadb_schema::canon::canonical(&sc);
    assert!(json.contains("Customer/{c}/**/Account/{a}"), "{json}");
    assert_eq!(oliviadb_schema::load(&json).unwrap(), sc);
}

#[test]
fn a_gap_that_names_no_type_below_is_refused() {
    for bad in ["Customer/{c}/**/Nope/{a}", "Customer/{c}/**/Customer/{a}", "Customer/**/Account/{a}"] {
        let src = FLAT.replace("get Customer/{c}/**/Account/{a}", &format!("get {bad}"));
        assert!(oliviadb_schema::load(&src).is_err(), "{bad}");
    }
}
