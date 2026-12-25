// SPDX-License-Identifier: Apache-2.0
//! `SIGN ... SEPARATE` numbers through the server (OliviaDB/oliviadb#965): the HTTP answer, the
//! SQL columns and a checked SQL write. The bytes are what GnuCOBOL 3.2 (`cobc -std=ibm`) stores
//! for these values: the digits and the character `+` or `-`.
#![cfg(unix)]

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_serve::Batch;
use oliviadb_dli_view::mapping::{CopySource, Mapping};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::ProgramsConfig;
use oliviadb_server::sql::{SqlConfig, provider};
use oliviadb_server::{App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::Session;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SEPDB,PROCOPT=A,KEYLEN=2
         SENSEG NAME=SEPS,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SQLVIEW
         ROWS  DBDNAME=SEPDB,ALL=YES
         END
";

const DBD: &str = "         DBD   NAME=SEPDB,ACCESS=(HIDAM,VSAM)
         DATASET DD1=SEPDD
         SEGM  NAME=SEPS,PARENT=0,BYTES=14
         FIELD NAME=(K,SEQ,U),START=1,BYTES=2,TYPE=C
         DBDGEN
         FINISH
         END
";

const PROGRAM_PSB: &str = "         PCB   TYPE=DB,DBDNAME=SEPDB,PROCOPT=A,KEYLEN=2
         SENSEG NAME=SEPS,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SEPP
         END
";

const COPY: &str = "       05  K  PIC X(2).
       05  A  PIC S9(3)V99 SIGN TRAILING SEPARATE.
       05  B  PIC S9(5) SIGN LEADING SEPARATE.
";

/// Key AB, A -123.45, B 120.
const RECORD: &[u8] = b"AB12345-+00120";

#[test]
fn separate_signs_are_read_and_written_as_numbers() {
    let d = std::env::temp_dir().join(format!("oliviadb-signsep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let lib = d.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("SEPDB.dbd"), DBD).unwrap();
    std::fs::write(lib.join("SEPP.psb"), PROGRAM_PSB).unwrap();
    std::fs::create_dir_all(d.join("cpy")).unwrap();
    std::fs::write(d.join("cpy/SEPS.cpy"), COPY).unwrap();
    std::fs::write(d.join("view.psb"), PSB).unwrap();
    let dbd = Dbd::parse(DBD).unwrap();
    let mapping = Mapping::build(&[dbd], &[], &CopySource { dirs: vec![d.join("cpy")], ..Default::default() }).unwrap();
    std::fs::write(d.join("mapping.json"), mapping.to_json().to_string()).unwrap();
    {
        let mut sys = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).unwrap();
        sys.load_library(&lib).unwrap();
        sys.map_database("SEPDB", d.join("SEPDB").to_str().unwrap()).unwrap();
        let mut p = sys.schedule("SEPP", Runtime::ASCII_BE).unwrap();
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = RECORD.to_vec();
        assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[b"SEPS    "]), Status::OK);
        p.terminate(&mut sys).unwrap();
    }
    let grants = HashMap::from([("batch".to_string(), vec!["SEPP".to_string()])]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: lib,
        databases: vec![("SEPDB".into(), d.join("SEPDB"))],
        runtime: Runtime::ASCII_BE,
        views: vec![("reader".into(), d.join("view.psb"))],
        tenant_views: vec![],
        randomizers: vec![],
        mapping: Some(d.join("mapping.json")),
        programs: Some(ProgramsConfig { unix: None, lock_timeout: None, grants, ..Default::default() }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-s"))).unwrap());
    let identity = Identity { tenant: "t".into(), principal: "reader".into(), teams: vec![], profiles: vec![Profile::Read] };
    let keys = vec![ApiKey { id: None, expires_ms: None, sha256: sha256(b"k"), identity: identity.clone(), attrs: Default::default(), act_for: vec![] }];
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    let app = Arc::new(a);

    // HTTP.
    let caller = Caller { key_id: None, identity, user: None, attrs: Default::default(), method: "api-key" };
    let answer = oliviadb_server::dli::handle(&app, &caller, "GET", "/v1/dli/SEPDB/SEPS", &BTreeMap::new()).unwrap().unwrap().1;
    let f = &answer["nodes"][0]["fields"];
    let shown: Vec<String> = ["A", "B"].iter().map(|n| f[*n].to_string().trim_matches('"').to_string()).collect();
    assert_eq!(shown, ["-123.45", "120"], "{f}");

    // SQL, reads and a write.
    let sc = SqlConfig::from_json_at(
        &serde_json::json!({"listen": "127.0.0.1:0", "writes": true, "users": [{"name": "u", "password": "plain:change-me", "psb": "view.psb"}]}),
        &d,
    )
    .unwrap();
    let p = provider(&app, &sc).unwrap();
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut s = Session::with_data(tables, data, limits);
    let rows = |s: &mut Session, q: &str| -> Vec<String> {
        let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
        oliviadb_sql::server::text_rows(&rs).into_iter().map(|r| r.into_iter().map(|v| v.unwrap_or("NULL".into())).collect::<Vec<_>>().join("|")).collect()
    };
    assert_eq!(rows(&mut s, "SELECT a, b FROM sepdb.seps"), ["-123.45|120"]);
    // A value the item cannot hold is refused and nothing is written.
    for q in ["UPDATE sepdb.seps SET a = 1000.00", "UPDATE sepdb.seps SET b = 100000"] {
        assert!(s.query(q).is_err(), "{q}");
    }
    assert_eq!(rows(&mut s, "SELECT a, b FROM sepdb.seps"), ["-123.45|120"]);
    assert_eq!(s.query("UPDATE sepdb.seps SET a = 7.5, b = -42").unwrap().tag, "UPDATE 1");

    // What a program reads: A positive (zone 3 in the first byte), D and E little-endian.
    let eng = app.dli.as_ref().unwrap().engine();
    let mut p = eng.schedule("SEPP", Runtime::ASCII_BE, Batch::default()).unwrap();
    let mut areas = vec![vec![0u8; 14], b"SEPS    ".to_vec()];
    let c = eng.call(&mut p, b"GU  ", 1, None, &mut areas, None).unwrap();
    assert_eq!(&c.status.0, b"  ");
    eng.commit(&mut p, true, None).unwrap();
    assert_eq!(areas[0], b"AB00750+-00042");
    let _ = std::fs::remove_dir_all(&d);
}
