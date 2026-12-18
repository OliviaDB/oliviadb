// SPDX-License-Identifier: Apache-2.0
//! `placement` on a `ref` field of a child type (OliviaDB/oliviadb#243, docs/multiple-hierarchies.md): the child
//! places the referenced record in this hierarchy, and the schema adds the reverse index that finds every place.
//! The expected index is the one docs/multiple-hierarchies.md wrote by hand before the keyword existed.

use oliviadb_schema::fmt::format;
use oliviadb_schema::load;

const HIER: &str = r#"schema hier version 1
aggregate Person {
  key id: string(8)
  1 name: string(40)
}
aggregate Family {
  key id: string(8)
  1 surname: string(40)
  child Child [birth_order: int32] unique {
    1 person: ref Person on delete restrict placement
  }
}
aggregate Company {
  key id: string(8)
  child Report [seq: int32] unique {
    1 person: ref Person on delete cascade placement
    2 role: string(20)
  }
}
"#;

#[test]
fn a_placement_adds_the_reverse_index_of_its_field() {
    let s = load(HIER).unwrap();
    let names: Vec<&str> = s.indexes.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["Family_Child_person", "Company_Report_person"]);
    let i = s.index("Family_Child_person").unwrap();
    assert_eq!((i.on.as_str(), i.parts.len(), i.parts[0].field.as_str(), i.unique, i.asynchronous), ("Family/Child", 1, "person", false, false));
}

#[test]
fn the_formatted_schema_spells_the_index_out_and_reads_back_the_same() {
    let s = load(HIER).unwrap();
    let text = format(&s);
    assert!(text.contains("index Family_Child_person on Family/Child(person)"), "{text}");
    assert_eq!(format(&load(&text).unwrap()), text);
}

#[test]
fn a_placement_that_cannot_work_is_refused() {
    let bad = |from: &str, to: &str| load(&HIER.replace(from, to)).unwrap_err().iter().map(|d| d.msg.clone()).collect::<Vec<_>>().join("\n");
    // Not a ref.
    assert!(bad("1 person: ref Person on delete restrict placement", "1 person: string(8) placement").contains("`placement` goes on a `ref` field"));
    // On an aggregate's own field: nothing is placed.
    assert!(bad("1 surname: string(40)", "1 surname: ref Person placement").contains("`placement` goes on a `ref` field of a child type"));
    // The same index written by hand too.
    let both = format!("{HIER}index Family_Child_person on Family/Child(person)\n");
    assert!(load(&both).unwrap_err().iter().any(|d| d.msg.contains("declared by hand too")));
    // A target that is not an aggregate is the ordinary ref check.
    assert!(!bad("ref Person on delete cascade placement", "ref Nobody on delete cascade placement").is_empty());
}
