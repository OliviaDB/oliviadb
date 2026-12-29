// SPDX-License-Identifier: Apache-2.0
//! DL/I bulk export, bulk load and `ims-unload` format round trips over the native protocol
//! (`ADMIN_BULK`), HTTP (`/v1/admin/bulk/*`) and MCP (`admin_bulk_*`):
//! - round trip of a 3-level hierarchy with unkeyed and duplicate-key twins,
//! - rights and masks (PROCOPT, SENSEG, SENFLD, MASK, ROWS),
//! - resume after an interruption (export snapshot + load checkpoint mid-twin-chain),
//! - throughput measurement (`dli_bulk_throughput`, `--ignored --nocapture`).

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::ebcdic::{Charset, to_ebcdic as e};
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_view::unload::{UnloadReader, UnloadWriter, ndjson_to_unload, ordinal, unload_to_ndjson};
use oliviadb_mcp::{Core, HostTools, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=30
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         FIELD NAME=PRICE,BYTES=4,START=21,TYPE=P
         FIELD NAME=QTY,BYTES=2,START=25,TYPE=H
         FIELD NAME=FLAGS,BYTES=2,START=27,TYPE=X
         FIELD NAME=BRANCH,BYTES=2,START=29,TYPE=C
         SEGM  NAME=STOCK,PARENT=PART,BYTES=11
         FIELD NAME=(LOC,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=ONHAND,BYTES=3,START=5,TYPE=P
         FIELD NAME=COST,BYTES=4,START=8,TYPE=F
         SEGM  NAME=NOTE,PARENT=PART,BYTES=10
         FIELD NAME=TEXT,BYTES=10,START=1,TYPE=C
         SEGM  NAME=TAG,PARENT=NOTE,BYTES=8
         FIELD NAME=(CODE,SEQ,M),BYTES=4,START=1,TYPE=C
         FIELD NAME=VAL,BYTES=4,START=5,TYPE=C
         DBDGEN
         FINISH
         END
";

const SEED_PSB: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         SENSEG NAME=TAG,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";

const VIEW_FULL_RW: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         SENSEG NAME=TAG,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=FULLRW
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
";

const VIEW_READONLY: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         SENSEG NAME=TAG,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=READONLY
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
";

const VIEW_WRITEONLY: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=I,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         SENSEG NAME=TAG,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=WRONLY
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
";

const VIEW_MASKED_DESC: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         SENSEG NAME=TAG,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=MASKDESC
         ROWS  DBDNAME=PARTDB,ALL=YES
         MASK  DBDNAME=PARTDB,SEGMENT=PART,FIELD=DESC,HOW=(PARTIAL,2)
         END
";

const VIEW_MASKED_PRICE: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=MASKPR
         ROWS  DBDNAME=PARTDB,ALL=YES
         MASK  DBDNAME=PARTDB,SEGMENT=PART,FIELD=PRICE,HOW=REDACT
         END
";

const VIEW_MASKED_KEY: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=MASKKEY
         ROWS  DBDNAME=PARTDB,ALL=YES
         MASK  DBDNAME=PARTDB,SEGMENT=PART,FIELD=PARTNO,HOW=(PARTIAL,2)
         END
";

const VIEW_SENFLD: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENFLD NAME=PARTNO,START=1
         SENFLD NAME=DESC,START=9
         SENFLD NAME=PRICE,START=21
         SENFLD NAME=BRANCH,START=29
         PSBGEN LANG=COBOL,PSBNAME=SENFLDV
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
";

fn view_branch_rw() -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=BRANRW
{:<71}X
               VALUE=$USER.BRANCH
         END
",
        "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=BRANCH,OP=EQ,"
    )
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-dli-bulk-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn part(no: &str, desc: &[u8], price: [u8; 4], qty: i16, flags: [u8; 2], branch: &str) -> Vec<u8> {
    let mut s = e(format!("{no:<8}").as_bytes());
    let mut d = desc.to_vec();
    d.resize(12, 0x40);
    s.extend(d);
    s.extend(price);
    s.extend(qty.to_be_bytes());
    s.extend(flags);
    s.extend(e(format!("{branch:<2}").as_bytes()));
    s
}

fn stock(loc: &str, onhand: [u8; 3], cost: i32) -> Vec<u8> {
    let mut s = e(loc.as_bytes());
    s.extend(onhand);
    s.extend(cost.to_be_bytes());
    s
}

fn tag(code: &str, val: &str) -> Vec<u8> {
    e(format!("{code:<4}{val:<4}").as_bytes())
}

/// `own_store`: the database in a store of its own (else in the system store).
fn setup_store_with(dir: &Path, seed: bool, own_store: bool) -> DliConfig {
    let lib = dir.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("PARTDB.dbd"), DBD).unwrap();
    std::fs::write(lib.join("PARTLOAD.psb"), SEED_PSB).unwrap();
    std::fs::write(dir.join("full_rw.psb"), VIEW_FULL_RW).unwrap();
    std::fs::write(dir.join("readonly.psb"), VIEW_READONLY).unwrap();
    std::fs::write(dir.join("writeonly.psb"), VIEW_WRITEONLY).unwrap();
    std::fs::write(dir.join("masked_desc.psb"), VIEW_MASKED_DESC).unwrap();
    std::fs::write(dir.join("masked_price.psb"), VIEW_MASKED_PRICE).unwrap();
    std::fs::write(dir.join("masked_key.psb"), VIEW_MASKED_KEY).unwrap();
    std::fs::write(dir.join("senfld.psb"), VIEW_SENFLD).unwrap();
    std::fs::write(dir.join("branch_rw.psb"), view_branch_rw()).unwrap();

    let mut sys = System::open(OsVfs::arc(), dir.join("system").to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&lib).unwrap();
    if own_store {
        sys.map_database("PARTDB", dir.join("PARTDB").to_str().unwrap()).unwrap();
    }
    if seed {
        let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
        let mut isrt = |sys: &mut System, io: &[u8], ssas: &[&[u8]]| {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
            p.init_mask(PcbRef::Db(0), &mut m);
            let mut io = io.to_vec();
            assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, ssas), Status::OK);
        };
        let p1 = part("P001", &e(b"WIDGET"), [0x00, 0x01, 0x25, 0x0C], 7, [0xAB, 0x01], "N");
        isrt(&mut sys, &p1, &[&e(b"PART     ")]);
        let q1 = [&e(b"PART    (PARTNO  = ")[..], &p1[..8], &e(b")")[..]].concat();
        isrt(&mut sys, &stock("L001", [0x00, 0x04, 0x2C], 900), &[&q1, &e(b"STOCK    ")]);
        isrt(&mut sys, &stock("L002", [0x00, 0x00, 0x3D], -12), &[&q1, &e(b"STOCK    ")]);
        isrt(&mut sys, &e(b"FIRST     "), &[&q1, &e(b"NOTE     ")]);
        isrt(&mut sys, &tag("T1", "AA"), &[&q1, &e(b"NOTE     "), &e(b"TAG      ")]);
        isrt(&mut sys, &tag("T1", "BB"), &[&q1, &e(b"NOTE     "), &e(b"TAG      ")]);
        isrt(&mut sys, &e(b"SECOND    "), &[&q1, &e(b"NOTE     ")]);
        // Current position after ISRT of SECOND is NOTE/~02: an unqualified TAG inserts under it.
        isrt(&mut sys, &tag("T2", "CC"), &[&e(b"TAG      ")]);
        // Non-packed price and control-char description on branch S.
        let p2 = part("P002", &[0xC1, 0x05, 0xC2], [0xFF, 0xFF, 0xFF, 0xFF], -1, [0x00, 0xFF], "S");
        isrt(&mut sys, &p2, &[&e(b"PART     ")]);
        let q2 = [&e(b"PART    (PARTNO  = ")[..], &p2[..8], &e(b")")[..]].concat();
        isrt(&mut sys, &stock("L009", [0x00, 0x00, 0x5C], 50), &[&q2, &e(b"STOCK    ")]);
        p.terminate(&mut sys).unwrap();
    }
    DliConfig {
        store: dir.join("system"),
        store_name: "system".into(),
        library: lib,
        databases: if own_store { vec![("PARTDB".into(), dir.join("PARTDB"))] } else { vec![] },
        runtime: Runtime::EBCDIC,
        tenant_views: vec![],
        views: vec![
            ("full_rw".into(), dir.join("full_rw.psb")),
            ("readonly".into(), dir.join("readonly.psb")),
            ("writeonly".into(), dir.join("writeonly.psb")),
            ("masked_desc".into(), dir.join("masked_desc.psb")),
            ("masked_price".into(), dir.join("masked_price.psb")),
            ("masked_key".into(), dir.join("masked_key.psb")),
            ("senfld".into(), dir.join("senfld.psb")),
            ("branch_rw".into(), dir.join("branch_rw.psb")),
        ],
        randomizers: vec![],
        mapping: None,
        programs: None,
    }
}

fn build_app(dir: &Path, seed: bool) -> Arc<App> {
    build_app_with(dir, seed, true)
}

fn build_app_with(dir: &Path, seed: bool, own_store: bool) -> Arc<App> {
    app_of(dir, setup_store_with(dir, seed, own_store))
}

fn app_of(dir: &Path, cfg: DliConfig) -> Arc<App> {
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let key = |label: &str, principal: &str, profiles: Vec<Profile>, attrs: &[(&str, &str)]| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(label.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        act_for: vec![],
    };
    let all = vec![Profile::Read, Profile::Memory, Profile::Admin];
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-full", "full_rw", all.clone(), &[]),
            key("k-ro", "readonly", all.clone(), &[]),
            key("k-wo", "writeonly", all.clone(), &[]),
            key("k-mdesc", "masked_desc", all.clone(), &[]),
            key("k-mprice", "masked_price", all.clone(), &[]),
            key("k-mkey", "masked_key", all.clone(), &[]),
            key("k-senfld", "senfld", all.clone(), &[]),
            key("k-branch", "branch_rw", all.clone(), &[("branch", "N")]),
            key("k-noadmin", "full_rw", vec![Profile::Read, Profile::Memory], &[]),
            key("k-nomem", "full_rw", vec![Profile::Read, Profile::Admin], &[]),
            key("k-noview", "nobody", all, &[]),
        ],
    };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    app.dli = Some(Arc::new(dli));
    Arc::new(app)
}

async fn start_native(app: Arc<App>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, Limits::default(), false));
    a
}

fn answer(f: &Frame) -> (u16, Vec<u8>) {
    let mut r = wire::Rd::new(&f.body);
    let st = r.u16().unwrap();
    (st, r.lp().unwrap().to_vec())
}

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn ready_as(a: std::net::SocketAddr, label: &str) -> Client {
        let mut c = Client { s: TcpStream::connect(a).await.unwrap(), buf: vec![] };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &BTreeMap::new());
        c.s.write_all(&wire::frame(op::HELLO, 1, &b)).await.unwrap();
        assert_eq!(c.recv().await.unwrap().op, op::READY);
        let mut ab = vec![];
        wire::put_lp(&mut ab, b"token");
        wire::put_lp(&mut ab, label.as_bytes());
        c.s.write_all(&wire::frame(op::AUTH, 1, &ab)).await.unwrap();
        assert_eq!(c.recv().await.unwrap().op, op::AUTH_OK);
        c
    }
    async fn recv(&mut self) -> Option<Frame> {
        loop {
            if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                self.buf.drain(..n);
                return Some(f);
            }
            let mut chunk = [0u8; 8192];
            match self.s.read(&mut chunk).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }
    async fn call(&mut self, method: &str, what: &str, q: &[(&str, &str)], body: &Value, want: u16) -> Value {
        let mut q = q.to_vec();
        q.push(("method", method));
        let body_bytes = if body.is_null() { vec![] } else { body.to_string().into_bytes() };
        let mut b = vec![route::ADMIN_BULK];
        wire::put_lp(&mut b, what.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        wire::put_lp(&mut b, &body_bytes);
        self.s.write_all(&wire::frame(op::REQUEST, 1, &b)).await.unwrap();
        let f = self.recv().await.unwrap();
        let (st, raw) = answer(&f);
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(st, want, "{v}");
        v
    }
}

/// OliviaDB/oliviadb#436: `GET /v1/admin/check` (native `ADMIN_CHECK`) of a server with a `dli`
/// section reports the DL/I database with its record locality, beside the server's own trees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_admin_check_reports_the_dli_databases() {
    let dir = tmp("admin-check");
    let app = build_app(&dir, true);
    let addr = start_native(app.clone()).await;
    let mut c = Client::ready_as(addr, "k-full").await;
    let mut b = vec![route::ADMIN_CHECK];
    wire::put_lp(&mut b, b"");
    wire::put_map(&mut b, &BTreeMap::new());
    wire::put_lp(&mut b, b"");
    c.s.write_all(&wire::frame(op::REQUEST, 1, &b)).await.unwrap();
    let (st, raw) = answer(&c.recv().await.unwrap());
    let v: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(st, 200, "{v}");
    let dbs = v["databases"].as_array().unwrap();
    assert_eq!(dbs.len(), 1, "{v}");
    assert_eq!(dbs[0]["name"], "PARTDB");
    assert_eq!(dbs[0]["segments"], 10);
    assert!(dbs[0]["locality"]["records"].as_u64().unwrap() > 0, "{v}");
    // The server's three trees and the DL/I store are listed together.
    assert!(v["stores"].as_array().unwrap().len() >= 4, "{v}");
    assert_eq!(v["result"], "clean", "{v}");
}

async fn export_all(c: &mut Client, path: &str, limit: usize) -> (Vec<Value>, String) {
    let mut all = vec![];
    let mut after: Option<String> = None;
    let mut as_of: Option<String> = None;
    let lim = limit.to_string();
    loop {
        let mut q = vec![("kind", "dli"), ("path", path), ("limit", lim.as_str())];
        if let Some(v) = &as_of {
            q.push(("as_of", v.as_str()));
        }
        if let Some(v) = &after {
            q.push(("after", v.as_str()));
        }
        let p = c.call("GET", "export", &q, &Value::Null, 200).await;
        if as_of.is_none() {
            as_of = Some(p["version"].to_string().trim_matches('"').to_string());
        }
        all.extend(p["records"].as_array().unwrap().iter().cloned());
        match p["next"].as_str() {
            Some(n) => after = Some(n.to_string()),
            None => break,
        }
    }
    (all, as_of.unwrap())
}

const SRC: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_round_trip_hierarchy_with_twins() {
    let src_dir = tmp("rt-src");
    let dst_dir = tmp("rt-dst");
    let src_app = build_app(&src_dir, true);
    let dst_app = build_app(&dst_dir, false);
    let src_addr = start_native(src_app.clone()).await;
    let dst_addr = start_native(dst_app.clone()).await;

    // Ground-truth HDBUNL01 from System::export_database on the source store.
    let mut expected_unl = vec![];
    {
        let mut sys = src_app.dli.as_ref().unwrap().engine().system().lock().unwrap();
        assert_eq!(sys.export_database("PARTDB", &mut expected_unl).unwrap(), 10);
    }

    // Export whole DB in tiny pages of 2 (splitting right across unkeyed & duplicate-key twins)
    // and insert a late root after page 1 to verify snapshot isolation.
    let mut sc = Client::ready_as(src_addr, "k-full").await;
    let p1 = sc.call("GET", "export", &[("kind", "dli"), ("path", "PARTDB"), ("limit", "2")], &Value::Null, 200).await;
    let version = p1["version"].to_string().trim_matches('"').to_string();
    let mut after = p1["next"].as_str().unwrap().to_string();
    let mut exported: Vec<Value> = p1["records"].as_array().unwrap().clone();
    assert_eq!(exported.len(), 2);

    // Concurrent write after page 1 must NOT appear in the fixed-version export.
    let late = json!({"path":"PARTDB/PART/P000","fields":{"PARTNO":"P000","DESC":"LATE","PRICE":"1","QTY":1,"FLAGS":"0000","BRANCH":"N"}});
    sc.call("POST", "load", &[], &json!({"kind":"dli","job":"late","source":SRC,"offset":"0","records":[late]}), 200).await;

    loop {
        let p =
            sc.call("GET", "export", &[("kind", "dli"), ("path", "PARTDB"), ("limit", "2"), ("as_of", &version), ("after", &after)], &Value::Null, 200).await;
        exported.extend(p["records"].as_array().unwrap().iter().cloned());
        match p["next"].as_str() {
            Some(n) => after = n.to_string(),
            None => break,
        }
    }
    assert_eq!(exported.len(), 10);
    let paths: Vec<&str> = exported.iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(
        paths,
        [
            "PARTDB/PART/P001",
            "PARTDB/PART/P001/STOCK/L001",
            "PARTDB/PART/P001/STOCK/L002",
            "PARTDB/PART/P001/NOTE/~01",
            "PARTDB/PART/P001/NOTE/~01/TAG/T1~01",
            "PARTDB/PART/P001/NOTE/~01/TAG/T1~02",
            "PARTDB/PART/P001/NOTE/~02",
            "PARTDB/PART/P001/NOTE/~02/TAG/T2~01",
            "PARTDB/PART/P002",
            "PARTDB/PART/P002/STOCK/L009",
        ]
    );

    // Convert bulk records -> HDBUNL01 and check byte-for-byte identity with System::export_database.
    let dbd = Dbd::parse(DBD).unwrap();
    let mut unl_bytes = vec![];
    {
        let mut w = UnloadWriter::new(&dbd, Runtime::EBCDIC, &mut unl_bytes).unwrap();
        for r in &exported {
            w.write_record(r["path"].as_str().unwrap(), r["fields"].as_object().unwrap(), true).unwrap();
        }
        assert_eq!(w.finish().unwrap(), 10);
    }
    assert_eq!(unl_bytes, expected_unl, "bulk export -> HDBUNL01 must match System::export_database byte for byte");

    // Read back from HDBUNL01 -> bulk records and load into the fresh target server in batches of 3.
    let decoded: Vec<Value> = UnloadReader::new(&dbd, Runtime::EBCDIC, Cursor::new(&unl_bytes))
        .unwrap()
        .map(|r| {
            let (p, f) = r.unwrap();
            json!({"path": p, "fields": f})
        })
        .collect();
    assert_eq!(decoded, exported);

    let mut dc = Client::ready_as(dst_addr, "k-full").await;
    assert_eq!(dc.call("GET", "load", &[("kind", "dli"), ("job", "rt"), ("source", SRC)], &Value::Null, 200).await["next"], "0");
    let mut off = 0usize;
    for chunk in decoded.chunks(3) {
        let r = dc.call("POST", "load", &[], &json!({"kind":"dli","job":"rt","source":SRC,"offset":off.to_string(),"records":chunk}), 200).await;
        off += chunk.len();
        assert_eq!(r, json!({"next": off.to_string(), "replayed": false}));
    }

    // Target store unload matches source byte for byte, and storage check is clean!
    let mut dst_unl = vec![];
    {
        let mut sys = dst_app.dli.as_ref().unwrap().engine().system().lock().unwrap();
        assert_eq!(sys.export_database("PARTDB", &mut dst_unl).unwrap(), 10);
        let rep = sys.check(u64::MAX, Charset::Ebcdic).unwrap();
        assert!(rep.findings.is_empty(), "check findings: {:?}", rep.findings);
    }
    assert_eq!(dst_unl, expected_unl);

    // MCP tools also work for kind=dli load status and export.
    let full_caller = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "full_rw".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let mcp_tools = oliviadb_server::mcp::DataTools::new(&dst_app, &full_caller).unwrap();
    let names: Vec<String> = mcp_tools.catalogue().into_iter().map(|(_, t)| t["name"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"admin_bulk_load_status".to_string()), "{names:?}");
    assert!(names.contains(&"admin_bulk_load_batch".to_string()), "{names:?}");
    let status = mcp_tools.call("admin_bulk_load_status", &json!({"kind":"dli","job":"rt","source":SRC})).unwrap().unwrap();
    assert_eq!(status["next"], "10");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_honours_rights_and_masks() {
    let dir = tmp("rights");
    let app = build_app(&dir, true);
    let addr = start_native(app).await;
    let dbd = Dbd::parse(DBD).unwrap();

    let new_n = json!({"path":"PARTDB/PART/P010","fields":{"PARTNO":"P010","DESC":"NEWN","PRICE":"10","QTY":1,"FLAGS":"0001","BRANCH":"N"}});
    let new_s = json!({"path":"PARTDB/PART/P011","fields":{"PARTNO":"P011","DESC":"NEWS","PRICE":"10","QTY":1,"FLAGS":"0001","BRANCH":"S"}});

    // Scope checks: missing admin or memory or view PSB.
    Client::ready_as(addr, "k-noadmin").await.call("GET", "export", &[("kind", "dli"), ("path", "PARTDB")], &Value::Null, 403).await;
    Client::ready_as(addr, "k-noadmin").await.call("GET", "load", &[("kind", "dli"), ("job", "j"), ("source", SRC)], &Value::Null, 403).await;
    Client::ready_as(addr, "k-nomem").await.call("POST", "load", &[], &json!({"kind":"dli","job":"j","source":SRC,"offset":"0","records":[new_n]}), 403).await;
    Client::ready_as(addr, "k-noview").await.call("GET", "load", &[("kind", "dli"), ("job", "j"), ("source", SRC)], &Value::Null, 403).await;

    // Read-only view (PROCOPT=G): can export, refused 403 on load.
    let mut ro = Client::ready_as(addr, "k-ro").await;
    let (recs, _) = export_all(&mut ro, "PARTDB", 16).await;
    assert_eq!(recs.len(), 10);
    ro.call("POST", "load", &[], &json!({"kind":"dli","job":"ro","source":SRC,"offset":"0","records":[new_n]}), 403).await;

    // Insert-only view (PROCOPT=I): refused 403 on export, allowed on load.
    let mut wo = Client::ready_as(addr, "k-wo").await;
    wo.call("GET", "export", &[("kind", "dli"), ("path", "PARTDB")], &Value::Null, 403).await;
    wo.call("POST", "load", &[], &json!({"kind":"dli","job":"wo","source":SRC,"offset":"0","records":[new_n]}), 200).await;

    // Masked DESC (PARTIAL,2): export masks DESC; P001 ("WIDGET" -> "****ET", 6 <= 12 bytes)
    // converts cleanly to HDBUNL01 with masked chars (never leaking "WIDGET"), while P002's
    // non-printable x:... text masked to 26 chars (> 12-byte C field) is refused naming PART.DESC;
    // load is refused 403 because DESC is masked.
    let mut md = Client::ready_as(addr, "k-mdesc").await;
    let (mrecs, _) = export_all(&mut md, "PARTDB", 16).await;
    let p1 = mrecs.iter().find(|r| r["path"] == "PARTDB/PART/P001").unwrap();
    assert_eq!(p1["fields"]["DESC"], "****ET");
    let mut masked_unl = vec![];
    let mut w = UnloadWriter::new(&dbd, Runtime::EBCDIC, &mut masked_unl).unwrap();
    for r in mrecs.iter().filter(|r| !r["path"].as_str().unwrap().contains("P002")) {
        w.write_record(r["path"].as_str().unwrap(), r["fields"].as_object().unwrap(), false).unwrap();
    }
    w.finish().unwrap();
    // Unmasked EBCDIC "WIDGET" must never appear in the exported unload file.
    assert!(!masked_unl.windows(6).any(|w| w == e(b"WIDGET").as_slice()));
    assert!(masked_unl.windows(6).any(|w| w == e(b"****ET").as_slice()));
    let p2 = mrecs.iter().find(|r| r["path"] == "PARTDB/PART/P002").unwrap();
    let mut w2 = UnloadWriter::new(&dbd, Runtime::EBCDIC, Vec::new()).unwrap();
    let err = w2.write_record(p2["path"].as_str().unwrap(), p2["fields"].as_object().unwrap(), false).unwrap_err();
    assert!(err.contains("PART.DESC"), "{err}");
    md.call("POST", "load", &[], &json!({"kind":"dli","job":"md","source":SRC,"offset":"0","records":[new_s]}), 403).await;

    // Masked numeric field (PRICE REDACT): export returns "[masked]"; converting to ims-unload
    // refuses naming PART.PRICE rather than writing fabricated zeros.
    let mut mp = Client::ready_as(addr, "k-mprice").await;
    let (mprecs, _) = export_all(&mut mp, "PARTDB", 16).await;
    assert_eq!(mprecs[0]["fields"]["PRICE"], "[masked]");
    let mut w = UnloadWriter::new(&dbd, Runtime::EBCDIC, Vec::new()).unwrap();
    let err = w.write_record(mprecs[0]["path"].as_str().unwrap(), mprecs[0]["fields"].as_object().unwrap(), false).unwrap_err();
    assert!(err.contains("PART.PRICE"), "{err}");

    // Masked key field: export refused 403.
    Client::ready_as(addr, "k-mkey").await.call("GET", "export", &[("kind", "dli"), ("path", "PARTDB")], &Value::Null, 403).await;

    // SENFLD hides QTY and FLAGS: export omits them; load refused 403.
    let mut sf = Client::ready_as(addr, "k-senfld").await;
    let (sfrecs, _) = export_all(&mut sf, "PARTDB", 16).await;
    let sf_p1 = sfrecs.iter().find(|r| r["path"] == "PARTDB/PART/P001").unwrap();
    assert!(sf_p1["fields"].get("QTY").is_none() && sf_p1["fields"].get("FLAGS").is_none());
    sf.call("POST", "load", &[], &json!({"kind":"dli","job":"sf","source":SRC,"offset":"0","records":[new_s]}), 403).await;

    // ROWS predicate (branch=N): export returns only branch N parts & sensitive STOCK children;
    // load refuses branch S (403) and admits branch N (200).
    let mut br = Client::ready_as(addr, "k-branch").await;
    let (brecs, _) = export_all(&mut br, "PARTDB", 16).await;
    assert!(brecs.iter().all(|r| !r["path"].as_str().unwrap().contains("P002")));
    assert!(brecs.iter().all(|r| !r["path"].as_str().unwrap().contains("/NOTE/")));
    br.call("POST", "load", &[], &json!({"kind":"dli","job":"br","source":SRC,"offset":"0","records":[new_s]}), 403).await;
    let ok_n = json!({"path":"PARTDB/PART/P012","fields":{"PARTNO":"P012","DESC":"OKN","PRICE":"10","QTY":1,"FLAGS":"0001","BRANCH":"N"}});
    br.call("POST", "load", &[], &json!({"kind":"dli","job":"br","source":SRC,"offset":"0","records":[ok_n]}), 200).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_resume_after_interruption() {
    let src_dir = tmp("res-src");
    let dst_dir = tmp("res-dst");
    let src_app = build_app(&src_dir, true);
    let dst_app = build_app(&dst_dir, false);
    let src_addr = start_native(src_app.clone()).await;
    let dst_addr = start_native(dst_app.clone()).await;

    let mut sc = Client::ready_as(src_addr, "k-full").await;
    let (all, _) = export_all(&mut sc, "PARTDB", 16).await;
    assert_eq!(all.len(), 10);

    let mut dc = Client::ready_as(dst_addr, "k-full").await;
    // Batch 1 stops mid-twin-chain (after NOTE/~01 and TAG/T1~01, before TAG/T1~02 and NOTE/~02).
    let b1 = json!({"kind":"dli","job":"resume-job","source":SRC,"offset":"0","records":all[..5]});
    assert_eq!(dc.call("POST", "load", &[], &b1, 200).await, json!({"next":"5","replayed":false}));

    // Simulate lost reply: re-sending batch 1 is acknowledged without duplicating twins.
    assert_eq!(dc.call("POST", "load", &[], &b1, 200).await, json!({"next":"5","replayed":true}));
    assert_eq!(dc.call("GET", "load", &[("kind", "dli"), ("job", "resume-job"), ("source", SRC)], &Value::Null, 200).await["next"], "5");

    // Different input hash under same job -> 409; gap offset -> 409; duplicate segment -> 409; missing parent -> 409.
    let other_src = "f".repeat(64);
    dc.call("POST", "load", &[], &json!({"kind":"dli","job":"resume-job","source":other_src,"offset":"5","records":all[5..6]}), 409).await;
    dc.call("POST", "load", &[], &json!({"kind":"dli","job":"resume-job","source":SRC,"offset":"7","records":all[7..8]}), 409).await;
    dc.call("POST", "load", &[], &json!({"kind":"dli","job":"resume-job","source":SRC,"offset":"5","records":[all[5].clone(), all[0].clone()]}), 409).await;
    let orphan = json!({"path":"PARTDB/PART/NOPE/STOCK/L001","fields":{"LOC":"L001","ONHAND":"1","COST":1}});
    dc.call("POST", "load", &[], &json!({"kind":"dli","job":"resume-job","source":SRC,"offset":"5","records":[orphan]}), 409).await;
    // Checkpoint did not move after refused batches.
    assert_eq!(dc.call("GET", "load", &[("kind", "dli"), ("job", "resume-job"), ("source", SRC)], &Value::Null, 200).await["next"], "5");

    // Resume on a fresh connection from offset 5 right in the middle of the TAG twin chain!
    let mut dc2 = Client::ready_as(dst_addr, "k-full").await;
    let b2 = json!({"kind":"dli","job":"resume-job","source":SRC,"offset":"5","records":all[5..]});
    assert_eq!(dc2.call("POST", "load", &[], &b2, 200).await, json!({"next":"10","replayed":false}));

    let (mut src_unl, mut dst_unl) = (vec![], vec![]);
    src_app.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut src_unl).unwrap();
    dst_app.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut dst_unl).unwrap();
    assert_eq!(dst_unl, src_unl);
}

/// `sync: false` (spec/operational-utilities.md, bulk load): a batch of a database in the system
/// store is committed without a log sync, the batch that follows with `sync` (or the same
/// batch sent again) makes everything before it durable, the data are what a synced load gives,
/// and a database in a store of its own is always synced (its two-phase commit keeps the
/// order of its syncs). Counted at the log: `Stats::log_syncs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_sync_false_leaves_the_log_sync_to_a_later_batch() {
    let src_dir = tmp("syn-src");
    let src_app = build_app(&src_dir, true);
    let src_addr = start_native(src_app.clone()).await;
    let mut sc = Client::ready_as(src_addr, "k-full").await;
    let (all, _) = export_all(&mut sc, "PARTDB", 16).await;
    assert_eq!(all.len(), 10);

    let dir = tmp("syn-dst");
    let app = build_app_with(&dir, false, false);
    let addr = start_native(app.clone()).await;
    let mut c = Client::ready_as(addr, "k-full").await;
    let syncs = || app.dli.as_ref().unwrap().engine().system().lock().unwrap().db_at(0).stats.log_syncs;
    let base = syncs();
    let b1 = json!({"kind":"dli","job":"syn","source":SRC,"offset":"0","records":all[..4],"sync":false});
    assert_eq!(c.call("POST", "load", &[], &b1, 200).await, json!({"next":"4","replayed":false,"durable":false}));
    let b2 = json!({"kind":"dli","job":"syn","source":SRC,"offset":"4","records":all[4..7],"sync":false});
    assert_eq!(c.call("POST", "load", &[], &b2, 200).await, json!({"next":"7","replayed":false,"durable":false}));
    assert_eq!(syncs(), base, "two batches without sync made no log sync");
    // The status shows the committed offset, durable or not.
    assert_eq!(c.call("GET", "load", &[("kind", "dli"), ("job", "syn"), ("source", SRC)], &Value::Null, 200).await["next"], "7");
    // Sending the last batch again with sync (the default) syncs the log once and moves nothing.
    let again = json!({"kind":"dli","job":"syn","source":SRC,"offset":"4","records":all[4..7]});
    assert_eq!(c.call("POST", "load", &[], &again, 200).await, json!({"next":"7","replayed":true}));
    assert_eq!(syncs(), base + 1);
    // A synced batch is one sync, the way it was.
    let b3 = json!({"kind":"dli","job":"syn","source":SRC,"offset":"7","records":all[7..]});
    assert_eq!(c.call("POST", "load", &[], &b3, 200).await, json!({"next":"10","replayed":false}));
    assert_eq!(syncs(), base + 2);
    let (mut src_unl, mut dst_unl) = (vec![], vec![]);
    src_app.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut src_unl).unwrap();
    app.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut dst_unl).unwrap();
    assert_eq!(dst_unl, src_unl);
    // Wrong types and the aggregate kind are refused.
    c.call("POST", "load", &[], &json!({"kind":"dli","job":"syn2","source":SRC,"offset":"0","records":all[..1],"sync":"no"}), 400).await;
    c.call("POST", "load", &[], &json!({"kind":"aggregate","job":"syn3","source":SRC,"offset":"0","records":all[..1],"sync":false}), 400).await;

    // A database in a store of its own: sync false is accepted and the batch is synced.
    let dir2 = tmp("syn-own");
    let app2 = build_app(&dir2, false);
    let addr2 = start_native(app2.clone()).await;
    let mut c2 = Client::ready_as(addr2, "k-full").await;
    let b = json!({"kind":"dli","job":"syn","source":SRC,"offset":"0","records":all[..4],"sync":false});
    assert_eq!(c2.call("POST", "load", &[], &b, 200).await, json!({"next":"4","replayed":false}));
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// A crash after batches committed with `sync: false` loses the log's unsynced tail: the log
/// as it was after the first batch (the rest of the copy zeroed, as a torn tail reads) is the
/// store a restart finds. The job's checkpoint is in the same record as its batch, so it moves
/// back with the data: the status says 4, the load resumes from there and ends equal to the
/// source. The cut is made on a copy of the store files (the store itself is held by the
/// running server).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_unsynced_batches_lost_in_a_crash_resume_from_the_checkpoint_left() {
    let src_dir = tmp("crash-src");
    let src_app = build_app(&src_dir, true);
    let src_addr = start_native(src_app.clone()).await;
    let mut sc = Client::ready_as(src_addr, "k-full").await;
    let (all, _) = export_all(&mut sc, "PARTDB", 16).await;

    let dir = tmp("crash-dst");
    let app = build_app_with(&dir, false, false);
    let addr = start_native(app.clone()).await;
    let mut c = Client::ready_as(addr, "k-full").await;
    let logged = || app.dli.as_ref().unwrap().engine().system().lock().unwrap().db_at(0).stats.bytes_logged;
    let b1 = json!({"kind":"dli","job":"cr","source":SRC,"offset":"0","records":all[..4]});
    c.call("POST", "load", &[], &b1, 200).await;
    let kept = logged();
    for (off, hi) in [(4, 7), (7, 10)] {
        let b = json!({"kind":"dli","job":"cr","source":SRC,"offset":off.to_string(),"records":all[off..hi],"sync":false});
        c.call("POST", "load", &[], &b, 200).await;
    }
    assert!(logged() > kept);

    // The restart's store: the log up to the synced batch, the rest of the file zero.
    let crashed = tmp("crash-copy");
    copy_dir(&dir, &crashed);
    let wal = std::fs::read_dir(crashed.join("system"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with("wal-"))
        .expect("a log file");
    let mut bytes = std::fs::read(&wal).unwrap();
    for b in bytes.iter_mut().skip(kept as usize) {
        *b = 0;
    }
    std::fs::write(&wal, bytes).unwrap();
    let app2 = build_app_with(&crashed, false, false);
    let addr2 = start_native(app2.clone()).await;
    let mut c2 = Client::ready_as(addr2, "k-full").await;
    assert_eq!(c2.call("GET", "load", &[("kind", "dli"), ("job", "cr"), ("source", SRC)], &Value::Null, 200).await["next"], "4");
    let rest = json!({"kind":"dli","job":"cr","source":SRC,"offset":"4","records":all[4..]});
    assert_eq!(c2.call("POST", "load", &[], &rest, 200).await, json!({"next":"10","replayed":false}));
    let (mut src_unl, mut dst_unl) = (vec![], vec![]);
    src_app.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut src_unl).unwrap();
    app2.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut dst_unl).unwrap();
    assert_eq!(dst_unl, src_unl);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_long_twin_chain_is_linear() {
    let dir = tmp("long-twins");
    let app = build_app(&dir, false);
    let addr = start_native(app.clone()).await;
    let dli = app.dli.as_ref().unwrap();
    let mut c = Client::ready_as(addr, "k-full").await;

    // 1. Load 1 root + 2,000 unkeyed NOTE twins across 8 batches of 256.
    //    Carrying the last twin position per parent should scan committed db only once
    //    for the entire chain (1 seek), instead of O(N^2) (~2,000,000 seeks).
    let note_count = 2_000usize;
    let mut recs = Vec::with_capacity(1 + note_count);
    recs.push(json!({
        "path": "PARTDB/PART/P001",
        "fields": {"PARTNO": "P001", "DESC": "LONG CHAIN", "PRICE": "10", "QTY": 1, "FLAGS": "0001", "BRANCH": "N"}
    }));
    for i in 1..=note_count {
        recs.push(json!({
            "path": format!("PARTDB/PART/P001/NOTE/~{}", twin_ord(i as u32)),
            "fields": {"TEXT": format!("N{i:06}")}
        }));
    }
    let src_hash = "d".repeat(64);
    let mut off = 0usize;
    let scans0 = dli.bulk_twin_scans();
    for chunk in recs.chunks(256) {
        c.call("POST", "load", &[], &json!({"kind":"dli","job":"long","source":src_hash,"offset":off.to_string(),"records":chunk}), 200).await;
        off += chunk.len();
    }
    let scans_after_notes = dli.bulk_twin_scans();
    assert_eq!(scans_after_notes - scans0, 1, "2,000 unkeyed twins across 8 batches must scan committed db once");

    // 2. Load 1,000 duplicate-key TAG twins under NOTE/~2000 (last NOTE twin) across 4 batches.
    //    Resolving the twin ancestor NOTE/~2000 must hit the cached last_key (0 scans), and
    //    the TAG twin chain itself must scan committed db only once (1 seek total).
    let tag_count = 1_000usize;
    let last_note_ord = twin_ord(note_count as u32);
    let mut tag_recs = Vec::with_capacity(tag_count);
    for i in 1..=tag_count {
        tag_recs.push(json!({
            "path": format!("PARTDB/PART/P001/NOTE/~{last_note_ord}/TAG/T1~{}", twin_ord(i as u32)),
            "fields": {"CODE": "T1", "VAL": format!("{i:04}")}
        }));
    }
    for chunk in tag_recs.chunks(256) {
        c.call("POST", "load", &[], &json!({"kind":"dli","job":"long","source":src_hash,"offset":off.to_string(),"records":chunk}), 200).await;
        off += chunk.len();
    }
    let scans_after_tags = dli.bulk_twin_scans();
    assert_eq!(scans_after_tags - scans_after_notes, 1, "1,000 duplicate-key TAG twins under NOTE/~2000 must resolve ancestor in O(1) and scan TAG chain once");

    // 3. A failed batch partway through a twin chain must not poison the cached position.
    let bad_batch = vec![
        json!({"path": format!("PARTDB/PART/P001/NOTE/~{}", twin_ord((note_count + 1) as u32)), "fields": {"TEXT": "ROLLEDBACK"}}),
        // Duplicate ordinal 1 fails the batch after NOTE/~2001 was staged locally.
        json!({"path": "PARTDB/PART/P001/NOTE/~01", "fields": {"TEXT": "DUP"}}),
    ];
    c.call("POST", "load", &[], &json!({"kind":"dli","job":"long","source":src_hash,"offset":off.to_string(),"records":bad_batch}), 409).await;
    // NOTE/~2001 must still succeed cleanly on the next valid batch.
    let ok_next = vec![json!({"path": format!("PARTDB/PART/P001/NOTE/~{}", twin_ord((note_count + 1) as u32)), "fields": {"TEXT": "AFTERERR"}})];
    c.call("POST", "load", &[], &json!({"kind":"dli","job":"long","source":src_hash,"offset":off.to_string(),"records":ok_next}), 200).await;
    off += 1;

    // 4. Out-of-band DL/I ISRT between batches advances db.last_ts() and invalidates the cache.
    {
        let mut sys = dli.engine().system().lock().unwrap();
        let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let q1 = [&e(b"PART    (PARTNO  = ")[..], &e(b"P001    ")[..], &e(b")")[..]].concat();
        let mut io = e(b"OUTOFBAND ");
        assert_eq!(p.call(&mut sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, &[&q1, &e(b"NOTE     ")]), Status::OK);
        p.terminate(&mut sys).unwrap();
    }
    // Now NOTE count is 2,002; trying to insert ~2002 must fail 409 already-exists, while ~2003 succeeds.
    let collide = vec![json!({"path": format!("PARTDB/PART/P001/NOTE/~{}", twin_ord((note_count + 2) as u32)), "fields": {"TEXT": "COLLIDE"}})];
    c.call("POST", "load", &[], &json!({"kind":"dli","job":"long","source":src_hash,"offset":off.to_string(),"records":collide}), 409).await;
    // Also attach a child to an earlier twin (NOTE/~01, out-of-preorder ancestor fallback).
    let after_oob = vec![
        json!({"path": format!("PARTDB/PART/P001/NOTE/~{}", twin_ord((note_count + 3) as u32)), "fields": {"TEXT": "AFTEROOB"}}),
        json!({"path": "PARTDB/PART/P001/NOTE/~01/TAG/E1~01", "fields": {"CODE": "E1", "VAL": "OK01"}}),
    ];
    c.call("POST", "load", &[], &json!({"kind":"dli","job":"long","source":src_hash,"offset":off.to_string(),"records":after_oob}), 200).await;

    // 5. Verify total exported segments and storage integrity.
    let expected_total = 1 + (note_count + 3) + tag_count + 1;
    let (exported, _) = export_all(&mut c, "PARTDB", 256).await;
    assert_eq!(exported.len(), expected_total);
    let mut sys = dli.engine().system().lock().unwrap();
    let rep = sys.check(u64::MAX, Charset::Ebcdic).unwrap();
    assert!(rep.findings.is_empty(), "check findings: {:?}", rep.findings);
}

/// Non-functional throughput measurement (release build):
/// - `ims-unload` <-> bulk NDJSON conversion (MB/s),
/// - DL/I bulk load over native `ADMIN_BULK` (batches of 256, hierarchy with twins),
/// - DL/I bulk export over native `ADMIN_BULK` (whole-DB pages of 256).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement"]
async fn dli_bulk_throughput() {
    let dir = tmp("throughput");
    let app = build_app(&dir, false);
    let addr = start_native(app).await;
    let mut c = Client::ready_as(addr, "k-full").await;
    let dbd = Dbd::parse(DBD).unwrap();

    // 10,000 roots * 4 segments each (1 PART + 1 STOCK + 2 NOTE twins) = 40,000 segments.
    let roots = 10_000usize;
    let mut records: Vec<(String, Map<String, Value>)> = Vec::with_capacity(roots * 4);
    let mut json_recs: Vec<Value> = Vec::with_capacity(roots * 4);
    let mut json_bytes = 0usize;
    for i in 0..roots {
        let pno = format!("P{i:07}");
        let mut push = |p: String, f: Value| {
            let obj = f.as_object().unwrap().clone();
            let v = json!({"path": p, "fields": f});
            json_bytes += v.to_string().len() + 1;
            records.push((p, obj));
            json_recs.push(v);
        };
        push(format!("PARTDB/PART/{pno}"), json!({"PARTNO": pno, "DESC": "BENCH PART", "PRICE": "1250", "QTY": 7, "FLAGS": "ab01", "BRANCH": "N"}));
        push(format!("PARTDB/PART/{pno}/STOCK/L001"), json!({"LOC": "L001", "ONHAND": "42", "COST": 900}));
        push(format!("PARTDB/PART/{pno}/NOTE/~01"), json!({"TEXT": "FIRST NOTE"}));
        push(format!("PARTDB/PART/{pno}/NOTE/~02"), json!({"TEXT": "SECOND"}));
    }

    // Measure NDJSON -> HDBUNL01 and HDBUNL01 -> NDJSON conversion.
    let mut ndjson_buf = Vec::with_capacity(json_bytes);
    for r in &json_recs {
        serde_json::to_writer(&mut ndjson_buf, r).unwrap();
        ndjson_buf.push(b'\n');
    }
    let t = std::time::Instant::now();
    let mut unl_buf = Vec::new();
    let n1 = ndjson_to_unload(&dbd, Runtime::EBCDIC, Cursor::new(&ndjson_buf), &mut unl_buf, true).unwrap();
    let to_unl_s = t.elapsed().as_secs_f64();
    assert_eq!(n1 as usize, records.len());

    let t = std::time::Instant::now();
    let mut out_ndjson = Vec::with_capacity(ndjson_buf.len());
    let n2 = unload_to_ndjson(&dbd, Runtime::EBCDIC, Cursor::new(&unl_buf), &mut out_ndjson).unwrap();
    let to_ndjson_s = t.elapsed().as_secs_f64();
    assert_eq!(n2 as usize, records.len());

    // Measure DL/I bulk load over native ADMIN_BULK in batches of 256.
    let src_hash = "b".repeat(64);
    let t = std::time::Instant::now();
    for (b, chunk) in json_recs.chunks(256).enumerate() {
        c.call("POST", "load", &[], &json!({"kind":"dli","job":"bench","source":src_hash,"offset":(b * 256).to_string(),"records":chunk}), 200).await;
    }
    let load_s = t.elapsed().as_secs_f64();

    // Measure whole-DB DL/I bulk export over native ADMIN_BULK in pages of 256.
    let t = std::time::Instant::now();
    let (got, _) = export_all(&mut c, "PARTDB", 256).await;
    let export_s = t.elapsed().as_secs_f64();
    assert_eq!(got.len(), records.len());

    let ndjson_mb = ndjson_buf.len() as f64 / 1e6;
    let unl_mb = unl_buf.len() as f64 / 1e6;
    println!("segments: {}, NDJSON: {ndjson_mb:.2} MB, HDBUNL01: {unl_mb:.2} MB", records.len());
    println!(
        "convert ndjson->ims-unload: {ndjson_mb:.2} MB in {to_unl_s:.3} s = {:.1} MB/s (NDJSON), {:.1} MB/s (UNL)",
        ndjson_mb / to_unl_s,
        unl_mb / to_unl_s
    );
    println!(
        "convert ims-unload->ndjson: {unl_mb:.2} MB in {to_ndjson_s:.3} s = {:.1} MB/s (UNL), {:.1} MB/s (NDJSON)",
        unl_mb / to_ndjson_s,
        ndjson_mb / to_ndjson_s
    );
    println!("dli bulk load: {ndjson_mb:.2} MB in {load_s:.2} s = {:.1} MB/s ({:.1} s/GB)", ndjson_mb / load_s, load_s * 1000.0 / ndjson_mb);
    println!("dli bulk export: {ndjson_mb:.2} MB in {export_s:.2} s = {:.1} MB/s ({:.1} s/GB)", ndjson_mb / export_s, export_s * 1000.0 / ndjson_mb);
}

/// Non-functional measurement (release build): DL/I bulk load of 40,000 segments in batches of
/// 256 into the system store, with a log sync every 1, 4, 16 and 64 batches (`sync: false` on
/// the others, `sync` on the last), and the same load with every batch synced in a store of its
/// own (two-phase commit). Run on a quiet machine: the cost is the file system's sync.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement"]
async fn dli_bulk_sync_every_throughput() {
    let roots = 10_000usize;
    let mut recs: Vec<Value> = Vec::with_capacity(roots * 4);
    let mut bytes = 0usize;
    for i in 0..roots {
        let pno = format!("P{i:07}");
        for (p, f) in [
            (format!("PARTDB/PART/{pno}"), json!({"PARTNO": pno, "DESC": "BENCH PART", "PRICE": "1250", "QTY": 7, "FLAGS": "ab01", "BRANCH": "N"})),
            (format!("PARTDB/PART/{pno}/STOCK/L001"), json!({"LOC": "L001", "ONHAND": "42", "COST": 900})),
            (format!("PARTDB/PART/{pno}/NOTE/~01"), json!({"TEXT": "FIRST NOTE"})),
            (format!("PARTDB/PART/{pno}/NOTE/~02"), json!({"TEXT": "SECOND"})),
        ] {
            let v = json!({"path": p, "fields": f});
            bytes += v.to_string().len() + 1;
            recs.push(v);
        }
    }
    let mb = bytes as f64 / 1e6;
    for (label, own, every) in [
        ("own store, every batch", true, 1usize),
        ("system store, every 1", false, 1),
        ("system store, every 4", false, 4),
        ("system store, every 16", false, 16),
        ("system store, every 64", false, 64),
    ] {
        // A directory per round: the server of the round before still holds its store.
        let dir = tmp(&format!("sync-every-{own}-{every}"));
        let app = build_app_with(&dir, false, own);
        let addr = start_native(app.clone()).await;
        let mut c = Client::ready_as(addr, "k-full").await;
        let chunks: Vec<_> = recs.chunks(256).collect();
        let t = std::time::Instant::now();
        for (b, chunk) in chunks.iter().enumerate() {
            let sync = (b + 1) % every == 0 || b + 1 == chunks.len();
            c.call(
                "POST",
                "load",
                &[],
                &json!({"kind":"dli","job":"bench","source":"c".repeat(64),"offset":(b * 256).to_string(),"records":chunk,"sync":sync}),
                200,
            )
            .await;
        }
        let s = t.elapsed().as_secs_f64();
        let syncs = app.dli.as_ref().unwrap().engine().system().lock().unwrap().db_at(0).stats.log_syncs;
        println!("{label}: {mb:.2} MB in {s:.2} s = {:.2} MB/s, {} batches, {syncs} log syncs of the system store", mb / s, chunks.len());
    }
}

fn twin_ord(n: u32) -> String {
    ordinal(n).iter().map(|b| format!("{b:02x}")).collect()
}

/// Non-functional throughput measurement (release build) for a long twin chain under one parent
/// (4,000 unkeyed NOTE twins under one PART root, loaded in batches of 256).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement"]
async fn dli_bulk_long_twin_chain_throughput() {
    let dir = tmp("twin-throughput");
    let app = build_app(&dir, false);
    let addr = start_native(app).await;
    let mut c = Client::ready_as(addr, "k-full").await;

    let twins = 4_000usize;
    let mut json_recs: Vec<Value> = Vec::with_capacity(1 + twins);
    let mut json_bytes = 0usize;
    let mut push = |p: String, f: Value| {
        let v = json!({"path": p, "fields": f});
        json_bytes += v.to_string().len() + 1;
        json_recs.push(v);
    };
    push("PARTDB/PART/P0000000".into(), json!({"PARTNO": "P0000000", "DESC": "TWIN PARENT", "PRICE": "1250", "QTY": 7, "FLAGS": "ab01", "BRANCH": "N"}));
    for i in 1..=twins {
        push(format!("PARTDB/PART/P0000000/NOTE/~{}", twin_ord(i as u32)), json!({"TEXT": format!("NOTE{i:06}")}));
    }

    let src_hash = "c".repeat(64);
    let t = std::time::Instant::now();
    for (b, chunk) in json_recs.chunks(256).enumerate() {
        c.call("POST", "load", &[], &json!({"kind":"dli","job":"twin-bench","source":src_hash,"offset":(b * 256).to_string(),"records":chunk}), 200).await;
    }
    let load_s = t.elapsed().as_secs_f64();
    let ndjson_mb = json_bytes as f64 / 1e6;
    println!(
        "dli bulk load (1 root + {twins} twins): {ndjson_mb:.3} MB in {load_s:.3} s = {:.2} MB/s ({:.1} s/GB)",
        ndjson_mb / load_s,
        load_s * 1000.0 / ndjson_mb
    );
}

/// `bulk load` of an EBCDIC unload into a server with ASCII data converts by the rules of `bulk
/// convert`: characters by the FIELD statements (code page 037 as published: `é` is X'51' there
/// and X'E9' in ISO-8859-1), HIGH-VALUES only when the operator says so, and a file that cannot
/// be converted whole loads nothing.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bulk_load_converts_an_ebcdic_unload_field_by_field() {
    let dir = tmp("conv");
    let mut cfg = setup_store_with(&dir, false, true);
    cfg.runtime = Runtime::ASCII_BE;
    let app = app_of(&dir, cfg);
    let sock = std::path::PathBuf::from(format!("/tmp/olv-conv-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    tokio::spawn(wire::serve_unix(app.clone(), listener, Limits::default()));

    // A description that fills its field with a national letter, a packed price with the sign F,
    // and HIGH-VALUES as the branch of the second part.
    let mut full = e(b"BAR");
    full.extend([0x51; 9]);
    let p1 = part("P001", &full, [0x00, 0x01, 0x25, 0x0F], 7, [0xAB, 0x01], "N");
    let mut p2 = part("P002", &e(b"NUT"), [0x00, 0x00, 0x05, 0x0C], 1, [0, 0], "N");
    p2[28..30].copy_from_slice(&[0xFF, 0xFF]);
    let file = dir.join("in.unl");
    let mut unl = b"HDBUNL01\x00\x06PARTDB".to_vec();
    for d in [&p1, &p2] {
        unl.extend_from_slice(b"\x01\x04PART");
        unl.extend_from_slice(&(d.len() as u32).to_be_bytes());
        unl.extend_from_slice(d);
    }
    unl.push(0);
    std::fs::write(&file, unl).unwrap();

    // The command reads its key from standard input: one line for each of the two runs.
    let mut fds = [0i32; 2];
    // SAFETY: a pipe made here replaces standard input; only this test reads it.
    unsafe {
        assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
        assert_eq!(libc::write(fds[1], b"k-full\nk-full\n".as_ptr().cast(), 14), 14);
        assert_eq!(libc::dup2(fds[0], 0), 0);
    }
    let args = |extra: &[&str]| -> Vec<String> {
        let mut a: Vec<String> = ["bulk", "load", "--format", "ims-unload", "--runtime", "ebcdic", "--job"].map(String::from).to_vec();
        a.push(format!("j{}", extra.len()));
        for (k, v) in [("--native-socket", &sock), ("--dbd", &dir.join("library/PARTDB.dbd")), ("--in", &file)] {
            a.push(k.into());
            a.push(v.display().to_string());
        }
        a.extend(extra.iter().map(|x| x.to_string()));
        a
    };
    let run = |a: Vec<String>| {
        tokio::task::spawn_blocking(move || {
            let mut out = vec![];
            (oliviadb_ops::cli::run(&a, &mut out), String::from_utf8(out).unwrap())
        })
    };
    let stored = |app: &Arc<App>| {
        let mut out = vec![];
        app.dli.as_ref().unwrap().engine().system().lock().unwrap().export_database("PARTDB", &mut out).unwrap();
        out
    };

    let (rc, out) = run(args(&[])).await.unwrap();
    assert_ne!(rc, 0, "{out}");
    assert!(!stored(&app).windows(4).any(|w| w == b"P001"), "nothing may be loaded");

    let (rc, out) = run(args(&["--high-values", "keep"])).await.unwrap();
    assert_eq!(rc, 0, "{out}");
    assert!(out.contains("\"PART.BRANCH\":1"), "{out}");
    let got = stored(&app);
    let dbd = Dbd::parse(DBD).unwrap();
    let mut records = vec![];
    let mut r = UnloadReader::new(&dbd, Runtime::ASCII_BE, Cursor::new(&got)).unwrap();
    while r.next_record().unwrap().is_some() {
        records.push(());
    }
    assert_eq!(records.len(), 2);
    let has = |want: &[u8]| got.windows(want.len()).any(|w| w == want);
    let mut a1 = b"P001    BAR".to_vec();
    a1.extend([0xE9; 9]);
    a1.extend([0x00, 0x01, 0x25, 0x0F, 0x00, 0x07, 0xAB, 0x01]);
    a1.extend(b"N ");
    assert!(has(&a1), "{got:02X?}");
    assert!(has(b"P002    NUT         \x00\x00\x05\x0C\x00\x01\x00\x00\xFF\xFF"), "{got:02X?}");
    let _ = std::fs::remove_file(&sock);
}

/// OliviaDB/oliviadb#1085: a bulk load sets EBCDIC key order on an empty database of a server
/// that runs ascii-be, and refuses a DBD with other character positions. The expected order is
/// that of code page 037: lower-case letters, upper-case letters, digits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_bulk_load_keeps_ebcdic_key_order() {
    let rec = |no: &str| json!({"path":format!("PARTDB/PART/{no}"),"fields":{"PARTNO":no,"DESC":"d","PRICE":"1","QTY":1,"FLAGS":"0000","BRANCH":"N"}});
    let records = json!([rec("1A"), rec("A1"), rec("a1")]);
    let status = [("kind", "dli"), ("job", "o"), ("source", SRC)];
    for (order, expected) in [(true, ["a1", "A1", "1A"]), (false, ["1A", "A1", "a1"])] {
        let dir = tmp(if order { "order" } else { "no-order" });
        let mut cfg = setup_store_with(&dir, false, true);
        cfg.runtime = Runtime::ASCII_BE;
        let app = app_of(&dir, cfg);
        let addr = start_native(app.clone()).await;
        let mut c = Client::ready_as(addr, "k-full").await;
        assert_eq!(c.call("GET", "load", &status, &Value::Null, 200).await["ebcdic_key_order"], json!([]));
        let mut body = json!({"kind":"dli","job":"o","source":SRC,"offset":"0","records":records});
        if order {
            body["key_order"] = json!("ebcdic");
        }
        let r = c.call("POST", "load", &[], &body, 200).await;
        assert_eq!(r["key_order"]["PARTDB"]["keys"][0], if order { json!("PART.PARTNO: positions 1-8") } else { Value::Null }, "{r}");
        let (out, _) = export_all(&mut c, "PARTDB", 2).await;
        let keys: Vec<&str> = out.iter().map(|r| r["path"].as_str().unwrap().rsplit('/').next().unwrap()).collect();
        assert_eq!(keys, expected);
        let listed = c.call("GET", "load", &status, &Value::Null, 200).await["ebcdic_key_order"].clone();
        assert_eq!(listed, if order { json!(["PARTDB"]) } else { json!([]) });
        if order {
            // A client whose DBD has a packed field across the key.
            let other = DBD.replace(
                "         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C\n",
                "         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C\n         FIELD NAME=PARTPACK,BYTES=2,START=3,TYPE=P\n",
            );
            let other = Dbd::parse(&other).unwrap();
            let ranges = oliviadb_dli::keyorder::KeyOrder::from_dbd(&other).to_bytes(&other);
            let body = json!({"kind":"dli","job":"o","source":SRC,"offset":"3","records":[rec("B1")],"key_ranges":String::from_utf8(ranges).unwrap()});
            let r = c.call("POST", "load", &[], &body, 400).await.to_string();
            assert!(r.contains("segment PART, field PARTNO") && r.contains("1-8") && r.contains("1-2,5-8"), "{r}");
            let mut sys = app.dli.as_ref().unwrap().engine().system().lock().unwrap();
            let report = sys.check(u64::MAX, Charset::Ascii).unwrap();
            assert!(report.findings.is_empty(), "{:?}", report.findings);
        }
    }
}

/// Key order is chosen once, on an empty database: a load that asks for it and is refused has not
/// chosen it, whether the rights, the ROWS predicates, the hierarchy, a value or the client's DBD
/// refuse it, and whichever record of the batch does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_dli_bulk_load_does_not_set_key_order() {
    let dir = tmp("order-refused");
    let mut cfg = setup_store_with(&dir, false, true);
    cfg.runtime = Runtime::ASCII_BE;
    let app = app_of(&dir, cfg);
    let addr = start_native(app.clone()).await;
    let rec = |no: &str, branch: &str| json!({"path":format!("PARTDB/PART/{no}"),"fields":{"PARTNO":no,"DESC":"d","PRICE":"1","QTY":1,"FLAGS":"0000","BRANCH":branch}});
    let orphan = json!({"path":"PARTDB/PART/ZZ/STOCK/L001","fields":{"LOC":"L001","ONHAND":"1","COST":1}});
    let mut wrong = rec("A2", "N");
    wrong["fields"]["QTY"] = json!("many");
    let packed = Dbd::parse(&DBD.replace(
        "         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C\n",
        "         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C\n         FIELD NAME=PARTPACK,BYTES=2,START=3,TYPE=P\n",
    ))
    .unwrap();
    let ranges = String::from_utf8(oliviadb_dli::keyorder::KeyOrder::from_dbd(&packed).to_bytes(&packed)).unwrap();
    let body = |records: Value| json!({"kind":"dli","job":"o","source":SRC,"offset":"0","records":records,"key_order":"ebcdic"});
    let mut other_dbd = body(json!([rec("A1", "N")]));
    other_dbd["key_ranges"] = json!(ranges);
    let status = [("kind", "dli"), ("job", "o"), ("source", SRC)];
    for (who, request, code) in [
        ("k-ro", body(json!([rec("A1", "N")])), 403),
        ("k-mdesc", body(json!([rec("A1", "N")])), 403),
        ("k-senfld", body(json!([rec("A1", "N")])), 403),
        ("k-branch", body(json!([rec("A1", "N"), rec("A2", "S")])), 403),
        ("k-full", body(json!([rec("A1", "N"), orphan])), 409),
        ("k-full", body(json!([rec("A1", "N"), wrong])), 400),
        ("k-full", other_dbd, 400),
    ] {
        let mut c = Client::ready_as(addr, who).await;
        let r = c.call("POST", "load", &[], &request, code).await;
        let mut c = Client::ready_as(addr, "k-full").await;
        assert_eq!(c.call("GET", "load", &status, &Value::Null, 200).await["ebcdic_key_order"], json!([]), "{who}: {r}");
    }
    let mut c = Client::ready_as(addr, "k-full").await;
    c.call("POST", "load", &[], &body(json!([rec("1A", "N"), rec("a1", "N")])), 200).await;
    assert_eq!(c.call("GET", "load", &status, &Value::Null, 200).await["ebcdic_key_order"], json!(["PARTDB"]));
}

/// A bulk load of an EBCDIC unload into a database with EBCDIC key order refuses a key with
/// the letter U+00FF (X'DF'), which would sort as HIGH-VALUES there; it names the place.
#[test]
fn u00ff_in_an_ebcdic_key_is_refused_for_a_database_with_key_order() {
    let dbd = Dbd::parse(DBD).unwrap();
    let mut unl = vec![];
    let mut w = UnloadWriter::new(&dbd, Runtime::EBCDIC, &mut unl).unwrap();
    for no in ["A1", "B\u{ff}"] {
        let f = json!({"PARTNO":no,"DESC":"\u{ff}","PRICE":"1","QTY":1,"FLAGS":"0000","BRANCH":"N"});
        w.write_record(&format!("PARTDB/PART/{no}"), f.as_object().unwrap(), true).unwrap();
    }
    w.finish().unwrap();
    let plain = UnloadReader::new(&dbd, Runtime::EBCDIC, Cursor::new(&unl)).unwrap();
    assert_eq!(plain.filter_map(Result::ok).count(), 2);
    let mut r = UnloadReader::new(&dbd, Runtime::EBCDIC, Cursor::new(&unl)).unwrap();
    r.refuse_u00ff_in_keys();
    assert!(r.next_record().unwrap().is_some());
    let e = r.next_record().unwrap_err();
    assert!(e.contains("record 2, segment PART, field PARTNO") && e.contains("X'DF'"), "{e}");
}
