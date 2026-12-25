// SPDX-License-Identifier: Apache-2.0
//! The Rust that `oliviadb codegen rust` wrote from dbd/, psb/ and cpy/: the encodings against
//! ../../vectors.json, then the access types on a live oliviadb-server (the scenario of
//! ../check.py). usage: check VECTORS, with OLIVIADB_DLI_LIB, OLIVIADB_DLI_SERVER and
//! OLIVIADB_DLI_KEY_FILE set.

// The generated modules compile without a warning.
#![deny(warnings)]

mod dli;
mod example;
mod flagcheck;
mod flags;
mod log;
mod more;

use dli::authdb::{Autdtl, Autnote, Autsum};
use dli::psb::autrd::Autrd;
use dli::psb::autupd::Autupd;
use dli::runtime::{self as rt, CodePage, Error, Segment};
use oliviadb::v2::Decimal;
use oliviadb_dli::{Library, Runtime};
use serde_json::Value;

const E: CodePage = CodePage::Ebcdic;

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn refused<T: std::fmt::Debug>(r: Result<T, Error>, contains: &str) {
    match r {
        Err(e) if e.to_string().contains(contains) => {}
        other => panic!("expected a refusal that says {contains:?}, got {other:?}"),
    }
}

fn summary(v: &Value) -> Autsum {
    let v = &v["AUTSUM"]["values"];
    let s = |n: &str| v[n].as_str().unwrap().to_string();
    let i = |n: &str| v[n].as_i64().unwrap();
    Autsum {
        sum_acct_id: i("sum_acct_id"),
        sum_cust_id: i("sum_cust_id"),
        sum_status: s("sum_status"),
        sum_flag1: s("sum_flag1"),
        sum_flag2: s("sum_flag2"),
        sum_flag3: s("sum_flag3"),
        sum_limit: dec(&s("sum_limit")),
        sum_count: i("sum_count"),
        sum_total: i("sum_total"),
    }
}

fn detail(v: &Value) -> Autdtl {
    let v = &v["AUTDTL"]["values"];
    let s = |n: &str| v[n].as_str().unwrap().to_string();
    let i = |n: &str| v[n].as_i64().unwrap();
    Autdtl {
        autkey: hex(s("autkey").trim_start_matches("hex:")),
        dtl_date: i("dtl_date"),
        dtl_time: i("dtl_time"),
        dtl_kind: s("dtl_kind"),
        dtl_amount: dec(&s("dtl_amount")),
        dtl_card_text: s("dtl_card_text"),
        dtl_card_bin: Some(s("dtl_card_bin")),
        dtl_card_rest: Some(s("dtl_card_rest")),
        dtl_merchant: s("dtl_merchant"),
    }
}

/// The ASCII runtimes: the bytes GnuCOBOL 3.2 stores for PIC S9(3) and PIC 9(3) (digits X'3n', a
/// negative sign as X'7n' in the last byte).
fn ascii_zoned() {
    let zoned = rt::Number::Zoned(CodePage::Latin1);
    let (s, u) = (rt::at("S", 0, 3), rt::at("U", 3, 3));
    for (value, data) in [(-120, b"12p120"), (120, b"120120"), (-129, b"12y120")] {
        let mut out = [0u8; 6];
        rt::put_int(&mut out, s, zoned, true, value).unwrap();
        rt::put_int(&mut out, u, zoned, false, 120).unwrap();
        assert_eq!(&out, data);
        assert_eq!(rt::int(data, s, zoned, true).unwrap(), value);
        assert_eq!(rt::int(data, u, zoned, false).unwrap(), 120);
    }
    // As the Java mapping up to 0.6.5 wrote it.
    assert_eq!(rt::int(&[0xF1, 0xF2, 0xD0], s, zoned, true).unwrap(), -120);
    refused(rt::int(b"1p0120", s, zoned, true), "invalid zone");
}

fn encodings(v: &Value) {
    let bytes = |n: &str| hex(v[n]["hex"].as_str().unwrap());
    let (sum, dtl) = (summary(v), detail(v));
    assert_eq!(Autsum::from_bytes(&bytes("AUTSUM"), E).unwrap(), sum);
    assert_eq!(sum.to_bytes(E, None).unwrap(), bytes("AUTSUM"));
    assert_eq!(Autdtl::from_bytes(&bytes("AUTDTL"), E).unwrap(), dtl);
    assert_eq!(dtl.to_bytes(E, None).unwrap(), bytes("AUTDTL"));
    let note = Autnote { notetxt: v["AUTNOTE"]["values"]["notetxt"].as_str().unwrap().into() };
    assert_eq!(Autnote::from_bytes(&bytes("AUTNOTE"), E).unwrap(), note);
    assert_eq!(note.to_bytes(E, None).unwrap(), bytes("AUTNOTE"));
    assert_eq!(Autsum::SUM_OPEN, sum.sum_status);

    let mut bad = bytes("AUTSUM");
    bad[5] = 0x11; // the sign nibble of SUM-ACCT-ID becomes 1
    refused(Autsum::from_bytes(&bad, E), "invalid sign");
    refused(Autsum { sum_acct_id: 100_000_000_000, ..sum.clone() }.to_bytes(E, None), "digits");
    refused(Autsum { sum_limit: dec("1.005"), ..sum.clone() }.to_bytes(E, None), "decimal places");
    refused(Autsum { sum_cust_id: -1, ..sum.clone() }.to_bytes(E, None), "unsigned");
    refused(Autsum { sum_status: "XX".into(), ..sum.clone() }.to_bytes(E, None), "bytes");
    let mut other = bytes("AUTDTL");
    other[8] = 0xE9; // "Z"
    let d = Autdtl::from_bytes(&other, E).unwrap();
    assert_eq!((d.dtl_kind.as_str(), d.dtl_card_bin, d.dtl_card_rest, d.dtl_card_text.as_str()), ("Z", None, None, "4111111111111111"));
    refused(Autdtl { dtl_kind: "Z".into(), ..dtl }.to_bytes(E, None), "variant");
}

fn calls(v: &Value) -> Result<(), Error> {
    let (sum, dtl) = (summary(v), detail(v));
    let key = sum.sum_acct_id;
    let lib = Library::load()?;
    let dir = std::env::temp_dir().join(format!("olv-codegen-rs-{}", std::process::id()));
    let system = lib.open(&dir, true)?;
    assert!(system.is_remote(), "set OLIVIADB_DLI_SERVER");
    Autupd::run(&system, Runtime::Ebcdic, |db| {
        assert_eq!(db.autsum().get(key)?, None);
        db.autsum().insert(&sum)?;
        db.autsum().insert(&Autsum { sum_acct_id: 2, sum_status: "C".into(), ..sum.clone() })?;
        assert!(matches!(db.autsum().insert(&sum), Err(Error::DuplicateKey { .. })));
        let later = Autdtl { autkey: hex("23002C000000001C"), dtl_date: 23002, dtl_time: 1, ..dtl.clone() };
        db.autdtl().insert(key, &later)?;
        db.autdtl().insert(key, &dtl)?;
        assert!(matches!(db.autdtl().insert(999, &dtl), Err(Error::NotFound { .. })));
        Ok(())
    })?;
    // Committed by run; another program reads it.
    Autrd::run(&system, Runtime::Ebcdic, |read| {
        assert_eq!(read.autsum().get(key)?, Some(sum.clone()));
        let ids: Vec<i64> = read.autsum().list(None)?.iter().map(|r| r.sum_acct_id).collect();
        assert_eq!(ids, [2, key]);
        assert_eq!(read.autsum().list(Some(1))?[0].sum_acct_id, 2);
        let details = read.autdtl().list(key, None)?;
        assert_eq!(details.len(), 2);
        assert_eq!(details[0], dtl, "sequence field order");
        assert_eq!(read.autdtl().get(key, &dtl.autkey)?, Some(dtl.clone()));
        assert!(read.autdtl().list(2, None)?.is_empty() && read.autdtl().list(999, None)?.is_empty());
        assert_eq!(read.autdtl().get(key, &[0; 8])?, None);
        // What the PSB does not allow has no method, and the library refuses the call.
        let new = Autsum { sum_acct_id: 3, ..sum.clone() };
        assert!(matches!(read.session().insert("AUTHDB", 0, &[], &new), Err(Error::NotAllowed { .. })));
        Ok(())
    })?;
    let mut db = Autupd::schedule(&system, Runtime::Ebcdic)?;
    assert_eq!(db.autsum().get(3)?, None);
    let changed = Autsum { sum_limit: dec("9999999.99"), sum_count: 7, ..sum.clone() };
    db.autsum().replace(&changed)?;
    assert_eq!(db.autsum().get(key)?, Some(changed));
    assert!(matches!(db.autsum().delete(999), Err(Error::NotFound { .. })));
    db.commit()?;
    db.autsum().delete(2)?;
    assert_eq!(db.autsum().get(2)?, None);
    db.rollback()?;
    assert!(db.autsum().get(2)?.is_some());
    db.terminate()?;
    // A dropped program backs out.
    {
        let mut db = Autupd::schedule(&system, Runtime::Ebcdic)?;
        db.autsum().delete(2)?;
    }
    Autrd::run(&system, Runtime::Ebcdic, |read| {
        assert_eq!(read.autsum().list(None)?.len(), 2);
        Ok(())
    })
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("example") {
        return example::example().unwrap();
    }
    let path = std::env::args().nth(1).expect("usage: check VECTORS");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    encodings(&v);
    ascii_zoned();
    flagcheck::run();
    calls(&v).unwrap();
    let lib = Library::load().unwrap();
    let dir = std::env::temp_dir().join(format!("olv-codegen-rs-more-{}", std::process::id()));
    let system = lib.open(&dir, true).unwrap();
    more::run(&system).unwrap();
    println!("rust: ok");
}
