// SPDX-License-Identifier: Apache-2.0
//! Views (OliviaDB/oliviadb#454, spec/schema.md 4.19).
//!
//! Expected values: the issue's example and its "Done when" list; a view is a named query that
//! is not writable (PostgreSQL 16, CREATE VIEW).

const BEFORE: &str = r#"schema plant version 1
aggregate Project {
  key pno: string(8)
  child Commit [part: string(8)] unique { 1 qty: int32 2 note: string(10) }
}
view commitment {
  from Project/Commit
  part_no = part, project_no = ../pno, qty = qty
}
"#;

fn problems(src: &str) -> String {
    match oliviadb_schema::load(src) {
        Ok(_) => String::new(),
        Err(e) => e.iter().map(|d| d.msg.clone()).collect::<Vec<_>>().join("\n"),
    }
}

#[test]
fn a_view_is_read_formatted_and_round_tripped() {
    assert_eq!(problems(BEFORE), "");
    let sc = oliviadb_schema::load(BEFORE).unwrap();
    let text = oliviadb_schema::fmt::format(&sc);
    assert!(text.contains("view commitment {") && text.contains("project_no = ../pno"), "{text}");
    assert_eq!(oliviadb_schema::load(&text).unwrap(), sc);
    let json = oliviadb_schema::canon::canonical(&sc);
    assert!(json.contains("\"views\""), "{json}");
    assert_eq!(oliviadb_schema::load(&json).unwrap(), sc);
}

#[test]
fn a_view_that_names_nothing_is_refused() {
    for (from, to, want) in [
        ("from Project/Commit", "from Project/Nope", "no child type Nope"),
        ("part_no = part", "part_no = nope", "no field or key part nope"),
        ("project_no = ../pno", "project_no = ../nope", "only the key parts"),
        ("project_no = ../pno", "project_no = ../../pno", "leads above"),
        ("qty = qty", "qty = qty, qty = note", "declared twice"),
        ("view commitment", "view Commit", "is also the name of a type"),
    ] {
        let got = problems(&BEFORE.replace(from, to));
        assert!(got.contains(want), "{to}: {got:?}");
    }
}

#[test]
fn a_plan_refuses_to_lose_a_view_or_a_column() {
    let plan =
        |b: String| oliviadb_schema::plan::plan(&oliviadb_schema::load(BEFORE).unwrap(), &oliviadb_schema::load(&b.replace("version 1", "version 2")).unwrap());
    let view = "view commitment {\n  from Project/Commit\n  part_no = part, project_no = ../pno, qty = qty\n}\n";
    let p = plan(BEFORE.replace(view, ""));
    assert!(p.breaking() && p.to_text().contains("view commitment"), "{}", p.to_text());
    let p = plan(BEFORE.replace(", qty = qty", ""));
    assert!(p.breaking(), "{}", p.to_text());
    let p = plan(BEFORE.replace("qty = qty", "qty = note"));
    assert!(p.breaking(), "{}", p.to_text());
    // The same columns over another body: the programs keep their query.
    let p = plan(
        BEFORE
            .replace(
                "child Commit [part: string(8)] unique { 1 qty: int32 2 note: string(10) }",
                "child Commit [part: string(8)] unique { 1 qty: int32 2 note: string(10) 3 other: int32 }",
            )
            .replace("qty = qty", "qty = other"),
    );
    assert!(!p.breaking(), "{}", p.to_text());
}
