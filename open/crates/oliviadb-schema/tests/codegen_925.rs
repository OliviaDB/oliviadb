// SPDX-License-Identifier: Apache-2.0
//! `codegen --profile` with a `variant` (OliviaDB/oliviadb#925): reads and inserts have one set of
//! case types when the profile shows every case field; where they differ, the field and the way
//! out are named.

use oliviadb_schema::codegen::{Lang, dsl};

fn schema(profile: &str) -> String {
    format!(
        r#"schema v version 1
aggregate Customer {{
  key id: string(12)
  1 name: string(40)
  2 kind: enum {{ person = "P", company = "C" }}
  variant on kind {{
    person  {{ 3 birth: date }}
    company {{ 4 reg_no: string(20) }}
  }}
}}
profile app for service "app" {{
{profile}
  insert Customer
  update Customer/{{id}}
  delete Customer/{{id}}
}}
"#
    )
}

fn options() -> dsl::DslOptions {
    dsl::DslOptions { profile: Some("app".into()), ..Default::default() }
}

fn generate(s: &str, lang: Lang) -> String {
    let sc = oliviadb_schema::load(s).unwrap();
    dsl::generate(&sc, lang, &options()).unwrap().into_iter().map(|x| x.1).collect()
}

fn spring(s: &str) -> Vec<String> {
    let opts = dsl::DslOptions { spring: true, ..options() };
    dsl::spring_notes(&oliviadb_schema::load(s).unwrap(), Lang::Java, &opts).unwrap()
}

#[test]
fn a_profile_that_shows_every_case_field_has_one_set_of_case_types() {
    let s = schema("  get    Customer/{id}/**\n  list   Customer limit 100");
    for (lang, new_case) in [(Lang::Java, "CustomerKindNew"), (Lang::Ts, "CustomerKindNew"), (Lang::Python, "PersonNew"), (Lang::Rust, "CustomerKindNew")] {
        assert!(!generate(&s, lang).contains(new_case), "{lang:?}");
    }
    assert!(spring(&s).is_empty(), "{:?}", spring(&s));
    assert!(dsl::case_notes(&oliviadb_schema::load(&s).unwrap(), &options()).unwrap().is_empty());
    let py = generate(&s, Lang::Python);
    assert!(py.contains("    birth: datetime.date\n"), "a case field is not nullable: {py}");
}

#[test]
fn where_the_cases_differ_the_field_is_named() {
    for (profile, field, what) in [
        ("  mask Customer.birth redact\n  get Customer/{id}\n  list Customer limit 100", "birth", "remove its mask"),
        ("  get Customer/{id}\n  list Customer limit 100 fields(name, kind, birth)", "reg_no", "show it in every get and list"),
        ("  get Customer/{id} fields(name, kind, birth)\n  list Customer limit 100 fields(name, kind, birth)", "reg_no", "do not show it"),
    ] {
        let s = schema(profile);
        let notes = dsl::case_notes(&oliviadb_schema::load(&s).unwrap(), &options()).unwrap();
        assert!(notes.iter().any(|n| n.starts_with("Customer: ") && n.contains(&format!("`{field}`")) && n.contains(what)), "{field}: {notes:?}");
        let lines = spring(&s);
        assert!(lines.iter().any(|n| n.contains("read-only") && n.contains(&format!("`{field}`"))), "{lines:?}");
    }
}
