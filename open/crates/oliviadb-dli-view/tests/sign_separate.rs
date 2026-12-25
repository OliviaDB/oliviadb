// SPDX-License-Identifier: Apache-2.0
//! `SIGN ... SEPARATE` numbers are numbers (OliviaDB/oliviadb#965).
//!
//! The ASCII bytes are what GnuCOBOL 3.2 (`cobc -std=ibm`) stores for the values below: the digits
//! and, before or after them, the character `+` or `-`. The EBCDIC bytes follow the Enterprise
//! COBOL Language Reference, "SIGN clause" (with SEPARATE CHARACTER the signs are the characters
//! `+` and `-`: `X'4E'` and `X'60'`).

use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli_view::layout::{decode, encode};
use oliviadb_dli_view::mapping::{CopySource, Mapping, seg_layout};

const DBD: &str = "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)
         DATASET DD1=DD
         SEGM  NAME=S,PARENT=0,BYTES=20
         FIELD NAME=(K,SEQ,U),START=1,BYTES=2,TYPE=C
         DBDGEN
         FINISH
         END
";

const COPY: &str = "       05  K  PIC X(2).
       05  T  PIC S9(3)V99 SIGN TRAILING SEPARATE.
       05  L  PIC S9(3)V99 SIGN LEADING SEPARATE.
       05  G  SIGN IS LEADING SEPARATE CHARACTER.
           10  G1 PIC S9(5).
";

fn mapping() -> Mapping {
    let d = std::env::temp_dir().join(format!("olv-sign-sep-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("S.cpy"), COPY).unwrap();
    let dbd = Dbd::parse(DBD).unwrap();
    let m = Mapping::build(&[dbd], &[], &CopySource { dirs: vec![d.clone()], ..Default::default() }).unwrap();
    let _ = std::fs::remove_dir_all(d);
    m
}

fn bytes(hex: &str) -> Vec<u8> {
    hex.split(' ').map(|x| u8::from_str_radix(x, 16).unwrap()).collect()
}

/// (field, value, bytes), read and written.
fn check(m: &Mapping, rt: Runtime, cases: &[(&str, &str, &str)]) {
    let lay = seg_layout(m.segment("D", "S").unwrap());
    for (name, value, hex) in cases {
        let f = lay.field(name).unwrap();
        assert_eq!(decode(f, &bytes(hex), rt), *value, "{name} {hex} {rt:?}: read");
        assert_eq!(encode(f, value, rt), Some(bytes(hex)), "{name} {value} {rt:?}: write");
    }
}

#[test]
fn ascii_is_gnucobols_bytes() {
    let m = mapping();
    for rt in [Runtime::ASCII_BE, Runtime::ASCII_LE] {
        check(
            &m,
            rt,
            &[
                ("T", "-123.45", "31 32 33 34 35 2D"),
                ("L", "-123.45", "2D 31 32 33 34 35"),
                ("T", "7.50", "30 30 37 35 30 2B"),
                ("L", "7.50", "2B 30 30 37 35 30"),
                ("T", "0.00", "30 30 30 30 30 2B"),
                ("G1", "-7", "2D 30 30 30 30 37"),
            ],
        );
    }
}

#[test]
fn ebcdic_has_the_characters_plus_and_minus() {
    let m = mapping();
    check(&m, Runtime::EBCDIC, &[("T", "-123.45", "F1 F2 F3 F4 F5 60"), ("L", "123.45", "4E F1 F2 F3 F4 F5"), ("G1", "-7", "60 F0 F0 F0 F0 F7")]);
}

#[test]
fn what_is_not_such_a_number_is_neither_read_nor_written_as_one() {
    let m = mapping();
    let lay = seg_layout(m.segment("D", "S").unwrap());
    let t = lay.field("T").unwrap();
    // No sign character, an overpunched sign, a blank among the digits.
    for hex in ["31 32 33 34 35 20", "31 32 33 34 75 2B", "20 32 33 34 35 2B"] {
        assert_eq!(decode(t, &bytes(hex), Runtime::ASCII_BE), format!("x:{}", hex.replace(' ', "")), "{hex}");
    }
    for value in ["1234.00", "0.001", "12x", "+1"] {
        assert_eq!(encode(t, value, Runtime::ASCII_BE), None, "{value}");
    }
}

#[test]
fn the_mapping_document_says_so_and_an_older_one_reads_as_before() {
    let m = mapping();
    assert!(m.warnings.iter().all(|w| !w.contains("SEPARATE")), "{:?}", m.warnings);
    let j = m.to_json();
    let field = |n: &str| j["databases"][0]["segments"][0]["fields"].as_array().unwrap().iter().find(|f| f["name"] == n).unwrap().clone();
    for (n, leading) in [("T", false), ("L", true), ("G1", true)] {
        assert_eq!(field(n)["encoding"], "zoned", "{n}");
        assert_eq!(field(n)["sign_separate"], true, "{n}");
        assert_eq!(field(n).get("sign_leading").is_some(), leading, "{n}");
    }
    assert_eq!(Mapping::from_json(&j.to_string()).unwrap(), m);
    // A mapping made before has the field as characters.
    let mut old = j.clone();
    for f in old["databases"][0]["segments"][0]["fields"].as_array_mut().unwrap() {
        if f["name"] == "T" {
            let o = f.as_object_mut().unwrap();
            for k in ["sign_separate", "scale", "signed"] {
                o.remove(k);
            }
            o.insert("encoding".into(), "char".into());
        }
    }
    let old = Mapping::from_json(&old.to_string()).unwrap();
    check(&old, Runtime::ASCII_BE, &[("T", "12345-", "31 32 33 34 35 2D")]);
}
