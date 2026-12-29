// SPDX-License-Identifier: Apache-2.0
//! The streaming loader (`System::import_database_with`, `load_text_with`): memory holds one
//! chunk whatever the size of the load, the sorted load into the tree and the ordinary
//! commits give the same database, and a sorted load of input that is not in key order is
//! refused and leaves the database as it was.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::System;
use oliviadb_dli::pcb::Runtime;
use oliviadb_dli::unload::{LoadOptions, MAGIC};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=16
         FIELD NAME=(CNO,SEQ,U),BYTES=8,START=1,TYPE=C
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=12
         FIELD NAME=NTEXT,BYTES=12,START=1,TYPE=C
         SEGM  NAME=LINE,PARENT=NOTE,BYTES=6
         FIELD NAME=LTEXT,BYTES=6,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

fn open(tag: u64) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(tag);
    let mut sys = System::open(v, "sl", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys
}

fn rec(out: &mut Vec<u8>, level: u8, name: &str, data: &[u8]) {
    out.extend_from_slice(&[level, name.len() as u8]);
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
}

/// `customers` roots with keys in the order of `key(i)`, each with 2 notes of 2 lines.
fn unload(customers: u32, key: impl Fn(u32) -> u32) -> Vec<u8> {
    let mut u = MAGIC.to_vec();
    u.extend_from_slice(&6u16.to_be_bytes());
    u.extend_from_slice(b"BANKDB");
    for i in 0..customers {
        rec(&mut u, 1, "CUST", format!("{:08}{:08}", key(i), i).as_bytes());
        for n in 0..2 {
            rec(&mut u, 2, "NOTE", format!("note {i:05} {n}").as_bytes()[..12].to_vec().as_slice());
            for l in 0..2 {
                rec(&mut u, 3, "LINE", format!("l{n}{l}{:03}", i % 1000).as_bytes());
            }
        }
    }
    u.push(0);
    u
}

fn contents(sys: &mut System) -> Vec<(Vec<u8>, Vec<u8>)> {
    let st = sys.store("BANKDB").unwrap();
    let pre = st.prefix().to_vec();
    let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
    it.seek(&pre).unwrap();
    let mut out = vec![];
    while it.valid() && it.key().starts_with(&pre) {
        out.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    out
}

#[test]
fn a_load_larger_than_its_memory_budget_streams() {
    // 3,000 customers: 21,000 segments, loaded with a budget of 100 segments in memory.
    let u = unload(3000, |i| i);
    let opts = |sorted| LoadOptions { chunk: 100, sorted };
    let mut sorted = open(1);
    let (n, stats) = sorted.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &opts(Some(true))).unwrap();
    assert_eq!(n, 21_000);
    assert!(stats.peak_segments <= 100, "a chunk held {} segments", stats.peak_segments);
    assert!((210..=211).contains(&stats.chunks), "{} chunks", stats.chunks);
    // The sorted tables buffer one table, not the load (21,000 segments are far more).
    assert!(stats.peak_bytes < 1 << 20, "{} table bytes buffered", stats.peak_bytes);
    let mut plain = open(2);
    let (n, stats) = plain.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &opts(Some(false))).unwrap();
    assert_eq!(n, 21_000);
    assert!(stats.peak_segments <= 100);
    let mut whole = open(3);
    let big = LoadOptions { chunk: 1_000_000, sorted: Some(false) };
    whole.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &big).unwrap();
    let want = contents(&mut whole);
    assert_eq!(want.len(), 21_000);
    assert_eq!(contents(&mut sorted), want);
    assert_eq!(contents(&mut plain), want);
    // Auto picks the sorted load for a database without indexes.
    let mut auto = open(4);
    auto.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &LoadOptions { chunk: 500, sorted: None }).unwrap();
    assert_eq!(contents(&mut auto), want);
    // A point read finds a key in a sorted-loaded tree.
    let st = sorted.store("BANKDB").unwrap();
    let k = want[4_321].0.clone();
    assert!(sorted.db_at(st.db_ix).get(&k, u64::MAX).unwrap().is_some());
}

#[test]
fn a_sorted_load_of_input_out_of_key_order_is_refused_and_leaves_the_database_empty() {
    let u = unload(50, |i| 49 - i);
    let mut sys = open(5);
    let e = sys.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &LoadOptions { chunk: 10, sorted: Some(true) }).unwrap_err();
    assert!(e.to_string().contains("not in key order"), "{e}");
    assert!(contents(&mut sys).is_empty());
    // The same input loads unsorted: each twin chain is in the order the input gives.
    let (n, _) = sys.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &LoadOptions { chunk: 10, sorted: Some(false) }).unwrap();
    assert_eq!(n, 350);
    assert_eq!(contents(&mut sys).len(), 350);
}

/// OliviaDB/oliviadb#288: `System::replace_text` (`oliviadb load --replace`) puts a text extract
/// in place of a database that holds data, all or nothing. The expected contents are those of
/// the extract's source database (read back from it), and a bad line leaves the target as it was.
#[test]
fn replace_text_replaces_a_database_that_holds_data_all_or_nothing() {
    let mut src = open(10);
    src.import_database("BANKDB", &mut unload(20, |i| i).as_slice(), Runtime::EBCDIC).unwrap();
    let mut text = vec![];
    src.extract_text("BANKDB", u64::MAX, &mut text).unwrap();
    let want = contents(&mut src);

    let mut dst = open(11);
    dst.import_database("BANKDB", &mut unload(7, |i| 100 + i).as_slice(), Runtime::EBCDIC).unwrap();
    let before = contents(&mut dst);
    assert_ne!(before, want);

    // A damaged last line: nothing is written, the old contents stay.
    let mut bad = text.clone();
    bad.extend_from_slice(b"{not json\n");
    assert!(dst.replace_text(bad.as_slice(), Runtime::EBCDIC, false).is_err());
    assert_eq!(contents(&mut dst), before, "a refused replace leaves the database as it was");

    // 20 customers, each a root, 2 notes and 4 lines (what `unload` builds): 7 segments.
    // the header alone, what a failed export leaves: refused, unless said
    let header = &text[..=text.iter().position(|b| *b == b'\n').unwrap()];
    let e = dst.replace_text(header, Runtime::EBCDIC, false).unwrap_err().to_string();
    assert!(e.contains("--allow-empty"), "{e}");
    assert_eq!(dst.replace_text(header, Runtime::EBCDIC, true).unwrap().1, 0);
    let (dbd, n) = dst.replace_text(text.as_slice(), Runtime::EBCDIC, false).unwrap();
    assert_eq!((dbd.as_str(), n), ("BANKDB", 20 * 7));
    assert_eq!(contents(&mut dst), want);
}

/// OliviaDB/oliviadb#612: a segment image whose length differs from the DBD's BYTES is refused
/// before anything is written (the check `oliviadb check` makes, `bad-length`), naming the line
/// and both lengths; a replace leaves the old contents.
#[test]
fn a_segment_image_of_the_wrong_length_is_refused_before_anything_is_written() {
    let mut src = open(12);
    src.import_database("BANKDB", &mut unload(3, |i| i).as_slice(), Runtime::EBCDIC).unwrap();
    let mut text = vec![];
    src.extract_text("BANKDB", u64::MAX, &mut text).unwrap();
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02X}")).collect::<String>();
    let line = |data: &str| format!("{{\"data\":\"x:{}\",\"dbd\":\"BANKDB\",\"layout\":null,\"segment\":\"CUST\"}}\n", hex(data));
    let lines = text.iter().filter(|b| **b == b'\n').count();

    let mut dst = open(13);
    dst.import_database("BANKDB", &mut unload(2, |i| 100 + i).as_slice(), Runtime::EBCDIC).unwrap();
    let before = contents(&mut dst);
    for (data, len) in [("0000000900000009EXTRA", 21), ("000000090", 9)] {
        let mut bad = text.clone();
        bad.extend_from_slice(line(data).as_bytes());
        let e = dst.replace_text(bad.as_slice(), Runtime::EBCDIC, false).unwrap_err().to_string();
        assert!(e.contains(&format!("text extract line {}: segment CUST holds {len} bytes, the DBD says 16", lines + 1)), "{e}");
        assert_eq!(contents(&mut dst), before, "a refused replace leaves the database as it was");
    }
    // A plain load into an empty store refuses it too.
    let mut empty = open(14);
    let mut bad = text.clone();
    bad.extend_from_slice(line("00000009").as_bytes());
    assert!(empty.load_text(bad.as_slice(), Runtime::EBCDIC).unwrap_err().to_string().contains("holds 8 bytes"));
    assert!(contents(&mut empty).is_empty());
}

/// A database emptied by `clear_database` (deletes) and loaded again: the ordinary load shows the
/// loaded segments; a sorted load (explicit or the default) is refused with an error that names
/// the deleted keys, and leaves the database empty. It used to answer the segment count while
/// the tombstones hid the loaded segments (found through the Java `importDatabase` binding).
#[test]
fn a_load_into_a_cleared_database_is_visible_or_refused() {
    // Few segments: they are all in memory (no table of the tree yet); many: they are in tables.
    for customers in [1u32, 50] {
        let u = unload(customers, |i| i);
        for sorted in [Some(false), None, Some(true)] {
            let mut sys = open(7);
            let all = LoadOptions { chunk: 100, sorted: Some(false) };
            sys.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &all).unwrap();
            let want = contents(&mut sys);
            assert!(!want.is_empty());
            let st = sys.store("BANKDB").unwrap();
            sys.clear_database(&st).unwrap();
            assert!(contents(&mut sys).is_empty());
            let r = sys.import_database_with("BANKDB", &mut u.as_slice(), Runtime::EBCDIC, &LoadOptions { chunk: 100, sorted });
            let what = format!("{customers} customers, sorted = {sorted:?}");
            if sorted == Some(false) {
                assert_eq!(r.unwrap().0, 7 * u64::from(customers), "{what}");
                assert_eq!(contents(&mut sys), want, "{what}");
            } else {
                let e = r.expect_err(&what).to_string();
                assert!(e.contains("disjoint bulk load"), "{what}: {e}");
                assert!(contents(&mut sys).is_empty(), "{what}: the database is left empty");
            }
        }
    }
}

/// OliviaDB/oliviadb#1216: `PortableUnload` (`oliviadb load --format ims-unload`) and
/// `System::load_chunk` / `replace_records` hold every segment to the DBD's length rule
/// before anything is written, even past `COMMIT_EVERY` (10,000 segments) in unsorted mode.
#[test]
fn ims_unload_and_replace_records_refuse_wrong_length_before_writing_anything() {
    use oliviadb_dli::ingest::{Ingest, LoadInput};

    // > 10,000 segments (COMMIT_EVERY) in unsorted mode, with the last segment having the wrong length.
    let mut u = MAGIC.to_vec();
    u.extend_from_slice(&6u16.to_be_bytes());
    u.extend_from_slice(b"BANKDB");
    for i in 0..10_005u32 {
        rec(&mut u, 1, "CUST", format!("{i:08}{i:08}").as_bytes());
    }
    rec(&mut u, 1, "CUST", b"SHORT"); // 5 bytes instead of 16, segment 10006
    u.push(0);

    let mut sys = open(21);
    let li = LoadInput { data: &u, lrecl: None, overflow: None, overflow_lrecl: None, allow_empty: false };
    let e = Ingest::open_build().unload(Some("ims-unload")).unwrap().load_with(&mut sys, "BANKDB", &li, Runtime::EBCDIC, Some(false)).unwrap_err().to_string();
    assert!(e.contains("segment 10006") && e.contains("segment CUST holds 5 bytes, the DBD says 16"), "{e}");
    assert!(contents(&mut sys).is_empty(), "no segment may be committed when a later segment fails validation");

    // `replace_records` and `check_records` share the same length check.
    let st = sys.store("BANKDB").unwrap();
    let bad = vec![(0usize, b"SHORT".to_vec())];
    let e = sys.check_records(&st, bad.clone(), Runtime::EBCDIC, &[]).unwrap_err().to_string();
    assert!(e.contains("segment 1") && e.contains("segment CUST holds 5 bytes, the DBD says 16"), "{e}");
    let e = sys.replace_records(&st, bad, Runtime::EBCDIC, &[], |_, _| Ok(())).unwrap_err().to_string();
    assert!(e.contains("segment 1") && e.contains("segment CUST holds 5 bytes, the DBD says 16"), "{e}");
    assert!(contents(&mut sys).is_empty());
}

/// Non-printable / EBCDIC bytes read as a segment name in a damaged unload are formatted as `x:`
/// hex instead of raw unprintable bytes (OliviaDB/oliviadb-enterprise#46 item 2).
#[test]
fn damaged_unload_with_ebcdic_segment_name_formats_as_x_hex() {
    let mut u = MAGIC.to_vec();
    u.extend_from_slice(&6u16.to_be_bytes());
    u.extend_from_slice(b"BANKDB");
    // Level 1, 4-byte raw EBCDIC bytes (0xC3 0xF0 0xF0 0xF1) as segment name.
    u.push(1);
    u.push(4);
    u.extend_from_slice(&[0xC3, 0xF0, 0xF0, 0xF1]);
    u.extend_from_slice(&16u32.to_be_bytes());
    u.extend_from_slice(&[0x40; 16]);
    u.push(0);
    let sys = open(22);
    let e = sys.check_unload("BANKDB", &mut u.as_slice(), Runtime::EBCDIC).unwrap_err().to_string();
    assert!(e.contains("x:C3F0F0F1"), "{e}");
    assert!(!e.contains('\u{FFFD}'), "{e}");
}
