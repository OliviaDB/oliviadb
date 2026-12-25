// SPDX-License-Identifier: Apache-2.0
//! `condition NAME: [after] EXPRESSION` (OliviaDB/oliviadb#321, spec/schema.md 4.21): the text and
//! canonical forms, the declarations refused, and what `schema plan` says.

use oliviadb_schema::{canon, fmt, load, plan};

const SRC: &str = "schema s version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
  2 overdraft: decimal(9,2) optional
  3 status: enum { open = \"O\", closed = \"C\" }
  CONDITIONS
}
";

fn sc(lines: &str) -> Result<oliviadb_schema::ir::Schema, Vec<String>> {
    load(&SRC.replace("CONDITIONS", lines)).map_err(|e| e.iter().map(|d| d.to_string()).collect())
}

const BOTH: &str = "condition open: status = open\n  condition funds: after balance >= -coalesce(overdraft, 0)";

#[test]
fn declared_conditions_keep_their_phase_in_the_text_and_canonical_forms() {
    let s = sc(BOTH).unwrap();
    let c = &s.aggregates[0].root.conditions;
    assert_eq!((c[0].name.as_str(), c[0].after), ("open", false));
    assert_eq!((c[1].name.as_str(), c[1].after), ("funds", true));
    let text = fmt::format(&s);
    assert!(text.contains("condition open: status = open"), "{text}");
    assert!(text.contains("condition funds: after balance >= "), "{text}");
    assert_eq!(load(&text).unwrap().aggregates[0].root.conditions, s.aggregates[0].root.conditions);
    let json = canon::canonical(&s);
    assert!(json.contains("\"conditions\""), "{json}");
    assert_eq!(canon::parse_json(&json).unwrap().aggregates[0].root.conditions, s.aggregates[0].root.conditions);
}

#[test]
fn a_condition_is_checked_like_a_rule() {
    for (lines, what) in [
        ("condition a: missing = 1", "missing"),
        ("condition a: balance", "true or false"),
        ("condition a: status = open\n  condition a: balance > 0", "twice"),
    ] {
        let e = sc(lines).unwrap_err().join("; ");
        assert!(e.contains(what), "{lines}: {e}");
    }
}

#[test]
fn removing_a_condition_is_breaking() {
    let old = sc(BOTH).unwrap();
    let report = |lines: &str| {
        let new = load(&SRC.replace("version 1", "version 2").replace("CONDITIONS", lines)).unwrap();
        format!("{:?}", plan::plan(&old, &new))
    };
    assert!(report("condition open: status = open").contains("condition funds removed"));
    assert!(plan::plan(&old, &load(&SRC.replace("version 1", "version 2").replace("CONDITIONS", "condition open: status = open")).unwrap()).breaking());
    let added = load(&SRC.replace("version 1", "version 2").replace("CONDITIONS", &format!("{BOTH}\n  condition big: balance > 100"))).unwrap();
    assert!(!plan::plan(&old, &added).breaking());
}
