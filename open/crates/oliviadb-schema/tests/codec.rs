// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The layout of a declared node type and its codec (`spec/schema.md` 4.1, "Layouts of
//! the schema language"). The expected bytes are written out by hand from the encoding
//! table (UTF-8 padded with spaces, big-endian binary, packed decimal with sign nibble
//! C/D, IEEE 754 big-endian, varint-length tail), not taken from the encoder.

use oliviadb_core::json::Json;
use oliviadb_core::layout::Layout;
use oliviadb_schema::codec::{Codec, layout_json};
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
