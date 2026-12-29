// SPDX-License-Identifier: Apache-2.0
//! The layout of a declared node type and its codec (`spec/schema.md` 4.1, "Layouts of
//! the schema language"). The expected bytes are written out by hand from the encoding
//! table (UTF-8 padded with spaces, big-endian binary, packed decimal with sign nibble
//! C/D, IEEE 754 big-endian, varint-length tail), not taken from the encoder.

use oliviadb_core::json::Json;
use oliviadb_core::layout::Layout;
use oliviadb_schema::codec::{Codec, layout_json};
use oliviadb_schema::ir::Type;
use std::collections::BTreeMap;

const SCHEMA: &str = r#"
schema shop version 1
aggregate Shop {
  key id: string(8)
  1 name: string(5)
  2 qty: int16
  3 price: decimal(5,2)
  4 opened: date
  5 at: timestamp
  6 open: bool
  7 ratio: float64
  8 kind: enum { small = "S", large = "LG" }
  9 tag: bytes(2)
  10 note: text
  variant on kind {
    small { 11 size: uint8 }
    large { 12 floors: int32 }
  }
}
"#;

fn codec() -> Codec {
    let sc = oliviadb_schema::load(SCHEMA).unwrap();
    Codec::of(&sc.aggregate("Shop").unwrap().root).unwrap()
}

fn fields(j: &str) -> BTreeMap<String, Json> {
    match Json::parse_decimals(j).unwrap() {
        Json::Obj(o) => o,
        _ => unreachable!(),
    }
}

const LARGE: [u8; 42] = [
    0x41, 0x62, 0x20, 0x20, 0x20, // name "Ab" padded to 5
    0xFF, 0xFE, // qty -2
    0x01, 0x25, 0x0C, // price 12.50: digits 01250, sign C
    0x00, 0x00, 0x00, 0x01, // opened: day 1
    0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x42, 0x40, // at: 1 000 000 microseconds
    0x01, // open
    0x3F, 0xE0, 0, 0, 0, 0, 0, 0, // ratio 0.5
    0x4C, 0x47, // kind: stored value "LG"
    0xBE, 0xEF, // tag
    0x00, 0x00, 0x00, 0x03, // variant area: floors 3
    0x02, 0x68, 0x69, // tail: note "hi"
];

#[test]
fn bytes_by_hand() {
    let c = codec();
    let f = fields(
        r#"{"name":"Ab","qty":-2,"price":"12.5","opened":"1970-01-02","at":"1970-01-01T00:00:01Z","open":true,"ratio":0.5,"kind":"large","tag":"beef","note":"hi","floors":3}"#,
    );
    assert_eq!(c.encode(&f).unwrap(), LARGE);
    let d = c.decode(&LARGE).unwrap();
    let shown: Vec<(String, String)> = d.into_iter().map(|(k, v)| (k, v.canonical())).collect();
    let want = [
        ("name", "\"Ab\""),
        ("qty", "-2"),
        ("price", "\"12.50\""),
        ("opened", "\"1970-01-02\""),
        ("at", "\"1970-01-01T00:00:01.000000Z\""),
        ("open", "true"),
        ("ratio", "0.5"),
        ("kind", "\"large\""),
        ("tag", "\"beef\""),
        ("floors", "3"),
        ("note", "\"hi\""),
    ];
    assert_eq!(shown, want.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
    // The other case: size at the start of the variant area, the rest of it zeros.
    let mut small = LARGE;
    small[31] = b'S';
    small[32] = b' ';
    small[35..39].copy_from_slice(&[0x07, 0, 0, 0]);
    let f = fields(
        r#"{"name":"Ab","qty":-2,"price":12.50,"opened":"1970-01-02","at":"1970-01-01T01:00:01+01:00","open":true,"ratio":0.5,"kind":"small","tag":"beef","note":"hi","size":7}"#,
    );
    assert_eq!(c.encode(&f).unwrap(), small);
    assert!(c.decode(&small).unwrap().iter().any(|(k, v)| k == "size" && *v == Json::Int(7)));
}

#[test]
fn refusals() {
    let c = codec();
    let ok = r#""name":"Ab","qty":-2,"price":"12.5","opened":"1970-01-02","at":"1970-01-01T00:00:01Z","open":true,"ratio":0.5,"tag":"beef","note":"hi""#;
    for (extra, why) in [
        (r#","kind":"large","floors":3,"size":1"#, "variant case the discriminator does not select"),
        (r#","kind":"large""#, "floors missing"),
        (r#","kind":"medium""#, "no member"),
        (r#","kind":"large","floors":3,"color":"red""#, "no field color"),
        (r#","kind":"large","floors":2147483648"#, "outside"),
    ] {
        let e = c.encode(&fields(&format!("{{{ok}{extra}}}"))).unwrap_err();
        assert!(e.contains(why), "{extra}: {e}");
    }
    let e = c.encode(&fields(&format!("{{{}{}}}", ok.replace("\"Ab\"", "\"Abcdef\""), r#","kind":"large","floors":3"#))).unwrap_err();
    assert!(e.contains("at most 5"), "{e}");
    // Corrupt data is reported, never shown as some value.
    let mut bad = LARGE;
    bad[9] = 0x21; // sign nibble 1
    assert!(c.decode(&bad).is_err());
    assert!(c.decode(&LARGE[..41]).is_err());
}

#[test]
fn layout_identity() {
    let sc = oliviadb_schema::load(SCHEMA).unwrap();
    let j = layout_json(&sc.aggregate("Shop").unwrap().root).unwrap();
    let (l, _) = Layout::from_json(&j).unwrap();
    assert_eq!(l.length, 39);
    assert_eq!(l.fields.iter().map(|f| (f.name.as_str(), f.offset, f.length)).collect::<Vec<_>>()[..3], [("name", 0, 5), ("qty", 5, 2), ("price", 7, 3)]);
    // The codec of the registered layout reads what the schema's codec wrote.
    let back = Codec::new(&Layout::parse(&l.canonical()).unwrap().0).unwrap();
    assert_eq!(back.id, codec().id);
    assert_eq!(back.decode(&LARGE).unwrap(), codec().decode(&LARGE).unwrap());
}

/// A ref and a text inside a variant go to the tail, in that order (common first, then
/// the cases'); the case's text is there only when its case is selected. Bytes by hand:
/// `k` (char 1) then the tail: ref "M1" (02 4D 31), and for case "T" text "hi" (02 68 69).
#[test]
fn refs_and_text_in_variants() {
    let r = oliviadb_schema::load(
        "schema r version 1\naggregate M { key id: string(2) }\naggregate A {\n key id: string(2)\n 1 m: ref M\n 2 k: enum { t = \"T\", n = \"N\" }\n variant on k {\n  t { 3 note: text }\n  n { 4 num: int8 }\n }\n}",
    )
    .unwrap();
    let c = Codec::of(&r.aggregate("A").unwrap().root).unwrap();
    let t = c.encode(&fields(r#"{"m":"M1","k":"t","note":"hi"}"#)).unwrap();
    assert_eq!(t, [b'T', 0, 0x02, b'M', b'1', 0x02, b'h', b'i']);
    let n = c.encode(&fields(r#"{"m":"M1","k":"n","num":5}"#)).unwrap();
    assert_eq!(n, [b'N', 5, 0x02, b'M', b'1']);
    assert_eq!(c.decode(&t).unwrap().iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["k", "m", "note"]);
    assert!(c.encode(&fields(r#"{"m":"M1","k":"n","num":5,"note":"x"}"#)).unwrap_err().contains("does not select"));
    // Defaults of fields a newer layout adds.
    let old = oliviadb_schema::load("schema r version 1\naggregate A { key id: string(2)\n 1 x: int8 }").unwrap();
    let new =
        oliviadb_schema::load("schema r version 2\naggregate A { key id: string(2)\n 1 x: int8\n 2 d: decimal(5,2)\n 3 at: date\n 4 s: string(3) }").unwrap();
    let (co, cn) = (Codec::of(&old.aggregate("A").unwrap().root).unwrap(), Codec::of(&new.aggregate("A").unwrap().root).unwrap());
    let d: Vec<(String, String)> = cn.defaults_since(&co).into_iter().map(|(k, v)| (k, v.canonical())).collect();
    assert_eq!(d, [("d".to_string(), "\"0.00\"".to_string()), ("at".into(), "\"1970-01-01\"".into()), ("s".into(), "\"\"".into())]);
}

// ---- optional fields (spec/schema.md 3, 4.1) ----

const OPT: &str = "schema o version 1\naggregate A {\n key id: string(2)\n 1 a: int8\n 2 nick: string(4) optional\n 3 note: text optional\n 4 n: int16 optional\n 5 t: text\n}";

fn opt_codec() -> Codec {
    Codec::of(&oliviadb_schema::load(OPT).unwrap().aggregate("A").unwrap().root).unwrap()
}

/// Bytes by hand from the rule of 4.1: fixed fields in number order (a: 1, nick: 4, n: 2),
/// then one presence byte (bits by field number: nick 0, note 1, n 2; LSB first, set = has a
/// value), then the tail (note, t). An absent field has the type's default bytes (spaces for a
/// string, zeros) and an empty tail entry.
#[test]
fn presence_bytes_by_hand() {
    let c = opt_codec();
    let all = c.encode(&fields(r#"{"a":7,"nick":"ab","note":"hi","n":-1,"t":"x"}"#)).unwrap();
    assert_eq!(all, [7, b'a', b'b', 0x20, 0x20, 0xFF, 0xFF, 0b111, 2, b'h', b'i', 1, b'x']);
    let none = c.encode(&fields(r#"{"a":7,"nick":null,"n":null,"t":""}"#)).unwrap();
    assert_eq!(none, [7, 0x20, 0x20, 0x20, 0x20, 0, 0, 0b000, 0, 0]);
    let some = c.encode(&fields(r#"{"a":7,"n":0,"nick":"","t":""}"#)).unwrap();
    // Present but empty is not absent: nick is "" (present), n is 0 (present).
    assert_eq!(some, [7, 0x20, 0x20, 0x20, 0x20, 0, 0, 0b101, 0, 0]);
    let get = |d: &[u8]| c.decode(d).unwrap().into_iter().map(|(k, v)| (k, v.canonical())).collect::<Vec<_>>();
    assert_eq!(get(&none), [("a", "7"), ("nick", "null"), ("n", "null"), ("note", "null"), ("t", "\"\"")].map(|(k, v)| (k.to_string(), v.to_string())));
    assert_eq!(get(&some)[1], ("nick".to_string(), "\"\"".to_string()));
    assert_eq!(get(&some)[2], ("n".to_string(), "0".to_string()));
    assert_eq!(get(&all)[3], ("note".to_string(), "\"hi\"".to_string()));
}

#[test]
fn required_fields_refuse_null_and_the_layout_says_optional() {
    let c = opt_codec();
    let e = c.encode(&fields(r#"{"a":null,"t":""}"#)).unwrap_err();
    assert!(e.contains("A.a") && e.contains("required"), "{e}");
    let e = c.encode(&fields(r#"{"a":1,"t":null}"#)).unwrap_err();
    assert!(e.contains("A.t") && e.contains("required"), "{e}");
    let e = c.encode(&fields(r#"{"a":1}"#)).unwrap_err();
    assert!(e.contains("field t missing"), "{e}");
    let j = layout_json(&oliviadb_schema::load(OPT).unwrap().aggregate("A").unwrap().root).unwrap();
    assert_eq!(j.get("presence").unwrap().canonical(), r#"{"length":1,"offset":7}"#);
    assert_eq!(j.get("length").unwrap().canonical(), "8");
    // A reader of the registered layout JSON decodes the same.
    let back = Codec::new(&Layout::parse(&j.canonical()).unwrap().0).unwrap();
    assert_eq!(back.id, c.id);
    assert!(c.fields().iter().filter(|f| f.optional).map(|f| f.name.as_str()).eq(["nick", "n", "note"]));
}

/// A type without optional fields keeps its layout, byte for byte, so its id does not move
/// (the older registry entries stay valid); one with them has another id.
#[test]
fn layouts_without_optional_fields_are_unchanged() {
    let plain = "schema o version 1\naggregate A {\n key id: string(2)\n 1 a: int8\n 5 t: text\n}";
    let j = layout_json(&oliviadb_schema::load(plain).unwrap().aggregate("A").unwrap().root).unwrap();
    assert!(j.get("presence").is_none());
    assert_eq!(
        j.canonical(),
        r#"{"fields":[{"encoding":"binary-be","length":1,"name":"a","number":1,"offset":0,"type":"int8"}],"length":1,"node_type":"A","tail":[{"encoding":"char(1208)","name":"t","number":5,"type":"text"}],"variants":[]}"#
    );
    let was_required = plain.replace("1 a: int8", "1 a: int8 optional");
    let c2 = Codec::of(&oliviadb_schema::load(&was_required).unwrap().aggregate("A").unwrap().root).unwrap();
    let c1 = Codec::of(&oliviadb_schema::load(plain).unwrap().aggregate("A").unwrap().root).unwrap();
    assert_ne!(c1.id, c2.id);
    // Data written under the older layout reads under the newer schema's current layout as
    // before: no value of it is absent, and the field the newer layout adds is null.
    let d = c1.encode(&fields(r#"{"a":3,"t":"z"}"#)).unwrap();
    assert_eq!(d, [3, 1, b'z']);
    assert!(c1.decode(&d).unwrap().iter().all(|(_, v)| !matches!(v, Json::Null)));
    let more = plain.replace("5 t: text", "5 t: text\n 6 u: string(3) optional");
    let cm = Codec::of(&oliviadb_schema::load(&more).unwrap().aggregate("A").unwrap().root).unwrap();
    assert_eq!(cm.defaults_since(&c1), [("u".to_string(), Json::Null)]);
}

#[test]
fn backfill_values_are_checked_against_the_type() {
    use oliviadb_schema::ir::Type;
    let int = oliviadb_schema::load("schema o version 1\naggregate A { key id: string(2)\n 1 x: int8 }").unwrap();
    let ty = &int.aggregate("A").unwrap().root.fields[0].ty;
    assert!(matches!(ty, Type::Int { .. }));
    assert_eq!(oliviadb_schema::codec::backfill_value(ty, "5").unwrap().canonical(), "5");
    assert!(oliviadb_schema::codec::backfill_value(ty, "300").is_err());
    assert!(oliviadb_schema::codec::backfill_value(ty, "x").is_err());
}

/// A two-byte character at each fixed position of a timestamp's text is an error like any other.
#[test]
fn a_timestamp_outside_ascii_is_refused() {
    for text in [
        "2026-01-0\u{e9}T10:00:00Z",
        "2026-01-01T1\u{e9}:00:00Z",
        "2026-01-01T10:00:0\u{e9}Z",
        "2026-01-01T10:00:00+0\u{e9}:0",
        "2026-01-01T10:00:00+\u{e9}:00",
        "2026-01-01T10:00:00+00:\u{e9}",
    ] {
        assert!(oliviadb_schema::codec::parse_timestamp(text).is_err(), "{text}");
        assert!(oliviadb_schema::codec::parse_timestamp_cmp(text).is_err(), "{text}");
    }
}

/// Each of `texts` with a character of two, three or four bytes put in and put in place of another, at every position.
fn outside_ascii(texts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for text in texts {
        for c in ["\u{e9}", "\u{20ac}", "\u{1d11e}", "\u{661}"] {
            for i in 0..=text.len() {
                out.push(format!("{}{c}{}", &text[..i], &text[i..]));
                if i < text.len() {
                    out.push(format!("{}{c}{}", &text[..i], &text[i + 1..]));
                }
            }
        }
    }
    out
}

/// No parser of a value's text panics on text outside ASCII; those of the fixed forms refuse it.
#[test]
fn value_parsers_refuse_text_outside_ascii() {
    use oliviadb_schema::codec::{key_from_text, parse_date, parse_decimal, parse_timestamp, parse_timestamp_cmp, unhex};
    for text in outside_ascii(&["2026-01-01", "2026-01-01T10:00:00.123456789Z", "2026-01-01T10:00:00+05:30", "-1234.50", "00ff10ab"]) {
        assert!(parse_date(&text).is_err(), "{text}");
        assert!(parse_timestamp(&text).is_err(), "{text}");
        assert!(parse_timestamp_cmp(&text).is_err(), "{text}");
        assert!(parse_decimal(&text, 18, 2).is_err(), "{text}");
        assert!(unhex(&text).is_err(), "{text}");
        oliviadb_schema::ir::duration_ms(&text);
        for ty in [Type::Date, Type::Timestamp, Type::Bytes(4), Type::Bool, Type::Float64] {
            assert!(key_from_text(&ty, &text).is_err(), "{ty:?} {text}");
        }
    }
    for text in outside_ascii(&["30d", "5min"]) {
        oliviadb_schema::ir::duration_ms(&text);
    }
}

/// A sign is not a hexadecimal digit: `+f+f` is not the two bytes `0f 0f`.
#[test]
fn a_sign_is_not_a_hexadecimal_digit() {
    assert!(oliviadb_schema::codec::unhex("+f+f").is_err());
    assert!(oliviadb_schema::codec::key_from_text(&Type::Bytes(2), "+f+f").is_err());
}

/// spec/schema.md 4.5: a version without a value for a required field with a `backfill` reads the
/// backfill, and fields match by number. The defaults of a layout are the ones a client gets.
#[test]
fn a_backfill_is_the_default_of_a_version_older_than_the_field() {
    let of = |body: &str| {
        let sc = oliviadb_schema::load(&format!("schema o version 1\naggregate A {{\n key id: string(2)\n 1 a: int8\n{body}}}")).unwrap();
        Codec::of(&sc.aggregate("A").unwrap().root).unwrap()
    };
    let before = of("");
    let optional = of(" 2 old: decimal(5,2) optional\n 3 s: string(3) optional\n");
    let now = of(" 2 new: decimal(5,2) backfill \"12.5\"\n 3 s: string(3) backfill \"std\"\n 4 plain: int16\n");
    let shown = |older: &Codec| now.defaults_since(older).into_iter().map(|(n, v)| (n, v.canonical())).collect::<Vec<_>>();
    let text = |s: &str| format!("{s:?}");
    assert_eq!(shown(&before), [("new".to_string(), text("12.50")), ("s".to_string(), text("std")), ("plain".to_string(), "0".to_string())]);
    assert_eq!(shown(&optional), [("plain".to_string(), "0".to_string())]);
    // 12.50 packed in three bytes, sign nibble C; text padded with blanks.
    assert_eq!(now.default_bytes(2).unwrap(), [0x01, 0x25, 0x0C]);
    assert_eq!(now.default_bytes(3).unwrap(), b"std");
    // A name of the older layout: the null of `old` is the null of `new`.
    let mut read = vec![("new".to_string(), Json::Null), ("plain".to_string(), Json::Null)];
    now.backfill_fields(&mut read);
    assert_eq!((read[0].1.canonical(), &read[1].1), (text("12.50"), &Json::Null));
    assert!(now.backfills_over(&optional) && !now.backfills_over(&before));
    // What an index over the field was built from can lack the value in both cases.
    for older in [&before, &optional] {
        assert_eq!(now.backfill_read(&[&now, older], "new").map(|(n, _)| n), Some(2));
    }
    assert!(now.backfill_read(&[&now], "new").is_none() && now.backfill_read(&[&before], "plain").is_none());
    // Required with the type's default in between, optional now: 0 then, no value now.
    let cleared = of(" 4 plain: int16 optional\n");
    assert_eq!(cleared.backfill_read(&[&before, &now, &cleared], "plain"), Some((4, &Json::Null)));
    assert!(cleared.backfill_read(&[&before, &cleared], "plain").is_none() && cleared.backfill_read(&[&now, &cleared], "plain").is_none());
}
