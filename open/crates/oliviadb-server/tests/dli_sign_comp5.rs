// SPDX-License-Identifier: Apache-2.0
//! SIGN LEADING (OliviaDB/oliviadb#893) and COMP-5 (#894) through the server, in the `ascii-be`
//! runtime: the HTTP answer, the SQL columns and an SQL write. The bytes are what GnuCOBOL 3.2
//! (`cobc -std=ibm`, little-endian host) stores for these values; the fixtures are
//! `oliviadb-ops/tests/codegen_dli/flags`.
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
use std::path::Path;
use std::sync::Arc;

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=FLAGDB,PROCOPT=A,KEYLEN=2
         SENSEG NAME=FLAGS,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SQLVIEW
         ROWS  DBDNAME=FLAGDB,ALL=YES
         END
";

/// Key AB, A -123, B -12.50, D 120, E -2, F 513, G -5, H 120.
const RECORD: &[u8] = b"AB\x70\x30\x31\x32\x33\x70\x31\x32\x35\x30\x78\x00\xfe\xff\xff\xff\x01\x02\xfb\xff\xff\xff\xff\xff\xff\xff\x00\x7812345-+00120";

#[test]
fn sign_leading_and_comp_5_are_read_and_written_as_gnucobol_stores_them() {
    let d = std::env::temp_dir().join(format!("oliviadb-signcomp5-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let lib = d.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oliviadb-ops/tests/codegen_dli/flags");
    std::fs::copy(fx.join("dbd/FLAGDB.dbd"), lib.join("FLAGDB.dbd")).unwrap();
    std::fs::copy(fx.join("psb/FLAGP.psb"), lib.join("FLAGP.psb")).unwrap();
    std::fs::write(d.join("view.psb"), PSB).unwrap();
    let dbd = Dbd::parse(&std::fs::read_to_string(fx.join("dbd/FLAGDB.dbd")).unwrap()).unwrap();
    let mapping = Mapping::build(&[dbd], &[], &CopySource { dirs: vec![fx.join("cpy")], ..Default::default() }).unwrap();
    std::fs::write(d.join("mapping.json"), mapping.to_json().to_string()).unwrap();
    {
        let mut sys = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).unwrap();
        sys.load_library(&lib).unwrap();
        sys.map_database("FLAGDB", d.join("FLAGDB").to_str().unwrap()).unwrap();
        let mut p = sys.schedule("FLAGP", Runtime::ASCII_BE).unwrap();
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = RECORD.to_vec();
        assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[b"FLAGS   "]), Status::OK);
        p.terminate(&mut sys).unwrap();
    }
    let grants = HashMap::from([("batch".to_string(), vec!["FLAGP".to_string()])]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: lib,
        databases: vec![("FLAGDB".into(), d.join("FLAGDB"))],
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
    let answer = oliviadb_server::dli::handle(&app, &caller, "GET", "/v1/dli/FLAGDB/FLAGS", &BTreeMap::new()).unwrap().unwrap().1;
    let f = &answer["nodes"][0]["fields"];
    let shown: Vec<String> = ["A", "B", "D", "E", "F", "G", "H"].iter().map(|n| f[*n].to_string().trim_matches('"').to_string()).collect();
    assert_eq!(shown, ["-123", "-12.50", "120", "-2", "513", "-5", "120"], "{f}");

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
    assert_eq!(rows(&mut s, "SELECT a, b, d, e, f, g, h FROM flagdb.flags"), ["-123|-12.50|120|-2|513|-5|120"]);
    assert_eq!(s.query("UPDATE flagdb.flags SET a = 123, d = 513, e = 120").unwrap().tag, "UPDATE 1");

    // What a program reads: A positive (zone 3 in the first byte), D and E little-endian.
    let eng = app.dli.as_ref().unwrap().engine();
    let mut p = eng.schedule("FLAGP", Runtime::ASCII_BE, Batch::default()).unwrap();
    let mut areas = vec![vec![0u8; 42], b"FLAGS   ".to_vec()];
    let c = eng.call(&mut p, b"GU  ", 1, None, &mut areas, None).unwrap();
    assert_eq!(&c.status.0, b"  ");
    eng.commit(&mut p, true, None).unwrap();
    let mut want = RECORD.to_vec();
    want[2..7].copy_from_slice(b"00123");
    want[12..14].copy_from_slice(&[0x01, 0x02]);
    want[14..18].copy_from_slice(&[0x78, 0, 0, 0]);
    assert_eq!(areas[0], want);
    let _ = std::fs::remove_dir_all(&d);
}
