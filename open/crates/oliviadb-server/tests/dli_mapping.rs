// SPDX-License-Identifier: Apache-2.0
//! A DL/I database over the network API with the segment mapping of `oliviadb codegen java
//! --emit-json` (`dli.mapping`, docs/dli-codegen-java.md): the answer holds every field of the
//! copybook, not only the DBD's FIELD statements. The fixtures are those of the codegen test
//! (`oliviadb-ops/tests/codegen_dli`). The segments' bytes are written below by the storage rules
//! of the COBOL manuals (PACKED-DECIMAL: two digits to a byte, sign nibble C for plus, D for
//! minus; DISPLAY numerics one byte per digit; BINARY two's complement, big-endian); the expected
//! values are the numbers those bytes hold, never an earlier answer of the server.

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::to_ebcdic as e;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::wire::{self, op, route};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../oliviadb-ops/tests/codegen_dli")
}

const VIEW: &str = "         PCB   TYPE=DB,DBDNAME=AUTHDB,PROCOPT=G,KEYLEN=14
         SENSEG NAME=AUTSUM,PARENT=0
         SENSEG NAME=AUTDTL,PARENT=AUTSUM
         PSBGEN LANG=COBOL,PSBNAME=AUTVIEW
         ROWS  DBDNAME=AUTHDB,ALL=YES
         END
";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-dlimap-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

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

/// AUTDTL: key date 12345 and time 93000, kind C, amount -5.25, card text, merchant.
fn autdtl() -> Vec<u8> {
    let mut s = vec![0x12, 0x34, 0x5C, 0x00, 0x00, 0x93, 0x00, 0x0C];
    s.extend(e(b"C"));
    s.extend([0x00, 0x00, 0x00, 0x52, 0x5D]);
    s.extend(e(b"4111111122223333"));
    s.extend(e(format!("{:<30}", "CORNER SHOP").as_bytes()));
    s.resize(80, 0x40);
    s
}

/// A detail record of another kind: key date 12346, the kind byte `kind`, "WXYZ" over the card text.
fn autdtl_kind(kind: u8) -> Vec<u8> {
    let mut s = autdtl();
    s[2] = 0x6C;
    s[8] = e(&[kind])[0];
    s[14..18].copy_from_slice(&e(b"WXYZ"));
    s
}

fn load(dir: &Path) {
    let lib = dir.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::copy(fixtures().join("dbd/AUTHDB.dbd"), lib.join("AUTHDB.dbd")).unwrap();
    std::fs::copy(fixtures().join("psb/AUTUPD.psb"), lib.join("AUTUPD.psb")).unwrap();
    std::fs::write(dir.join("view.psb"), VIEW).unwrap();
    let mut sys = System::open(OsVfs::arc(), dir.join("system").to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&lib).unwrap();
    sys.map_database("AUTHDB", dir.join("AUTHDB").to_str().unwrap()).unwrap();
    let mut p = sys.schedule("AUTUPD", Runtime::EBCDIC).unwrap();
    let mut isrt = |sys: &mut System, io: &[u8], ssas: &[&[u8]]| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = io.to_vec();
        assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, ssas), Status::OK);
    };
    isrt(&mut sys, &autsum(), &[&e(b"AUTSUM  ")]);
    let q = [&e(b"AUTSUM  (ACCTID  = ")[..], &autsum()[..6], &e(b")")[..]].concat();
    isrt(&mut sys, &autdtl(), &[&q, &e(b"AUTDTL  ")]);
    // Kind X is selected by the second variant of the test's mapping, kind Z by no rule.
    for (n, kind) in [(1u8, b'X'), (2, b'Z')] {
        let mut rec = autdtl_kind(kind);
        rec[2] = 0x6C + 0x10 * n;
        isrt(&mut sys, &rec, &[&q, &e(b"AUTDTL  ")]);
    }
    p.terminate(&mut sys).unwrap();
}

fn config(dir: &Path, mapping: Option<PathBuf>) -> DliConfig {
    DliConfig {
        store: dir.join("system"),
        store_name: "system".into(),
        library: dir.join("library"),
        databases: vec![("AUTHDB".into(), dir.join("AUTHDB"))],
        runtime: Runtime::EBCDIC,
        tenant_views: vec![],
        views: vec![("reader".into(), dir.join("view.psb"))],
        randomizers: vec![],
        mapping,
        programs: None,
    }
}

fn app(dir: &Path, dli: Dli) -> Arc<App> {
    let mem = Arc::new(Memory::open(Config::new(dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let keys = vec![ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "t".into(), principal: "reader".into(), teams: vec![], profiles: vec![Profile::Read] },
        attrs: Default::default(),
        act_for: vec![],
    }];
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    Arc::new(a)
}

fn get(app: &App, path: &str) -> Value {
    let c = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "reader".into(), teams: vec![], profiles: vec![Profile::Read] },
        user: None,
        attrs: Default::default(),
        method: "api-key",
    };
    let q: BTreeMap<String, String> = BTreeMap::new();
    match oliviadb_server::dli::handle(app, &c, "GET", &format!("/v1/dli/{path}"), &q).unwrap() {
        Ok((200, v)) => v,
        other => panic!("{path}: {other:?}"),
    }
}

#[test]
fn the_answer_holds_every_field_of_the_copybook() {
    let d = tmp("fields");
    load(&d);
    let app = app(&d, Dli::open(&config(&d, Some(fixtures().join("expected/mapping.json")))).unwrap());
    let l = get(&app, "AUTHDB/AUTSUM");
    let n = &l["nodes"][0];
    let f = &n["fields"];
    assert_eq!(f["SUM-ACCT-ID"], "12345678901");
    assert_eq!(f["ACCTID"], "12345678901", "the DBD's name of the same bytes");
    assert_eq!(f["SUM-CUST-ID"], "42");
    assert_eq!(f["SUM-STATUS"], "O");
    assert_eq!((f["SUM-FLAG(1)"].clone(), f["SUM-FLAG(2)"].clone(), f["SUM-FLAG(3)"].clone()), (json!("A1"), json!("B2"), json!("C3")));
    assert_eq!(f["SUM-LIMIT"], "12345.67");
    assert_eq!(f["SUM-COUNT"], 7);
    assert_eq!(f["SUM-TOTAL"], -100000);
    // The child, by the path the listing gave: the group key's two items and the rest.
    let path = n["path"].as_str().unwrap().to_string();
    let c = get(&app, &format!("{path}/AUTDTL"));
    let g = &c["nodes"][0]["fields"];
    assert_eq!((g["DTL-DATE"].clone(), g["DTL-TIME"].clone()), (json!("12345"), json!("93000")));
    assert_eq!(g["DTL-KIND"], "C");
    assert_eq!(g["DTL-AMOUNT"], "-5.25");
    assert_eq!(g["DTL-CARD-TEXT"], "4111111122223333");
    assert_eq!(g["DTL-MERCHANT"], "CORNER SHOP");
    // A REDEFINES variant applies under a condition: this record's kind C selects it.
    assert_eq!((g["DTL-CARD-BIN"].clone(), g["DTL-CARD-REST"].clone()), (json!("411111"), json!("1122223333")));
    assert!(c["nodes"][0].get("unmatched_variant").is_none());
    let _ = std::fs::remove_dir_all(&d);
}

/// The SQL tables of the same databases take their columns from the same layouts (docs/sql.md,
/// "Columns come from the layout"): with the mapping, the copybook's fields; without it, the DBD's.
#[test]
fn sql_columns_are_the_copybooks_fields() {
    let names = |mapping: Option<PathBuf>, tag: &str| {
        let d = tmp(tag);
        load(&d);
        let dli = Dli::open(&config(&d, mapping)).unwrap();
        let src = dli.sql_source(&["AUTHDB"]).unwrap();
        let mut sys = src.system().lock().unwrap();
        let l = oliviadb_sql::model::column_layout(&src, &mut sys, "AUTHDB", "AUTSUM").unwrap();
        let v: Vec<String> = l.fields.iter().map(|f| f.name.clone()).collect();
        drop(sys);
        let _ = std::fs::remove_dir_all(&d);
        v
    };
    let with = names(Some(fixtures().join("expected/mapping.json")), "sqlmap");
    assert!(["SUM-CUST-ID", "SUM-LIMIT", "SUM-COUNT", "SUM-TOTAL"].iter().all(|n| with.iter().any(|w| w == n)), "{with:?}");
    assert_eq!(names(None, "sqlplain"), ["ACCTID"]);
}

#[test]
fn without_the_mapping_only_the_dbd_fields_are_shown() {
    let d = tmp("plain");
    load(&d);
    let app = app(&d, Dli::open(&config(&d, None)).unwrap());
    let l = get(&app, "AUTHDB/AUTSUM");
    let keys: Vec<&String> = l["nodes"][0]["fields"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["ACCTID"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_mapping_that_does_not_match_the_dbd_is_refused() {
    let d = tmp("stale");
    load(&d);
    let text = std::fs::read_to_string(fixtures().join("expected/mapping.json")).unwrap().replacen("\"bytes\": 60", "\"bytes\": 61", 1);
    std::fs::write(d.join("stale.json"), text).unwrap();
    let e = Dli::open(&config(&d, Some(d.join("stale.json")))).err().expect("refused");
    assert!(e.contains("AUTSUM") && e.contains("out of date"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The mapping of the fixture with a second variant of AUTDTL: DTL-ALT over the first four bytes
/// of the card text when DTL-KIND is X.
fn two_variants(dir: &Path) -> PathBuf {
    let mut m: Value = serde_json::from_str(&std::fs::read_to_string(fixtures().join("expected/mapping.json")).unwrap()).unwrap();
    let seg = m["databases"][0]["segments"].as_array_mut().unwrap().iter_mut().find(|s| s["name"] == "AUTDTL").unwrap();
    let mut alt = seg["fields"].as_array().unwrap().iter().find(|f| f["name"] == "DTL-CARD-BIN").unwrap().clone();
    alt["name"] = json!("DTL-ALT");
    alt["length"] = json!(4);
    alt["when"] = json!({"field": "DTL-KIND", "values": ["X"]});
    seg["fields"].as_array_mut().unwrap().push(alt);
    let p = dir.join("mapping2.json");
    std::fs::write(&p, serde_json::to_string(&m).unwrap()).unwrap();
    p
}

#[test]
fn the_variant_the_rule_selects_is_shown_and_a_value_no_rule_matches_says_so() {
    let d = tmp("variants");
    load(&d);
    let app = app(&d, Dli::open(&config(&d, Some(two_variants(&d)))).unwrap());
    let sum = get(&app, "AUTHDB/AUTSUM")["nodes"][0]["path"].as_str().unwrap().to_string();
    let l = get(&app, &format!("{sum}/AUTDTL"));
    let nodes = l["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3, "{l}");
    let kind = |k: &str| nodes.iter().find(|n| n["fields"]["DTL-KIND"] == k).unwrap();
    // C: the first variant.
    let c = kind("C");
    assert_eq!(c["fields"]["DTL-CARD-BIN"], "411111");
    assert!(c["fields"].get("DTL-ALT").is_none() && c.get("unmatched_variant").is_none(), "{c}");
    // X: the second.
    let x = kind("X");
    assert_eq!(x["fields"]["DTL-ALT"], "WXYZ");
    assert!(x["fields"].get("DTL-CARD-BIN").is_none() && x.get("unmatched_variant").is_none(), "{x}");
    // Z: no rule selects it: none of the variants' fields, and the answer says which value.
    let z = kind("Z");
    assert!(z["fields"].get("DTL-CARD-BIN").is_none() && z["fields"].get("DTL-ALT").is_none(), "{z}");
    assert_eq!(z["unmatched_variant"], json!({"DTL-KIND": "Z"}));
    let _ = std::fs::remove_dir_all(&d);
}

/// Over a real native connection (route 0x07): the list that holds a record whose discriminator
/// value no rule selects is refused with 422 `unmatched-variant` naming the segment and the
/// discriminator (a row has no place for the note HTTP gives), and a record a rule does select is
/// answered in rows as for any other read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unmatched_variant_is_refused_over_the_native_protocol() {
    let d = tmp("variants-wire");
    load(&d);
    let app = app(&d, Dli::open(&config(&d, Some(two_variants(&d)))).unwrap());
    let sum = get(&app, "AUTHDB/AUTSUM")["nodes"][0]["path"].as_str().unwrap().to_string();
    let l = get(&app, &format!("{sum}/AUTDTL"));
    let matched = l["nodes"].as_array().unwrap().iter().find(|n| n["fields"]["DTL-KIND"] == "C").unwrap()["path"].as_str().unwrap().to_string();
    let lst = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = lst.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), lst, None, wire::Limits::default(), false));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut buf = vec![];
    async fn recv(s: &mut tokio::net::TcpStream, buf: &mut Vec<u8>) -> wire::Frame {
        loop {
            if let Some((f, n)) = wire::parse(buf, 1 << 24).unwrap() {
                buf.drain(..n);
                return f;
            }
            let mut c = [0u8; 8192];
            let n = s.read(&mut c).await.unwrap();
            assert!(n > 0, "closed");
            buf.extend_from_slice(&c[..n]);
        }
    }
    let mut b = 1u16.to_be_bytes().to_vec();
    b.extend_from_slice(&1u16.to_be_bytes());
    wire::put_map(&mut b, &BTreeMap::new());
    s.write_all(&wire::frame(op::HELLO, 1, &b)).await.unwrap();
    assert_eq!(recv(&mut s, &mut buf).await.op, op::READY);
    let mut b = vec![];
    wire::put_lp(&mut b, b"token");
    wire::put_lp(&mut b, b"k");
    s.write_all(&wire::frame(op::AUTH, 1, &b)).await.unwrap();
    assert_eq!(recv(&mut s, &mut buf).await.op, op::AUTH_OK);
    let ask = |stream: u32, path: &str| {
        let mut b = vec![route::DLI];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &BTreeMap::new());
        wire::put_lp(&mut b, b"");
        wire::frame(op::REQUEST, stream, &b)
    };
    // The list holds the kind Z record: refused, naming the discriminator.
    s.write_all(&ask(3, &format!("{sum}/AUTDTL"))).await.unwrap();
    // The layout descriptor of the answer may come first; the error follows, and no row.
    let f = loop {
        let f = recv(&mut s, &mut buf).await;
        assert_ne!(f.op, op::ROWS, "a row was sent for an unmatched variant");
        if f.op == op::ERROR {
            break f;
        }
    };
    let body = String::from_utf8_lossy(&f.body).to_string();
    assert!(body.contains("unmatched-variant") && body.contains("DTL-KIND") && body.contains("422"), "{body}");
    // A record a rule selects is read in rows.
    s.write_all(&ask(5, &matched)).await.unwrap();
    loop {
        let f = recv(&mut s, &mut buf).await;
        assert_eq!(f.stream, 5);
        assert_ne!(f.op, op::ERROR, "{}", String::from_utf8_lossy(&f.body));
        if f.op == op::ROWS && f.flags & wire::F_MORE == 0 {
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A MASK of a mapped field in the view PSB: the card number shows its last four characters
/// over HTTP, the bytes under its other names (the REDEFINES parts) are masked too, and a DL/I
/// program on the same store still reads the full value (the PSB of the program grants it).
#[test]
fn a_view_masks_a_mapped_field_and_a_program_reads_the_full_value() {
    let d = tmp("mask");
    load(&d);
    // Column 72 holds the continuation character: the statement goes on in column 16.
    let mask = format!("{:<71}X\n{:15}HOW=(PARTIAL,4)\n", "         MASK  DBDNAME=AUTHDB,SEGMENT=AUTDTL,FIELD=DTL-CARD-TEXT,", "");
    let masked = VIEW.replace("         ROWS ", &format!("{mask}         ROWS "));
    std::fs::write(d.join("view.psb"), masked).unwrap();
    let app = app(&d, Dli::open(&config(&d, Some(fixtures().join("expected/mapping.json")))).unwrap());
    let sum = get(&app, "AUTHDB/AUTSUM")["nodes"][0]["path"].as_str().unwrap().to_string();
    let l = get(&app, &format!("{sum}/AUTDTL"));
    let n = l["nodes"].as_array().unwrap().iter().find(|n| n["fields"]["DTL-KIND"] == "C").unwrap();
    assert_eq!(n["fields"]["DTL-CARD-TEXT"], "************3333", "{n}");
    assert_eq!(n["fields"]["DTL-CARD-BIN"], "[masked]");
    assert_eq!(n["fields"]["DTL-MERCHANT"], "CORNER SHOP");
    // A program (PSB AUTUPD) reads the bytes as stored.
    let eng = app.dli.as_ref().unwrap().engine();
    let mut p = eng.schedule("AUTUPD", Runtime::EBCDIC, oliviadb_dli_serve::Batch::default()).unwrap();
    let mut areas = vec![vec![0u8; 80], e(b"AUTSUM  "), e(b"AUTDTL  ")];
    let c = eng.call(&mut p, &e(b"GU  "), 1, None, &mut areas, None).unwrap();
    assert_eq!(&c.status.0, b"  ");
    assert_eq!(&areas[0][8..9], &e(b"C"));
    assert_eq!(&areas[0][14..30], &e(b"4111111122223333")[..]);
    eng.commit(&mut p, true, None).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// SENFLD of a view PSB names a field of the copybook (the DBD declares only the keys): the view
/// shows those fields and no others. START= is the field's place in the segment as the PSB
/// source gives it (1-based); the view reads fields by name.
#[test]
fn a_view_grants_mapped_fields_by_senfld() {
    let d = tmp("senfld");
    load(&d);
    let view = "         PCB   TYPE=DB,DBDNAME=AUTHDB,PROCOPT=G,KEYLEN=14
         SENSEG NAME=AUTSUM,PARENT=0
         SENSEG NAME=AUTDTL,PARENT=AUTSUM
         SENFLD NAME=DTL-AMOUNT,START=10
         SENFLD NAME=DTL-MERCHANT,START=32
         PSBGEN LANG=COBOL,PSBNAME=AUTVIEW
         ROWS  DBDNAME=AUTHDB,ALL=YES
         END
";
    std::fs::write(d.join("view.psb"), view).unwrap();
    let app = app(&d, Dli::open(&config(&d, Some(fixtures().join("expected/mapping.json")))).unwrap());
    let sum = get(&app, "AUTHDB/AUTSUM")["nodes"][0]["path"].as_str().unwrap().to_string();
    let l = get(&app, &format!("{sum}/AUTDTL"));
    let n = l["nodes"].as_array().unwrap().iter().find(|n| n["fields"]["DTL-AMOUNT"] == "-5.25").unwrap();
    let mut names: Vec<&String> = n["fields"].as_object().unwrap().keys().collect();
    names.sort();
    assert_eq!(names, ["DTL-AMOUNT", "DTL-MERCHANT"], "{n}");
    assert_eq!(n["fields"]["DTL-MERCHANT"], "CORNER SHOP");
    let _ = std::fs::remove_dir_all(&d);
}

/// A copybook shorter than its segment (`"shorter": true`) leaves the mapping's `record_bytes`
/// below `bytes`: the check report says which bytes are in no field, without failing the check.
#[tokio::test(flavor = "multi_thread")]
async fn the_check_report_names_a_record_that_is_shorter_than_its_segment() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let d = tmp("short");
    load(&d);
    let text = std::fs::read_to_string(fixtures().join("expected/mapping.json")).unwrap();
    let mut m: Value = serde_json::from_str(&text).unwrap();
    for s in m["databases"][0]["segments"].as_array_mut().unwrap() {
        // AUTSUM is 60 bytes in the DBD; its record here ends at byte 58.
        s["record_bytes"] = if s["name"] == "AUTSUM" { json!(58) } else { s["bytes"].clone() };
    }
    std::fs::write(d.join("short.json"), serde_json::to_string(&m).unwrap()).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let identity = Identity { tenant: "t".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Admin] };
    let key = ApiKey { id: None, expires_ms: None, sha256: sha256(b"k"), identity, attrs: Default::default(), act_for: vec![] };
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(Dli::open(&config(&d, Some(d.join("short.json")))).unwrap()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(a), l, None));
    let mut conn = tokio::net::TcpStream::connect(at).await.unwrap();
    conn.write_all(b"GET /v1/admin/check HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Token k\r\n\r\n").await.unwrap();
    let mut data = String::new();
    conn.read_to_string(&mut data).await.unwrap();
    let v: Value = serde_json::from_str(data.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!((v["result"].as_str(), v["exit_code"].as_i64()), (Some("clean"), Some(0)), "{v}");
    let found: Vec<&Value> = v["findings"].as_array().unwrap().iter().filter(|f| f["code"] == "mapping").collect();
    assert_eq!(found.len(), 1, "{v}");
    assert_eq!((found[0]["severity"].as_str(), found[0]["database"].as_str()), (Some("info"), Some("AUTHDB")));
    let msg = found[0]["message"].as_str().unwrap();
    assert!(msg.contains("AUTSUM") && msg.contains("58") && msg.contains("60"), "{msg}");
    let _ = std::fs::remove_dir_all(&d);
}

/// `/metrics` names the options of every tree the server holds, the DL/I store's trees among
/// them (OliviaDB/oliviadb#472): the system's own and the one of each database mapped to a path
/// of its own. A DL/I store runs with 4 KiB data blocks (`oliviadb_dli::STORE_BLOCK_SIZE`) and,
/// unlike the memory trees, syncs its log itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_metrics_show_what_the_dli_trees_run_with() {
    let d = tmp("metrics");
    load(&d);
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let keys = vec![ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "t".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Admin] },
        attrs: Default::default(),
        act_for: vec![],
    }];
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(Dli::open(&config(&d, None)).unwrap()));
    let lst = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = lst.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(a), lst, None));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /metrics HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer k\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut m = String::new();
    s.read_to_string(&mut m).await.unwrap();
    for tree in ["dli", "dli/AUTHDB"] {
        assert!(m.contains(&format!("oliviadb_tree_block_size_bytes{{tree=\"{tree}\"}} 4096")), "{tree}: {m}");
        assert!(m.contains(&format!("oliviadb_tree_sync{{tree=\"{tree}\"}} 1")), "{tree}: {m}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
