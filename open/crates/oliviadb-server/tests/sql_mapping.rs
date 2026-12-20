// SPDX-License-Identifier: Apache-2.0
//! The SQL projection of a DBD/PSB database with the segment mapping (`dli.mapping`,
//! docs/sql.md, "Columns from the copybook"): one column per elementary copybook field, typed
//! by the PICTURE (a decimal with an implied decimal point is `numeric(p,s)`), and writes encode
//! with the same layout. The fixtures are those of the codegen test (`oliviadb-ops/tests/codegen_dli`:
//! the DBD declares only the keys). The bytes are written by the storage rules of the COBOL
//! manuals (PACKED-DECIMAL: two digits to a byte, sign nibble C plus, D minus; DISPLAY numerics one
//! byte per digit, EBCDIC code page 037); the expected values are the numbers those bytes hold.
#![cfg(unix)]

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::to_ebcdic as e;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_serve::Batch;
use oliviadb_mcp::Core;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::ProgramsConfig;
use oliviadb_server::sql::{SqlConfig, provider};
use oliviadb_server::{App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::Session;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../oliviadb-ops/tests/codegen_dli")
}

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=AUTHDB,PROCOPT=A,KEYLEN=14
         SENSEG NAME=AUTSUM,PARENT=0
         SENSEG NAME=AUTDTL,PARENT=AUTSUM
         PSBGEN LANG=COBOL,PSBNAME=SQLVIEW
         ROWS  DBDNAME=AUTHDB,ALL=YES
         END
";

/// AUTSUM: account 12345678901, customer 42, status O, flags A1 B2 C3, limit 12345.67, count 7,
/// total -100000.
fn autsum() -> Vec<u8> {
    let mut s = vec![0x12, 0x34, 0x56, 0x78, 0x90, 0x1C];
    s.extend(e(b"000000042"));
    s.extend(e(b"O"));
    s.extend(e(b"A1B2C3"));
    s.extend([0x00, 0x12, 0x34, 0x56, 0x7C]);
    s.extend([0x00, 0x07]);
    s.extend((-100000i32).to_be_bytes());
    s.resize(60, 0x40);
    s
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-sqlmap-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Env {
    d: PathBuf,
    app: Arc<App>,
    p: oliviadb_server::sql::SqlProvider,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.d);
    }
}

fn env(tag: &str, mapping: bool) -> Env {
    env_with(tag, mapping, PSB)
}

fn env_with(tag: &str, mapping: bool, psb: &str) -> Env {
    let d = tmp(tag);
    let lib = d.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::copy(fixtures().join("dbd/AUTHDB.dbd"), lib.join("AUTHDB.dbd")).unwrap();
    std::fs::copy(fixtures().join("psb/AUTUPD.psb"), lib.join("AUTUPD.psb")).unwrap();
    std::fs::write(d.join("sql.psb"), psb).unwrap();
    {
        let mut sys = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).unwrap();
        sys.load_library(&lib).unwrap();
        sys.map_database("AUTHDB", d.join("AUTHDB").to_str().unwrap()).unwrap();
        let mut p = sys.schedule("AUTUPD", Runtime::EBCDIC).unwrap();
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = autsum();
        assert_eq!(p.call(&mut sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, &[&e(b"AUTSUM  ")]), Status::OK);
        p.terminate(&mut sys).unwrap();
    }
    let mut grants = HashMap::new();
    grants.insert("batch".to_string(), vec!["AUTUPD".to_string()]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: lib,
        databases: vec![("AUTHDB".into(), d.join("AUTHDB"))],
        runtime: Runtime::EBCDIC,
        views: vec![],
        randomizers: vec![],
        mapping: mapping.then(|| fixtures().join("expected/mapping.json")),
        programs: Some(ProgramsConfig { unix: None, lock_timeout: None, grants, ..Default::default() }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-m"))).unwrap());
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    let app = Arc::new(a);
    let sc = SqlConfig::from_json_at(
        &serde_json::json!({"listen": "127.0.0.1:0", "writes": true, "users": [{"name": "u", "password": "plain:change-me", "psb": "sql.psb"}]}),
        &d,
    )
    .unwrap();
    let p = provider(&app, &sc).unwrap();
    Env { d, app, p }
}

impl Env {
    fn sess(&self) -> Session {
        let (limits, (tables, data)) = (self.p.user("u").unwrap().1, self.p.open("u", [0; 32], None).unwrap());
        Session::with_data(tables, data, limits)
    }
}

fn rows(s: &mut Session, q: &str) -> Vec<String> {
    let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    oliviadb_sql::server::text_rows(&rs)
        .into_iter()
        .map(|r| r.into_iter().map(|v| v.unwrap_or("NULL".into()).trim_end().to_string()).collect::<Vec<_>>().join("|"))
        .collect()
}

#[test]
fn columns_come_from_the_copybook_with_the_scale_of_the_picture() {
    let env = env("cols", true);
    let mut s = env.sess();
    // PIC S9(7)V99 COMP-3 holding 12345.67 is 12345.67, not 1234567.
    assert_eq!(rows(&mut s, "SELECT sum_limit, sum_count, sum_total, sum_status, sum_cust_id FROM authdb.autsum"), ["12345.67|7|-100000|O|42"]);
    assert_eq!(rows(&mut s, "SELECT sum_acct_id, sum_flag_1_, sum_flag_3_ FROM authdb.autsum"), ["12345678901|A1|C3"]);
    // The type is numeric(9,2): the catalog says so.
    assert_eq!(
        rows(&mut s, "SELECT numeric_precision, numeric_scale FROM information_schema.columns WHERE table_name = 'autsum' AND column_name = 'sum_limit'"),
        ["9|2"]
    );
}

#[test]
fn without_the_mapping_only_the_dbd_fields_are_columns() {
    let env = env("plain", false);
    let mut s = env.sess();
    assert!(s.query("SELECT sum_limit FROM authdb.autsum").is_err());
    assert_eq!(rows(&mut s, "SELECT acctid FROM authdb.autsum"), ["12345678901"]);
}

#[test]
fn an_update_of_a_mapped_column_writes_the_programs_bytes() {
    let env = env("upd", true);
    let mut s = env.sess();
    assert_eq!(s.query("UPDATE authdb.autsum SET sum_limit = 25000.00, sum_count = 9").unwrap().tag, "UPDATE 1");
    assert_eq!(rows(&mut s, "SELECT sum_limit, sum_count FROM authdb.autsum"), ["25000.00|9"]);
    // The segment's bytes as a program reads them: 25000.00 is the digits 002500000 and sign C
    // in five packed bytes; the count is the halfword 9; other bytes are as written.
    let b = stored(&env);
    assert_eq!(&b[..6], &autsum()[..6]);
    assert_eq!(&b[22..27], &[0x00, 0x25, 0x00, 0x00, 0x0C], "25000.00 as packed digits 002500000 and sign C");
    assert_eq!(&b[27..29], &[0x00, 0x09]);
    assert_eq!(&b[29..33], &(-100000i32).to_be_bytes(), "bytes of fields the statement did not set are kept");
    assert_eq!(s.query("UPDATE authdb.autsum SET sum_total = -12").unwrap().tag, "UPDATE 1");
    assert_eq!(&stored(&env)[29..33], &(-12i32).to_be_bytes());
}

/// The segment's bytes, read by a program (GU).
fn stored(env: &Env) -> Vec<u8> {
    let eng = env.app.dli.as_ref().unwrap().engine();
    let mut p = eng.schedule("AUTUPD", Runtime::EBCDIC, Batch::default()).unwrap();
    let mut areas = vec![vec![0u8; 60], e(b"AUTSUM  ")];
    let c = eng.call(&mut p, &e(b"GU  "), 1, None, &mut areas, None).unwrap();
    assert_eq!(&c.status.0, b"  ");
    eng.commit(&mut p, true, None).unwrap();
    areas.swap_remove(0)
}

/// MASK and SENFLD of the user's PSB name fields of the copybook: the column shows the masked
/// text, a field outside the SENFLD list is no column, and a DL/I program reads the bytes as
/// stored (`stored`).
#[test]
fn a_view_masks_and_grants_mapped_columns() {
    // The MASK statement goes on in column 16 after the continuation character in column 72.
    let mask = format!("{:<71}X\n{:15}HOW=(PARTIAL,1)\n", "         MASK  DBDNAME=AUTHDB,SEGMENT=AUTSUM,FIELD=SUM-CUST-ID,", "");
    let psb = &format!(
        "         PCB   TYPE=DB,DBDNAME=AUTHDB,PROCOPT=G,KEYLEN=14
         SENSEG NAME=AUTSUM,PARENT=0
         SENFLD NAME=SUM-CUST-ID,START=7
         SENFLD NAME=SUM-STATUS,START=16
         SENSEG NAME=AUTDTL,PARENT=AUTSUM
         PSBGEN LANG=COBOL,PSBNAME=SQLVIEW
{mask}         ROWS  DBDNAME=AUTHDB,ALL=YES
         END
"
    );
    let env = env_with("maskgrant", true, psb);
    let mut s = env.sess();
    assert_eq!(rows(&mut s, "SELECT sum_cust_id, sum_status FROM authdb.autsum"), ["*2|O"]);
    assert!(s.query("SELECT sum_limit FROM authdb.autsum").is_err(), "outside SENFLD");
    assert_eq!(&stored(&env)[6..15], &e(b"000000042")[..], "the program reads the full value");
}
