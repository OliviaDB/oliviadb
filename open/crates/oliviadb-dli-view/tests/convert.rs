// SPDX-License-Identifier: Apache-2.0
//! Conversion of unload files between character sets: what becomes text and what keeps its
//! bytes follows the FIELD statement, never the value.
//!
//! Expected bytes are written from code page 037 as published (IBM CCSID 37; checked against
//! Python's `cp037` codec): `A` = X'C1', `B` = X'C2', `a` = X'81', `c` = X'83', `f` = X'86',
//! `é` = X'51', `ÿ` = X'DF', the control characters are X'00' to X'3F' and X'FF'. ASCII text is
//! ISO-8859-1 (docs/mainframe/target.md). Overlapping FIELD statements: IMS 13 System
//! Utilities, SC19-3662-04, DBD generation, FIELD statement, START= (PDF p.134).

use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli_view::unload::{HighValues, Written, ndjson_to_unload, ndjson_to_unload_with, unload_to_ndjson};

/// A database of one root segment with the FIELD statements given.
fn dbd(bytes: usize, fields: &[&str]) -> Dbd {
    let mut s = format!("         DBD   NAME=K,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ROOT,PARENT=0,BYTES={bytes}\n");
    for f in fields {
        s.push_str(&format!("         FIELD {f}\n"));
    }
    s.push_str("         DBDGEN\n         FINISH\n         END\n");
    Dbd::parse(&s).unwrap()
}

fn unload(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"HDBUNL01\x00\x01K".to_vec();
    for d in segments {
        out.extend_from_slice(b"\x01\x04ROOT");
        out.extend_from_slice(&(d.len() as u32).to_be_bytes());
        out.extend_from_slice(d);
    }
    out.push(0);
    out
}

fn ndjson(d: &Dbd, file: &[u8], rt: Runtime) -> String {
    let mut out = vec![];
    unload_to_ndjson(d, rt, file, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// What `bulk convert` does, both steps.
fn convert(d: &Dbd, file: &[u8], from: Runtime, to: Runtime) -> Result<Vec<u8>, String> {
    let text = ndjson(d, file, from);
    let mut out = vec![];
    ndjson_to_unload(d, to, text.as_bytes(), &mut out, false)?;
    Ok(out)
}

const E: Runtime = Runtime::EBCDIC;
const A: Runtime = Runtime::ASCII_BE;

fn exact(d: &Dbd, ebcdic: &[u8], ascii: &[u8]) {
    let there = convert(d, &unload(&[ebcdic.to_vec()]), E, A).unwrap();
    assert_eq!(there, unload(&[ascii.to_vec()]), "ebcdic to ascii of {ebcdic:02X?}");
    assert_eq!(convert(d, &there, A, E).unwrap(), unload(&[ebcdic.to_vec()]), "and back");
}

#[test]
fn a_packed_field_inside_a_character_key_keeps_its_bytes() {
    let d = dbd(5, &["NAME=(KEY,SEQ,U),BYTES=5,START=1,TYPE=C", "NAME=AMT,BYTES=3,START=3,TYPE=P"]);
    // Bytes that look like characters (40 50 5C is +40505) and bytes that do not (12 34 5C).
    exact(&d, &[0xC1, 0xC2, 0x40, 0x50, 0x5C], &[0x41, 0x42, 0x40, 0x50, 0x5C]);
    exact(&d, &[0xC1, 0xC2, 0x12, 0x34, 0x5C], &[0x41, 0x42, 0x12, 0x34, 0x5C]);
    // A packed value whose sign is F stays as it is.
    exact(&d, &[0xC1, 0xC2, 0x12, 0x34, 0x5F], &[0x41, 0x42, 0x12, 0x34, 0x5F]);
}

#[test]
fn a_full_field_with_a_national_letter_is_recoded() {
    let d = dbd(6, &["NAME=(KEY,SEQ,U),BYTES=2,START=1,TYPE=C", "NAME=NAME,BYTES=4,START=3,TYPE=C"]);
    exact(&d, &[0xC1, 0xC2, 0x83, 0x81, 0x86, 0x51], &[0x41, 0x42, 0x63, 0x61, 0x66, 0xE9]);
}

#[test]
fn every_byte_of_a_character_field() {
    let d = dbd(3, &["NAME=(KEY,SEQ,U),BYTES=2,START=1,TYPE=C", "NAME=V,BYTES=1,START=3,TYPE=C"]);
    let mut ascii_seen = vec![];
    for b in 0..=255u8 {
        let seg = vec![0xC1, 0xC2, b];
        let got = convert(&d, &unload(std::slice::from_ref(&seg)), E, A);
        if (0x01..=0x3F).contains(&b) || b == 0xFF {
            let why = got.expect_err("a control character was converted");
            assert!(why.contains("ROOT.V"), "{b:02X}: {why}");
        } else {
            let there = got.unwrap_or_else(|e| panic!("{b:02X}: {e}"));
            ascii_seen.push(there[there.len() - 2]);
            if b == 0xDF {
                // The letter U+00FF alone is X'FF' in ISO-8859-1: on the way back that is
                // HIGH-VALUES, which would not be this letter any more.
                assert!(convert(&d, &there, A, E).unwrap_err().contains("HIGH-VALUES"));
            } else {
                assert_eq!(convert(&d, &there, A, E).unwrap(), unload(&[seg]), "{b:02X}");
            }
        }
        // The same runtime keeps every byte.
        let same = unload(&[vec![0xC1, 0xC2, b]]);
        assert_eq!(convert(&d, &same, E, E).unwrap(), same, "{b:02X}");
    }
    // LOW-VALUES stays X'00', and no two bytes become one.
    assert_eq!(ascii_seen[0], 0);
    let n = ascii_seen.len();
    ascii_seen.sort();
    ascii_seen.dedup();
    assert_eq!(ascii_seen.len(), n);
}

#[test]
fn every_byte_of_the_other_field_types() {
    let d = dbd(
        13,
        &[
            "NAME=(KEY,SEQ,U),BYTES=2,START=1,TYPE=C",
            "NAME=X,BYTES=1,START=3,TYPE=X",
            "NAME=P,BYTES=2,START=4,TYPE=P",
            "NAME=H,BYTES=2,START=6,TYPE=H",
            "NAME=F,BYTES=4,START=8,TYPE=F",
            "NAME=OTHER,BYTES=2,START=12,TYPE=Z",
        ],
    );
    let segs: Vec<Vec<u8>> = (0..=255u8).map(|b| [&[0xC1, 0xC2][..], &[b, b, b.wrapping_add(7), b, b, b, b, b, b, b, b]].concat()).collect();
    let ascii: Vec<Vec<u8>> = segs.iter().map(|s| [&[0x41, 0x42][..], &s[2..]].concat()).collect();
    let there = convert(&d, &unload(&segs), E, A).unwrap();
    assert_eq!(there, unload(&ascii));
    assert_eq!(convert(&d, &there, A, E).unwrap(), unload(&segs));
}

#[test]
fn a_character_field_with_undeclared_bytes_is_refused() {
    let d = dbd(5, &["NAME=(KEY,SEQ,U),BYTES=5,START=1,TYPE=C"]);
    let why = convert(&d, &unload(&[vec![0xC1, 0xC2, 0x12, 0x34, 0x5C]]), E, A).unwrap_err();
    assert!(why.contains("ROOT.KEY") && why.contains("FIELD statement"), "{why}");
}

#[test]
fn every_refused_record_is_counted_and_nothing_of_it_is_shown() {
    let d = dbd(4, &["NAME=(KEY,SEQ,U),BYTES=2,START=1,TYPE=C", "NAME=V,BYTES=2,START=3,TYPE=C"]);
    let seg = |k: u8, v: [u8; 2]| vec![0xC1, k, v[0], v[1]];
    let segs = [seg(0xF1, [0xC1, 0xC1]), seg(0xF2, [0x05, 0xC1]), seg(0xF3, [0xFF, 0xFF]), seg(0xF4, [0xC1, 0x05])];
    let why = convert(&d, &unload(&segs), E, A).unwrap_err();
    assert!(why.contains("3 of 4 records"), "{why}");
    assert!(why.contains("ROOT.V: 2 records (lines 2, 4)"), "{why}");
    assert!(why.contains("HIGH-VALUES") && why.contains("ROOT.V: 1 record (line 3)"), "{why}");
    assert!(!why.contains("05C1") && !why.contains("A4"), "{why}");
}

fn convert_keeping(d: &Dbd, file: &[u8], from: Runtime, to: Runtime, keep: &str) -> Result<(Vec<u8>, Written), String> {
    let text = ndjson(d, file, from);
    let mut out = vec![];
    let w = ndjson_to_unload_with(d, to, text.as_bytes(), &mut out, false, &HighValues::parse(keep).unwrap())?;
    Ok((out, w))
}

#[test]
fn high_values_are_kept_only_when_the_operator_says_so() {
    let d = dbd(
        6,
        &["NAME=(KEY,SEQ,U),BYTES=4,START=1,TYPE=C", "NAME=ID,BYTES=2,START=1,TYPE=C", "NAME=END,BYTES=2,START=3,TYPE=C", "NAME=V,BYTES=2,START=5,TYPE=C"],
    );
    // An end marker in a part of the key and in a field of its own.
    let ebcdic = unload(&[vec![0xC1, 0xC2, 0xFF, 0xFF, 0xFF, 0xFF]]);
    let ascii = unload(&[vec![0x41, 0x42, 0xFF, 0xFF, 0xFF, 0xFF]]);
    let why = convert(&d, &ebcdic, E, A).unwrap_err();
    assert!(why.contains("HIGH-VALUES") && why.contains("ROOT.V"), "{why}");
    let (there, w) = convert_keeping(&d, &ebcdic, E, A, "keep").unwrap();
    assert_eq!(there, ascii);
    assert_eq!(w.high_values_kept.into_iter().collect::<Vec<_>>(), [("ROOT.END".to_string(), 1), ("ROOT.V".to_string(), 1)]);
    // Back: refused without the word, exact with it.
    assert!(convert(&d, &ascii, A, E).unwrap_err().contains("HIGH-VALUES"));
    assert_eq!(convert_keeping(&d, &ascii, A, E, "keep").unwrap().0, ebcdic);
    assert_eq!(convert_keeping(&d, &ascii, A, E, "keep:root.end,ROOT.V").unwrap().0, ebcdic);
    // Only the named fields.
    let why = convert_keeping(&d, &ebcdic, E, A, "keep:ROOT.V").unwrap_err();
    assert!(why.contains("ROOT.END"), "{why}");
}

#[test]
fn high_values_in_a_part_of_a_field_and_the_letter_that_would_collide_are_refused() {
    let d = dbd(4, &["NAME=(KEY,SEQ,U),BYTES=2,START=1,TYPE=C", "NAME=V,BYTES=2,START=3,TYPE=C"]);
    let part = unload(&[vec![0xC1, 0xC2, 0xC1, 0xFF]]);
    let why = convert_keeping(&d, &part, E, A, "keep").unwrap_err();
    assert!(why.contains("ROOT.V") && why.contains("part of the field"), "{why}");
    // X'DFDF' is two letters U+00FF, the bytes FF FF in ISO-8859-1.
    let letters = unload(&[vec![0xC1, 0xC2, 0xDF, 0xDF]]);
    let why = convert_keeping(&d, &letters, E, A, "keep").unwrap_err();
    assert!(why.contains("ROOT.V") && why.contains("U+00FF"), "{why}");
    // One such letter beside text is a letter.
    let one = unload(&[vec![0xC1, 0xC2, 0xC1, 0xDF]]);
    assert_eq!(convert_keeping(&d, &one, E, A, "keep").unwrap().0, unload(&[vec![0x41, 0x42, 0x41, 0xFF]]));
}

#[test]
fn control_characters_of_the_ascii_side_are_refused() {
    let d = dbd(3, &["NAME=(KEY,SEQ,U),BYTES=2,START=1,TYPE=C", "NAME=V,BYTES=1,START=3,TYPE=C"]);
    for b in [0x01u8, 0x1F, 0x7F, 0x80, 0x9F] {
        let why = convert(&d, &unload(&[vec![0x41, 0x42, b]]), A, E).unwrap_err();
        assert!(why.contains("ROOT.V"), "{b:02X}: {why}");
    }
}

#[test]
fn a_binary_field_inside_a_character_key_takes_the_target_byte_order() {
    let d = dbd(4, &["NAME=(KEY,SEQ,U),BYTES=4,START=1,TYPE=C", "NAME=N,BYTES=2,START=3,TYPE=H"]);
    let ebcdic = unload(&[vec![0xC1, 0xC2, 0x01, 0x02]]);
    let le = convert(&d, &ebcdic, E, Runtime::ASCII_LE).unwrap();
    assert_eq!(le, unload(&[vec![0x41, 0x42, 0x02, 0x01]]));
    assert_eq!(convert(&d, &le, Runtime::ASCII_LE, E).unwrap(), ebcdic);
}
