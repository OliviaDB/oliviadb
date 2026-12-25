// SPDX-License-Identifier: Apache-2.0
//! SIGN LEADING without SEPARATE (OliviaDB/oliviadb#893) and the byte order of COMP-5 (#894).
//!
//! The ASCII bytes are what GnuCOBOL 3.2 (`cobc -std=ibm`, little-endian host) stores for the
//! values below. The EBCDIC bytes follow the Enterprise COBOL Language Reference: "SIGN clause"
//! (without SEPARATE the sign is associated with the LEADING digit position, so the zone of the
//! first byte holds C or D) and "USAGE clause", COMPUTATIONAL-5 (native binary: big-endian on the
//! platform the EBCDIC runtimes describe).

use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli_view::layout::{decode, encode};
use oliviadb_dli_view::mapping::{CopySource, Mapping, seg_layout};

const DBD: &str = "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)
         DATASET DD1=DD
         SEGM  NAME=S,PARENT=0,BYTES=33
         FIELD NAME=(K,SEQ,U),START=1,BYTES=2,TYPE=C
         DBDGEN
         FINISH
         END
";

const COPY: &str = "       05  K  PIC X(2).
       05  A  PIC S9(5) SIGN IS LEADING.
       05  B  PIC S9(3)V99 SIGN LEADING.
       05  C  SIGN IS LEADING.
           10  C1 PIC S9(3).
       05  D  PIC S9(4) COMP-5.
       05  E  PIC S9(9) COMP-5.
       05  F  PIC 9(4) COMP-5.
       05  G  PIC S9(18) COMP-5.
       05  H  PIC S9(4) COMP.
";

fn mapping(tag: &str) -> Mapping {
    let d = std::env::temp_dir().join(format!("olv-sign-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("S.cpy"), COPY).unwrap();
    let dbd = Dbd::parse(DBD).unwrap();
    let m = Mapping::build(&[dbd], &[], &CopySource { dirs: vec![d.clone()], ..Default::default() }).unwrap();
    let _ = std::fs::remove_dir_all(d);
    m
}

/// (field, value, bytes)
fn check(m: &Mapping, rt: Runtime, cases: &[(&str, &str, &str)]) {
    let lay = seg_layout(m.segment("D", "S").unwrap());
    for (name, value, hex) in cases {
        let f = lay.field(name).unwrap();
        let bytes: Vec<u8> = hex.split(' ').map(|x| u8::from_str_radix(x, 16).unwrap()).collect();
        assert_eq!(decode(f, &bytes, rt), *value, "{name} {hex} {rt:?}: read");
        assert_eq!(encode(f, value, rt), Some(bytes), "{name} {value} {rt:?}: write");
    }
}

const ASCII: &[(&str, &str, &str)] = &[
    ("A", "-123", "70 30 31 32 33"),
    ("A", "123", "30 30 31 32 33"),
    ("B", "-12.50", "70 31 32 35 30"),
    ("B", "0.00", "30 30 30 30 30"),
    ("C1", "-7", "70 30 37"),
    ("D", "120", "78 00"),
    ("E", "-2", "FE FF FF FF"),
    ("F", "513", "01 02"),
    ("G", "-5", "FB FF FF FF FF FF FF FF"),
];

#[test]
fn ascii_is_gnucobols_bytes() {
    let m = mapping("ascii");
    check(&m, Runtime::ASCII_BE, ASCII);
    check(&m, Runtime::ASCII_LE, ASCII);
    // COMP stays in the order the runtime names.
    check(&m, Runtime::ASCII_BE, &[("H", "120", "00 78")]);
    check(&m, Runtime::ASCII_LE, &[("H", "120", "78 00")]);
}

#[test]
fn ebcdic_has_the_sign_in_the_first_byte_and_comp_5_big_endian() {
    let m = mapping("ebcdic");
    check(
        &m,
        Runtime::EBCDIC,
        &[("A", "-123", "D0 F0 F1 F2 F3"), ("A", "123", "C0 F0 F1 F2 F3"), ("D", "120", "00 78"), ("E", "-2", "FF FF FF FE"), ("H", "120", "00 78")],
    );
}

#[test]
fn the_mapping_document_carries_the_flags_and_reads_without_them() {
    let m = mapping("json");
    let j = m.to_json();
    let field = |n: &str| j["databases"][0]["segments"][0]["fields"].as_array().unwrap().iter().find(|f| f["name"] == n).unwrap().clone();
    assert_eq!(field("A")["sign_leading"], true);
    assert_eq!(field("C1")["sign_leading"], true);
    assert_eq!(field("D")["native"], true);
    assert!(field("H").get("native").is_none());
    assert_eq!(Mapping::from_json(&j.to_string()).unwrap(), m);
    // A mapping made before the flags reads as before: a trailing sign, big-endian COMP-5.
    let mut old = j.clone();
    for f in old["databases"][0]["segments"][0]["fields"].as_array_mut().unwrap() {
        let o = f.as_object_mut().unwrap();
        o.remove("sign_leading");
        o.remove("native");
    }
    let old = Mapping::from_json(&old.to_string()).unwrap();
    check(&old, Runtime::ASCII_BE, &[("A", "-123", "30 30 31 32 73"), ("D", "120", "00 78")]);
}
