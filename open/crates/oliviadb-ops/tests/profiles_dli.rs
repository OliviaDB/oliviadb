// SPDX-License-Identifier: Apache-2.0
//! Access profiles in the DL/I call path (`oliviadb serve --schema`, spec/schema.md 6).
//!
//! The expected results are derived by hand from the definitions below:
//!
//! * the PSB a narrowing profile implies is written out as PSBGEN source by hand
//!   (`NARROW_PSB`: the SENSEG the profile grants nothing of left out, PROCOPT=A without
//!   the I and D the profile takes from every segment);
//! * the statuses are DL/I's for a PSB like that: AM for a call the PCB's processing
//!   options do not allow, AC for an SSA naming a segment the PCB is not sensitive to,
//!   and an unqualified GN that passes over segments the PCB is not sensitive to;
//! * the hierarchic sequence of the data inserted here: A1, its KID 01, its NOTE 01, A2,
//!   its NOTE 02 (KID is defined before NOTE).

use oliviadb_dli::psb::Psb;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_ops::client::{Client, ClientError};
use oliviadb_ops::server;
use std::path::{Path, PathBuf};

const DBD: &str = "         DBD   NAME=SRVDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1
         SEGM  NAME=KID,PARENT=ROOT,BYTES=10
         FIELD NAME=(KK,SEQ,U),BYTES=2,START=1
         SEGM  NAME=NOTE,PARENT=ROOT,BYTES=10
         FIELD NAME=(NK,SEQ,U),BYTES=2,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         SENSEG NAME=NOTE,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";
/// A second program with no profile.
const OTHER_PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=G,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=OTHERPSB,CMPAT=YES
";
/// What `PROFILE` leaves of `PSB`, by hand.
const NARROW_PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=GR,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";
/// Reads and updates of roots and KIDs; nothing of NOTE; no inserts or deletes.
const PROFILE: &str = "
profile SRVPSB for program \"SRVPSB\" {
  MODE
  purpose \"read and correct\"
  get SRVDB/{RK}
  list SRVDB
  update SRVDB/{RK}
  get SRVDB/{RK}/KID/{KK}
  list SRVDB/{RK}/KID
  update SRVDB/{RK}/KID/{KK}
}
";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-ops-prof-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn lib(root: &Path) -> PathBuf {
    let l = root.join("lib");
    std::fs::create_dir_all(&l).unwrap();
    std::fs::write(l.join("srvdb.dbd"), DBD).unwrap();
    std::fs::write(l.join("srvpsb.psb"), PSB).unwrap();
    std::fs::write(l.join("otherpsb.psb"), OTHER_PSB).unwrap();
    l
}

/// The aggregate of the DBD (as `oliviadb schema export` gives it) and `profile`.
fn schema(profile: &str) -> oliviadb_schema::Schema {
    let d = std::sync::Arc::new(oliviadb_dli::dbd::Dbd::parse(DBD).unwrap());
    let agg = oliviadb_schema::fmt::format(&oliviadb_dli::ir::library("t", 1, &[d], &[]));
    let text = format!("{agg}\n{profile}");
    oliviadb_schema::load(&text).unwrap_or_else(|e| panic!("{}\n{text}", oliviadb_schema::report("t.olv", &e)))
}

fn data(key: &str, len: usize) -> Vec<u8> {
    let mut d = key.as_bytes().to_vec();
    d.resize(len, b'.');
    d
}

fn unq(seg: &str) -> Vec<u8> {
    format!("{seg:<9}").into_bytes()
}

fn qual(seg: &str, field: &str, key: &str) -> Vec<u8> {
    format!("{seg:<8}({field:<8}= {key})").into_bytes()
}

/// A1 {KID 01, NOTE 01}, A2 {NOTE 02}, loaded under the whole PSB.
fn load(store: &Path, l: &Path) {
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), store.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.load_library(l).unwrap();
    let mut p = sys.schedule("SRVPSB", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    let a1 = qual("ROOT", "RK", "A1    ");
    let a2 = qual("ROOT", "RK", "A2    ");
    for (io, ssas) in [
        (data("A1    ", 20), vec![unq("ROOT")]),
        (data("01", 10), vec![a1.clone(), unq("KID")]),
        (data("01", 10), vec![a1.clone(), unq("NOTE")]),
        (data("A2    ", 20), vec![unq("ROOT")]),
        (data("02", 10), vec![a2.clone(), unq("NOTE")]),
    ] {
        let refs: Vec<&[u8]> = ssas.iter().map(|v| v.as_slice()).collect();
        let mut io = io;
        assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &refs), Status::OK);
    }
    p.terminate(&mut sys).unwrap();
}

fn serve(store: &Path, l: &Path, profile: Option<&str>, staging: bool, audit: Option<PathBuf>) -> Result<server::Server, String> {
    let mut cfg = server::Config::new(store.into());
    cfg.libs = vec![l.into()];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.schema = profile.map(schema);
    cfg.staging = staging;
    cfg.audit = audit;
    server::start(&cfg)
}

/// Unqualified GN to the end: (status, segment name) of each call.
fn walk(c: &mut Client) -> Vec<(String, String)> {
    let mut out = vec![];
    loop {
        let r = c.call("GN", 1, &[0u8; 20], &[]).unwrap();
        let seg = String::from_utf8_lossy(&r.mask[20..28]).trim().to_string();
        // GA (a higher level) and GK (another type, same level) are found segments too.
        let end = !matches!(r.status.as_str(), "  " | "GA" | "GK");
        out.push((r.status, if end { String::new() } else { seg }));
        if end || out.len() > 20 {
            return out;
        }
    }
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn the_profile_narrows_the_psb_as_written_by_hand() {
    let sc = schema(&PROFILE.replace("MODE", "mode enforce"));
    let psb = Psb::parse(PSB).unwrap();
    let d = std::sync::Arc::new(oliviadb_dli::dbd::Dbd::parse(DBD).unwrap());
    let n = oliviadb_dli::enforce::narrow(&psb, &sc.profiles[0], &sc, &|x: &str| (x == "SRVDB").then(|| d.clone())).unwrap();
    let mut want = Psb::parse(NARROW_PSB).unwrap();
    want.source_hash = psb.source_hash;
    assert_eq!(n.psb, want);
    assert_eq!(n.pcbs[0].removed, vec!["NOTE".to_string()]);
    // `scan` on the root's list (which `schema check` asks of a new schema) narrows the same.
    let scan = schema(&PROFILE.replace("MODE", "mode enforce").replace("list SRVDB\n", "list SRVDB scan\n"));
    assert!(scan.profiles[0].grants.iter().any(|g| g.scan));
    assert_eq!(oliviadb_dli::enforce::narrow(&psb, &scan.profiles[0], &scan, &|x: &str| (x == "SRVDB").then(|| d.clone())).unwrap().psb, want);
    // The PSB's own profile (as imported) takes nothing away.
    let full = oliviadb_dli::ir::from_psb(&psb, &|x: &str| (x == "SRVDB").then(|| d.clone()), &|_| None);
    // It says `scan` where `schema check` asks for it (OliviaDB/oliviadb#258): the root's list.
    assert!(full.grants.iter().any(|g| g.scan && g.path == "SRVDB"), "{:?}", full.grants);
    let n = oliviadb_dli::enforce::narrow(&psb, &full, &sc, &|x: &str| (x == "SRVDB").then(|| d.clone())).unwrap();
    assert!(n.is_whole());
    assert_eq!(n.psb, psb);
}

/// Reads everywhere; KID also inserted and updated; nothing deleted.
const PROFILE_SEG: &str = "
profile SRVPSB for program \"SRVPSB\" {
  get SRVDB/{RK}
  list SRVDB
  get SRVDB/{RK}/KID/{KK}
  list SRVDB/{RK}/KID
  insert SRVDB/{RK}/KID
  update SRVDB/{RK}/KID/{KK}
  get SRVDB/{RK}/NOTE/{NK}
  list SRVDB/{RK}/NOTE
}
";
/// What `PROFILE_SEG` leaves of `PSB`, by hand: D from every segment (the PCB's
/// PROCOPT), I and R from ROOT and NOTE only (their SENSEG PROCOPT).
const SEG_PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=GIR,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0,PROCOPT=G
         SENSEG NAME=KID,PARENT=ROOT
         SENSEG NAME=NOTE,PARENT=ROOT,PROCOPT=G
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";

#[test]
fn options_taken_from_some_segments_become_their_senseg_procopt() {
    let sc = schema(PROFILE_SEG);
    let psb = Psb::parse(PSB).unwrap();
    let d = std::sync::Arc::new(oliviadb_dli::dbd::Dbd::parse(DBD).unwrap());
    let n = oliviadb_dli::enforce::narrow(&psb, &sc.profiles[0], &sc, &|x: &str| (x == "SRVDB").then(|| d.clone())).unwrap();
    let mut want = Psb::parse(SEG_PSB).unwrap();
    want.source_hash = psb.source_hash;
    assert_eq!(n.psb, want);
    let root = tmp("segopt");
    let l = lib(&root);
    let store = root.join("store");
    load(&store, &l);
    let srv = serve(&store, &l, Some(PROFILE_SEG), false, None).unwrap();
    let mut c = Client::connect(&srv.addr.to_string()).unwrap();
    c.schedule("SRVPSB").unwrap();
    let a1 = qual("ROOT", "RK", "A1    ");
    // AM for an ISRT of a segment whose option the profile took, not for KID.
    assert_eq!(c.call("ISRT", 1, &data("A3    ", 20), &[&unq("ROOT")]).unwrap().status, "AM");
    assert_eq!(c.call("ISRT", 1, &data("09", 10), &[&a1, &unq("NOTE")]).unwrap().status, "AM");
    assert_eq!(c.call("ISRT", 1, &data("09", 10), &[&a1, &unq("KID")]).unwrap().status, "  ");
    // KID replaced, not deleted; NOTE not replaced.
    assert_eq!(c.call("GHU", 1, &[0u8; 10], &[&a1, &qual("KID", "KK", "09")]).unwrap().status, "  ");
    let mut upd = data("09", 10);
    upd[9] = b'Z';
    assert_eq!(c.call("REPL", 1, &upd, &[]).unwrap().status, "  ");
    assert_eq!(c.call("GHU", 1, &[0u8; 10], &[&a1, &qual("KID", "KK", "09")]).unwrap().status, "  ");
    assert_eq!(c.call("DLET", 1, &upd, &[]).unwrap().status, "AM");
    assert_eq!(c.call("GHU", 1, &[0u8; 10], &[&a1, &qual("NOTE", "NK", "01")]).unwrap().status, "  ");
    assert_eq!(c.call("REPL", 1, &data("01", 10), &[]).unwrap().status, "AM");
    c.term().unwrap();
    drop(srv);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn enforced_calls_get_the_statuses_of_the_narrowed_psb() {
    let root = tmp("enforce");
    let l = lib(&root);
    let store = root.join("store");
    load(&store, &l);
    let srv = serve(&store, &l, Some(&PROFILE.replace("MODE", "mode enforce")), false, None).unwrap();
    let mut c = Client::connect(&srv.addr.to_string()).unwrap();
    c.schedule("SRVPSB").unwrap();
    // NOTE is passed over: A1, KID 01, A2 (GA: up a level), then the end of the database.
    assert_eq!(walk(&mut c), pairs(&[("  ", "ROOT"), ("  ", "KID"), ("GA", "ROOT"), ("GB", "")]));
    let a1 = qual("ROOT", "RK", "A1    ");
    // An SSA naming NOTE: AC.
    assert_eq!(c.call("GU", 1, &[0u8; 10], &[&a1, &unq("NOTE")]).unwrap().status, "AC");
    // Reads and replaces of the granted segments work.
    let r = c.call("GHU", 1, &[0u8; 10], &[&a1, &qual("KID", "KK", "01")]).unwrap();
    assert_eq!(r.status, "  ");
    assert_eq!(&r.io, &data("01", 10));
    let mut upd = data("01", 10);
    upd[5] = b'X';
    assert_eq!(c.call("REPL", 1, &upd, &[]).unwrap().status, "  ");
    // No insert, no delete: AM.
    assert_eq!(c.call("ISRT", 1, &data("A3    ", 20), &[&unq("ROOT")]).unwrap().status, "AM");
    assert_eq!(c.call("GHU", 1, &[0u8; 20], &[&a1]).unwrap().status, "  ");
    assert_eq!(c.call("DLET", 1, &data("A1    ", 20), &[]).unwrap().status, "AM");
    c.term().unwrap();
    // A program without a profile is not scheduled by a production server.
    match c.schedule("OTHERPSB") {
        Err(ClientError::Refused { error, retryable: false, .. }) => assert!(error.contains("no access profile"), "{error}"),
        x => panic!("{x:?}"),
    }
    drop(srv);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn observe_mode_lets_calls_through_and_records_them() {
    let root = tmp("observe");
    let l = lib(&root);
    let store = root.join("store");
    load(&store, &l);
    let observe = PROFILE.replace("MODE", "mode observe");
    // Production refuses a profile in observe mode.
    let e = serve(&store, &l, Some(&observe), false, None).err().expect("refused");
    assert!(e.contains("observe mode"), "{e}");
    let audit = root.join("audit.jsonl");
    let srv = serve(&store, &l, Some(&observe), true, Some(audit.clone())).unwrap();
    let mut c = Client::connect(&srv.addr.to_string()).unwrap();
    c.schedule("SRVPSB").unwrap();
    // The whole PSB: every segment, in hierarchic sequence.
    // (GK: another type at the same level; GA: up a level.)
    let mut seen = vec![];
    loop {
        let r = c.call("GN", 1, &[0u8; 20], &[]).unwrap();
        let seg = String::from_utf8_lossy(&r.mask[20..28]).trim().to_string();
        let end = !matches!(r.status.as_str(), "  " | "GA" | "GK");
        seen.push((r.status.clone(), if end { String::new() } else { seg }, r.observed.is_some()));
        if end || seen.len() > 20 {
            break;
        }
    }
    let want: Vec<(String, String, bool)> =
        [("  ", "ROOT", false), ("  ", "KID", false), ("GK", "NOTE", true), ("GA", "ROOT", false), ("  ", "NOTE", true), ("GB", "", false)]
            .iter()
            .map(|(st, s, o)| (st.to_string(), s.to_string(), *o))
            .collect();
    assert_eq!(seen, want);
    let r = c.call("ISRT", 1, &data("A3    ", 20), &[&unq("ROOT")]).unwrap();
    assert_eq!(r.status, "  ");
    assert!(r.observed.as_deref().is_some_and(|w| w.contains("PROCOPT I")), "{:?}", r.observed);
    c.rollback().unwrap();
    c.term().unwrap();
    // A program without a profile is scheduled on staging, and recorded.
    c.schedule("OTHERPSB").unwrap();
    c.term().unwrap();
    let lines: Vec<oliviadb_core::json::Json> =
        std::fs::read_to_string(&audit).unwrap().lines().map(|l| oliviadb_core::json::Json::parse(l).unwrap()).collect();
    let g = |j: &oliviadb_core::json::Json, k: &str| j.get(k).and_then(|v| v.as_str()).map(String::from);
    assert_eq!(lines.len(), 4, "two NOTEs reached, one insert, one program without a profile");
    for j in &lines[..3] {
        assert_eq!(j.get("observe").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(g(j, "profile").as_deref(), Some("SRVPSB"));
        assert_eq!(g(j, "principal").as_deref(), Some("SRVPSB"));
        assert_eq!(g(j, "purpose").as_deref(), Some("read and correct"));
    }
    assert!(g(&lines[0], "reason").unwrap().contains("NOTE"));
    assert_eq!(g(&lines[2], "path").as_deref(), Some("SRVDB/ROOT"));
    assert_eq!(g(&lines[3], "principal").as_deref(), Some("OTHERPSB"));
    drop(srv);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn what_a_psb_cannot_express_is_refused_at_start() {
    let root = tmp("refuse");
    let l = lib(&root);
    let cases = [
        // Get kept on ROOT, taken from NOTE (whose insert is kept).
        ("get SRVDB/{RK}\n list SRVDB\n insert SRVDB/{RK}/NOTE\n", "get and list taken from NOTE"),
        // NOTE taken away but a grant under it kept is impossible to write here; KID's
        // get without its list:
        ("get SRVDB/{RK}\n list SRVDB\n get SRVDB/{RK}/KID/{KK}\n", "without list"),
        // A grant the PSB does not give: OTHERPSB reads roots only.
        ("get SRVDB/{RK}\n list SRVDB\n", ""),
        // Rows are an agent's.
        ("get SRVDB/**\n list SRVDB\n list SRVDB/{RK}/KID\n list SRVDB/{RK}/NOTE\n rows SRVDB where RK = \"A1\"\n", "rows"),
    ];
    for (i, (grants, want)) in cases.iter().enumerate() {
        let p = format!("profile SRVPSB for program \"SRVPSB\" {{\n {grants}}}\n");
        let r = serve(&root.join(format!("store{i}")), &l, Some(&p), false, None);
        if want.is_empty() {
            assert!(r.is_ok(), "case {i}: {:?}", r.err());
            continue;
        }
        let e = r.err().unwrap_or_else(|| panic!("case {i} was accepted"));
        assert!(e.contains(want), "case {i}: {e}");
    }
    // Widening: a profile for OTHERPSB (PROCOPT=G on ROOT) that grants KID.
    let p = "profile OTHERPSB for program \"OTHERPSB\" {\n get SRVDB/{RK}\n list SRVDB\n get SRVDB/{RK}/KID/{KK}\n}\n";
    let e = serve(&root.join("store-widen"), &l, Some(p), false, None).err().expect("refused");
    assert!(e.contains("cannot widen"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}
