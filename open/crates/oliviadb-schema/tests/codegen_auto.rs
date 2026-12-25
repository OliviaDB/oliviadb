// SPDX-License-Identifier: Apache-2.0
//! Typed code for `auto per_parent` and `auto commit_time` (OliviaDB/oliviadb#560): the new-node
//! types leave out what the server writes. The rule is spec/schema.md 4.11 (the server assigns
//! the last key part and the time of the commit; the client giving either is 422); the expected
//! members are worked out from the schema below by hand.

use oliviadb_schema::codegen::Lang;
use oliviadb_schema::codegen::dsl::{DslOptions, generate};

const SRC: &str = r#"
schema bank version 1
aggregate Account {
  key number: string(12)
  1 balance: decimal(18,2)
  child Posting [seq: int64 auto per_parent] unique {
    1 posted: timestamp auto commit_time
    2 amount: decimal(18,2)
  }
}
profile app for service "app" {
  get Account/{number}/**
  insert Account
  insert Account/{number}/Posting
}
"#;

fn emit(lang: Lang, api: u8) -> String {
    let sc = oliviadb_schema::load(SRC).unwrap();
    let o = DslOptions { profile: Some("app".into()), api, ..Default::default() };
    generate(&sc, lang, &o).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n")
}

/// The text between `start` and the next `end` after it.
fn between<'a>(s: &'a str, start: &str, end: &str) -> &'a str {
    let a = s.find(start).unwrap_or_else(|| panic!("{start:?} not in\n{s}"));
    let rest = &s[a..];
    &rest[..rest.find(end).unwrap_or(rest.len())]
}

#[test]
fn the_new_node_has_neither_the_assigned_key_part_nor_the_commit_time() {
    let py = emit(Lang::Python, 1);
    let posting = &py[py.find("class Posting").unwrap()..];
    let new = between(posting, "class New:", "\n\n\n");
    assert!(new.contains("amount"), "{new}");
    assert!(!new.contains("seq") && !new.contains("posted"), "{new}");
    assert!(py.contains("auto_key=True"));

    let rs = emit(Lang::Rust, 1);
    let new = between(&rs, "pub struct NewPosting {", "}");
    assert!(new.contains("amount") && !new.contains("seq") && !new.contains("posted"), "{new}");
    assert!(rs.contains("\"+\".to_string()"), "the level ends with +");

    let ts = emit(Lang::Ts, 1);
    let new = between(&ts, "export interface NewPosting {", "}");
    assert!(new.contains("amount") && !new.contains("seq") && !new.contains("posted"), "{new}");
    assert!(ts.contains("autoKey: true"));

    let java = emit(Lang::Java, 1);
    let posting = &java[java.find("public record Posting(").unwrap()..];
    let new = between(posting, "public record New(", ")");
    assert!(new.contains("amount") && !new.contains("seq") && !new.contains("posted"), "{new}");
    assert!(java.contains(".autoKey()"));
}

#[test]
fn a_v2_draft_has_no_commit_time() {
    for (lang, draft, end) in [
        (Lang::Python, "class PostingDraft", "def to_fields"),
        (Lang::Rust, "pub struct PostingDraft", "impl PostingDraft"),
        (Lang::Ts, "export interface PostingDraft", "export const PostingDraft"),
        (Lang::Java, "record PostingDraft", "{"),
    ] {
        let s = emit(lang, 2);
        let d = between(&s, draft, end);
        assert!(d.contains("amount") && !d.contains("posted"), "{lang:?}: {d}");
    }
}
