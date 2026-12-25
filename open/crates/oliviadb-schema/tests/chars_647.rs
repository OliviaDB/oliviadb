// SPDX-License-Identifier: Apache-2.0
//! `string(n chars)` (OliviaDB/oliviadb#647, spec/schema.md 4.17).
//!
//! Expected values come from outside: PostgreSQL's `varchar(n)` ("up to n characters (not
//! bytes)", https://www.postgresql.org/docs/16/datatype-character.html), JSON Schema
//! Validation 6.3.1 (`maxLength` counts the characters of RFC 8259, i.e. code points) and RFC
//! 3629 (a scalar value is 1 to 4 bytes of UTF-8).

use oliviadb_core::json::Json;
use std::collections::BTreeMap;

const SRC: &str = r#"schema s version 1
aggregate Customer {
  key id: string(8 chars)
  1 name: string(4 chars)
  2 code: string(4)
}
"#;

fn codec(src: &str) -> oliviadb_schema::codec::Codec {
    let sc = oliviadb_schema::load(src).unwrap();
    oliviadb_schema::codec::Codec::of(&sc.aggregates[0].root).unwrap()
}

fn fields(name: &str, code: &str) -> BTreeMap<String, Json> {
    BTreeMap::from([("name".to_string(), Json::Str(name.into())), ("code".to_string(), Json::Str(code.into()))])
}

#[test]
fn the_declaration_reads_formats_and_round_trips() {
    let sc = oliviadb_schema::load(SRC).unwrap();
    let text = oliviadb_schema::fmt::format(&sc);
    assert!(text.contains("key id: string(8 chars)") && text.contains("1 name: string(4 chars)") && text.contains("2 code: string(4)"), "{text}");
    assert_eq!(oliviadb_schema::load(&text).unwrap().aggregates, sc.aggregates);
    let json = oliviadb_schema::canon::canonical(&sc);
    assert!(json.contains("string(4 chars)"), "{json}");
    assert_eq!(oliviadb_schema::canon::parse_json(&json).unwrap().aggregates, sc.aggregates);
    // The unit is part of the type: the two are different types.
    let bytes = SRC.replace("name: string(4 chars)", "name: string(4)");
    assert_ne!(oliviadb_schema::load(&bytes).unwrap().aggregates, sc.aggregates);
    // With a collation.
    assert!(oliviadb_schema::load(&SRC.replace("string(4 chars)", "string(4 chars, binary)")).is_ok());
}

#[test]
fn the_limit_counts_scalar_values_not_bytes() {
    let c = codec(SRC);
    // 4 x U+00E9 is 8 bytes and 4 characters: fits string(4 chars), not string(4).
    let e4 = "\u{e9}\u{e9}\u{e9}\u{e9}";
    let data = c.encode(&fields(e4, "ab")).unwrap();
    let back = c.decode(&data).unwrap();
    assert!(back.contains(&("name".to_string(), Json::Str(e4.into()))), "{back:?}");
    assert!(c.encode(&fields("ab", e4)).is_err(), "string(4) is 4 bytes");
    // 4 x U+1F600 is 4 characters and 16 bytes (RFC 3629: 4 bytes each): fits.
    let smile = "\u{1F600}".repeat(4);
    let data = c.encode(&fields(&smile, "")).unwrap();
    assert!(c.decode(&data).unwrap().contains(&("name".to_string(), Json::Str(smile.clone()))));
    // 5 characters are refused, and the message says characters.
    let e = c.encode(&fields("\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}", "")).unwrap_err();
    assert!(e.contains("5 characters") && e.contains("at most 4"), "{e}");
    // A grapheme cluster of two scalar values (e + U+0301, UAX #29) counts as two.
    assert!(c.encode(&fields("e\u{301}e\u{301}e\u{301}", "")).is_err());
    assert!(c.encode(&fields("e\u{301}e\u{301}", "")).is_ok());
}

#[test]
fn the_layout_is_fixed_width_at_four_bytes_a_character() {
    let l = oliviadb_schema::codec::layout_json(&oliviadb_schema::load(SRC).unwrap().aggregates[0].root).unwrap().canonical();
    assert!(l.contains("\"length\":16") && l.contains("\"length\":4"), "{l}");
}

#[test]
fn string_to_chars_is_a_widening_and_chars_to_bytes_is_not() {
    let plan = |a: &str, b: &str| {
        oliviadb_schema::plan::plan(&oliviadb_schema::load(a).unwrap(), &oliviadb_schema::load(&b.replace("version 1", "version 2")).unwrap())
    };
    let base = "schema s version 1\naggregate C {\n  key id: string(8)\n  1 name: string(20)\n}\n";
    let p = plan(base, &base.replace("name: string(20)", "name: string(20 chars)"));
    assert!(!p.breaking(), "{}", p.to_text());
    let p = plan(base, &base.replace("name: string(20)", "name: string(30 chars)"));
    assert!(!p.breaking(), "{}", p.to_text());
    let p = plan(base, &base.replace("name: string(20)", "name: string(10 chars)"));
    assert!(p.breaking(), "{}", p.to_text());
    let chars = base.replace("name: string(20)", "name: string(20 chars)");
    let p = plan(&chars, base);
    assert!(p.breaking(), "{}", p.to_text());
}
