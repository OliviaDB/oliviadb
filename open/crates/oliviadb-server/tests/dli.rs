// SPDX-License-Identifier: Apache-2.0
//! DL/I databases over the network API (spec/native-protocol.md 6.4, docs/network-api.md "DL/I
//! databases"). A DL/I program writes a parts database; the server serves it read only under
//! view PSBs. Expected answers come from the DBD, the segments written below and the spec's
//! typing rules (FIELD TYPE= values as IMS 15 System Utilities, SC27-6798-00, chapter 2,
//! FIELD statement, TYPE=, PDF p. 131, lists them: C characters, P packed decimal, H binary
//! halfword, F binary fullword, X hexadecimal), never from an earlier answer of the server.
//! The row form (route 0x07), decoded by the reference decoder, equals the JSON answer for every
//! read; no hidden or masked field's stored bytes appear in any answer, over a randomized store
//! too; the server holds the stores exclusively.

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::to_ebcdic as e;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::native::rows::{Descs, RowsOut, decode};
use oliviadb_server::wire::{self, op, route};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
         DBDGEN
         FINISH
         END
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=12
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";

/// Everything, every part.
const FULL: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=12
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=FULLVIEW
         ROWS  DBDNAME=PARTDB,ALL=YES
         END
";

/// A branch's parts, without quantities and flags, the description masked, no notes. The
/// ROWS statement continues on a second line (X in column 72).
fn teller() -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=12
         SENSEG NAME=PART,PARENT=0
         SENFLD NAME=PARTNO,START=1
         SENFLD NAME=DESC,START=9
         SENFLD NAME=PRICE,START=21
         SENFLD NAME=BRANCH,START=29
         SENSEG NAME=STOCK,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=TELLVIEW
{:<71}X
               VALUE=$USER.BRANCH
         MASK  DBDNAME=PARTDB,SEGMENT=PART,FIELD=DESC,HOW=(PARTIAL,2)
         END
",
        "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=BRANCH,OP=EQ,"
    )
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-dli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A PART segment: number, description (EBCDIC bytes), price as packed bytes, quantity,
/// flags, branch.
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

/// Writes the database through a DL/I program, as a batch job would, and closes it.
/// `parts`: each root with its STOCK and NOTE children.
/// A PART segment with its STOCK segments and NOTE texts.
type Part = (Vec<u8>, Vec<Vec<u8>>, Vec<&'static str>);

fn load(dir: &Path, parts: &[Part]) {
    load_as(dir, DBD, parts)
}

fn load_as(dir: &Path, dbd: &str, parts: &[Part]) {
    let lib = dir.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("PARTDB.dbd"), dbd).unwrap();
    std::fs::write(lib.join("PARTLOAD.psb"), PSB).unwrap();
    std::fs::write(dir.join("full.psb"), FULL).unwrap();
    std::fs::write(dir.join("teller.psb"), teller()).unwrap();
    let mut sys = System::open(OsVfs::arc(), dir.join("system").to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&lib).unwrap();
    sys.map_database("PARTDB", dir.join("PARTDB").to_str().unwrap()).unwrap();
    let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
    let mut isrt = |sys: &mut System, io: &[u8], ssas: &[&[u8]]| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = io.to_vec();
        assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, ssas), Status::OK);
    };
    for (root, stocks, notes) in parts {
        isrt(&mut sys, root, &[&e(b"PART     ")]);
        let q = [&e(b"PART    (PARTNO  = ")[..], &root[..8], &e(b")")[..]].concat();
        for s in stocks {
            isrt(&mut sys, s, &[&q, &e(b"STOCK    ")]);
        }
        for n in notes {
            isrt(&mut sys, &e(format!("{n:<10}").as_bytes()), &[&q, &e(b"NOTE     ")]);
        }
    }
    p.terminate(&mut sys).unwrap();
}

fn sample() -> Vec<Part> {
    vec![
        (
            part("P001", &e(b"WIDGET"), [0x00, 0x01, 0x25, 0x0C], 7, [0xAB, 0x01], "N"),
            vec![stock("L001", [0x00, 0x04, 0x2C], 900), stock("L002", [0x00, 0x00, 0x3D], -12)],
            vec!["FIRST", "SECOND"],
        ),
        // A price that is not packed decimal.
        (part("P002", &e(b"GADGET"), [0xFF, 0xFF, 0xFF, 0xFF], -1, [0, 0], "S"), vec![], vec![]),
        // A description with a control character (EBCDIC 0x05).
        (part("P003", &[0xC1, 0x05, 0xC2], [0x00, 0x00, 0x00, 0x0C], 0, [0, 0xFF], "N"), vec![], vec![]),
    ]
}

fn config(dir: &Path) -> DliConfig {
    DliConfig {
        store: dir.join("system"),
        store_name: "system".into(),
        library: dir.join("library"),
        databases: vec![("PARTDB".into(), dir.join("PARTDB"))],
        runtime: Runtime::EBCDIC,
        tenant_views: vec![],
        views: vec![("full".into(), dir.join("full.psb")), ("teller".into(), dir.join("teller.psb"))],
        randomizers: vec![],
        mapping: None,
        programs: None,
    }
}

fn app(dir: &Path, dli: Dli) -> Arc<App> {
    let mem = Arc::new(Memory::open(Config::new(dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let key = |k: &[u8], p: &str, attrs: &[(&str, &str)]| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k),
        identity: Identity { tenant: "t".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read] },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        act_for: vec![],
    };
    let keys = vec![key(b"k-full", "full", &[]), key(b"k-teller", "teller", &[("branch", "N")]), key(b"k-none", "nobody", &[])];
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    Arc::new(a)
}

fn caller(p: &str, attrs: &[(&str, &str)]) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read] },
        user: None,
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        method: "api-key",
    }
}

fn http(app: &App, c: &Caller, path: &str, q: &[(&str, &str)]) -> Result<Value, (u16, String)> {
    let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    match oliviadb_server::dli::handle(app, c, "GET", &format!("/v1/dli/{path}"), &q).unwrap() {
        Ok((200, v)) => Ok(v),
        Ok((s, v)) => Err((s, v.to_string())),
        Err(p) => Err((p.status, p.detail)),
    }
}

/// The row form of a read, in process, decoded by the reference decoder.
fn rows(app: &App, c: &Caller, path: &str, q: &[(&str, &str)], descs: &Mutex<Descs>, held: &mut HashMap<u64, decode::D>, max_frame: u32) -> Value {
    let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let mut frames = vec![];
    let mut emit = |f: Vec<u8>| {
        frames.extend(f);
        true
    };
    let mut out = RowsOut::new(1, descs, max_frame, &mut emit);
    oliviadb_server::dli::rows(app, c, path, &q, &mut out).unwrap();
    out.release();
    drop(out);
    let listing = path.split('/').count().is_multiple_of(2);
    decode::answer(&frames, held, listing)
}

/// The layout id of a segment type by the spec's typing rules (`schema.md` 4.1 layout of
/// these field types, numbered in DBD order).
fn layout(seg: &str, fields: &[(&str, &str)]) -> String {
    let mut nt = oliviadb_schema::ir::NodeType::new(seg);
    for (i, (n, t)) in fields.iter().enumerate() {
        nt.fields.push(oliviadb_schema::ir::Field {
            pin: Default::default(),
            renamed_from: vec![],
            former: vec![],
            number: i as u32 + 1,
            name: n.to_string(),
            ty: oliviadb_schema::canon::parse_type_text(t).unwrap(),
            optional: false,
            backfill: None,
            auto_time: false,
            acyclic: false,
            pii: None,
            label: None,
            description: None,
            ims: None,
        });
    }
    oliviadb_schema::codec::Codec::of(&nt).unwrap().id
}

fn part_layout() -> String {
    layout(
        "PART",
        &[("PARTNO", "string(16)"), ("DESC", "string(24)"), ("PRICE", "decimal(7,0)"), ("QTY", "int16"), ("FLAGS", "bytes(2)"), ("BRANCH", "string(4)")],
    )
}

fn without_version(mut v: Value) -> Value {
    v.as_object_mut().unwrap().remove("version");
    v
}

#[test]
fn segments_listings_and_trees_as_the_dbd_types_them() {
    let d = tmp("answers");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let full = caller("full", &[]);
    let pl = part_layout();
    // C text without trailing blanks, P a decimal string, H an integer, X lower-case hex.
    let p1 = json!({"path": "PARTDB/PART/P001", "type": "PART", "key": {"PARTNO": "P001"}, "layout": pl,
        "fields": {"PARTNO": "P001", "DESC": "WIDGET", "PRICE": "1250", "QTY": 7, "FLAGS": "ab01", "BRANCH": "N"}});
    assert_eq!(without_version(http(&app, &full, "PARTDB/PART/P001", &[]).unwrap()), p1);
    // Bytes that are not a value of the type: x: and upper-case hexadecimal.
    let p2 = http(&app, &full, "PARTDB/PART/P002", &[]).unwrap();
    assert_eq!(p2["fields"]["PRICE"], "x:FFFFFFFF");
    assert_eq!(p2["fields"]["QTY"], -1);
    let p3 = http(&app, &full, "PARTDB/PART/P003", &[]).unwrap();
    assert_eq!(p3["fields"]["DESC"], "x:C105C2404040404040404040");
    assert_eq!(p3["fields"]["PRICE"], "0");
    // A listing in pages: next is the last segment's text.
    // A key with a character the code page lacks is refused, not looked up (#938).
    let (st, why) = http(&app, &full, "PARTDB/PART/%E2%82%AC1", &[]).unwrap_err();
    assert_eq!(st, 422, "{why}");
    assert!(why.contains("PART.PARTNO") && why.contains("U+20AC is not in code page IBM037"), "{why}");
    let l = http(&app, &full, "PARTDB/PART", &[("limit", "2")]).unwrap();
    let paths = |v: &Value| v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(paths(&l), ["PARTDB/PART/P001", "PARTDB/PART/P002"]);
    assert_eq!(l["next"], "P002");
    let l2 = http(&app, &full, "PARTDB/PART", &[("limit", "2"), ("after", "P002")]).unwrap();
    assert_eq!((paths(&l2), &l2["next"]), (vec!["PARTDB/PART/P003".to_string()], &Value::Null));
    // A tree: STOCK by its key, NOTE (no sequence field) by ordinal; F and P values.
    let t = http(&app, &full, "PARTDB/PART/P001", &[("tree", "true")]).unwrap();
    let sl = layout("STOCK", &[("LOC", "string(8)"), ("ONHAND", "decimal(5,0)"), ("COST", "int32")]);
    let nl = layout("NOTE", &[("TEXT", "string(20)")]);
    assert_eq!(
        t["children"],
        json!({
            "STOCK": [
                {"path": "PARTDB/PART/P001/STOCK/L001", "type": "STOCK", "key": {"LOC": "L001"}, "layout": sl, "fields": {"LOC": "L001", "ONHAND": "42", "COST": 900}},
                {"path": "PARTDB/PART/P001/STOCK/L002", "type": "STOCK", "key": {"LOC": "L002"}, "layout": sl, "fields": {"LOC": "L002", "ONHAND": "-3", "COST": -12}}
            ],
            "NOTE": [
                {"path": "PARTDB/PART/P001/NOTE/~01", "type": "NOTE", "key": {"~": "01"}, "layout": nl, "fields": {"TEXT": "FIRST"}},
                {"path": "PARTDB/PART/P001/NOTE/~02", "type": "NOTE", "key": {"~": "02"}, "layout": nl, "fields": {"TEXT": "SECOND"}}
            ]
        })
    );
    // A twin by ordinal or by position, a child listing.
    let n2 = http(&app, &full, "PARTDB/PART/P001/NOTE/~02", &[]).unwrap();
    assert_eq!(n2["fields"]["TEXT"], "SECOND");
    assert_eq!(http(&app, &full, "PARTDB/PART/P001/NOTE/[2]", &[]).unwrap(), n2);
    assert_eq!(paths(&http(&app, &full, "PARTDB/PART/P001/STOCK", &[]).unwrap()), ["PARTDB/PART/P001/STOCK/L001", "PARTDB/PART/P001/STOCK/L002"]);
    // Not found: a key, a type, a database; refused: no view, no read scope.
    for p in ["PARTDB/PART/P009", "PARTDB/BIN", "OTHERDB/PART/P001", "PARTDB/PART/P001/NOTE/~03", "PARTDB/STOCK/L001"] {
        assert_eq!(http(&app, &full, p, &[]).unwrap_err().0, 404, "{p}");
    }
    assert_eq!(http(&app, &caller("nobody", &[]), "PARTDB/PART/P001", &[]).unwrap_err().0, 403);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_view_shows_what_its_psb_grants() {
    let d = tmp("view");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let north = caller("teller", &[("branch", "N")]);
    // ROWS: branch N only; SENFLD: no QTY or FLAGS; MASK (PARTIAL,2) of the description.
    let l = http(&app, &north, "PARTDB/PART", &[]).unwrap();
    let nodes = l["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2, "{l}");
    assert_eq!(nodes[0]["fields"], json!({"PARTNO": "P001", "DESC": "****ET", "PRICE": "1250", "BRANCH": "N"}));
    // A masked field that is not of its type: the mask of its x: text.
    assert_eq!(nodes[1]["fields"]["DESC"], format!("{}40", "*".repeat(24)));
    assert_eq!(http(&app, &north, "PARTDB/PART/P002", &[]).unwrap_err().0, 404, "another branch");
    assert_eq!(http(&app, &north, "PARTDB/PART/P001/NOTE/~01", &[]).unwrap_err().0, 404, "NOTE is not sensitive");
    let t = http(&app, &north, "PARTDB/PART/P001", &[("tree", "true")]).unwrap();
    let kids: Vec<&String> = t["children"].as_object().unwrap().keys().collect();
    assert_eq!(kids, ["STOCK"]);
    let south = caller("teller", &[("branch", "S")]);
    assert_eq!(http(&app, &south, "PARTDB/PART", &[]).unwrap()["nodes"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

/// HTTP has no insert: DL/I databases are read only there, so no command code reaches them.
#[test]
fn http_takes_no_writes() {
    let d = tmp("readonly");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let c = caller("teller", &[("branch", "N")]);
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let r = oliviadb_server::dli::handle(&app, &c, method, "/v1/dli/PARTDB/PART", &BTreeMap::new()).unwrap();
        assert_eq!(r.unwrap_err().status, 405, "{method}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A parameter the read does not use is refused, not ignored (issue 1095).
#[test]
fn a_parameter_the_read_does_not_use_is_refused() {
    let d = tmp("unused-params");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let full = caller("full", &[]);
    for (path, q, name) in [
        ("PARTDB/PART/P001", ("as_of", "1"), "as_of"),
        ("PARTDB/PART/P001", ("as_of", "abc"), "as_of"),
        ("PARTDB/PART", ("as_of", "1"), "as_of"),
        ("PARTDB/PART/P001", ("limit", "1"), "limit"),
        ("PARTDB/PART/P001", ("after", "P002"), "after"),
        ("PARTDB/PART", ("tree", "true"), "tree"),
        ("PARTDB/PART/P001", ("tree", "1"), "tree"),
    ] {
        let (st, why) = http(&app, &full, path, &[q]).unwrap_err();
        assert_eq!(st, 422, "{path} {q:?}: {why}");
        assert!(why.contains(name), "{path} {q:?}: {why}");
    }
    http(&app, &full, "PARTDB/PART/P001", &[("tree", "false")]).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// Every read, under every view, in row form equals the JSON answer; small frames split
/// results, a descriptor cap of 2 evicts and sends descriptors again.
#[test]
fn rows_are_the_json_answers() {
    let d = tmp("rows");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let reads: &[(&str, &[(&str, &str)])] = &[
        ("PARTDB/PART/P001", &[]),
        ("PARTDB/PART/P002", &[]),
        ("PARTDB/PART/P003", &[]),
        ("PARTDB/PART/P001", &[("tree", "true")]),
        ("PARTDB/PART", &[]),
        ("PARTDB/PART", &[("limit", "1")]),
        ("PARTDB/PART", &[("limit", "1"), ("after", "P001")]),
        ("PARTDB/PART/P001/STOCK", &[]),
        ("PARTDB/PART/P001/NOTE", &[]),
        ("PARTDB/PART/P001/NOTE/~02", &[]),
    ];
    for (c, max_frame, cap) in [
        (caller("full", &[]), 1 << 20, 4096),
        (caller("teller", &[("branch", "N")]), 1 << 20, 4096),
        (caller("full", &[]), 4096, 2),
        (caller("teller", &[("branch", "N")]), 4096, 2),
    ] {
        let descs = Mutex::new(Descs::new(cap));
        let mut held = HashMap::new();
        for (p, q) in reads {
            let Ok(want) = http(&app, &c, p, q) else { continue };
            assert_eq!(rows(&app, &c, p, q, &descs, &mut held, max_frame), want, "{} {p} {q:?}", c.identity.principal);
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Never leak: over a randomized store, no field the teller's view hides or masks appears
/// with its stored value in any answer, while every value shown is in them. Hidden: QTY and
/// FLAGS (no JSON answer names them, and the reference decoder asserts that their bytes in
/// the row values are zeros); masked: DESC (distinctive texts, searched in the JSON text and
/// the frames' bytes); parts of branch S hidden whole (their numbers searched the same way).
#[test]
fn nothing_hidden_or_masked_leaks() {
    let d = tmp("leak");
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut parts = vec![];
    let mut hidden_markers: Vec<String> = vec![];
    for i in 0..60 {
        let branch = if rnd() % 2 == 0 { "N" } else { "S" };
        // Distinctive values: descriptions and quantities nobody would print by chance.
        let desc = format!("Q{:010}", rnd() % 10_000_000_000);
        let qty = (rnd() % 30000) as i16 + 1000;
        let flags = [(rnd() % 200) as u8 + 16, (rnd() % 200) as u8 + 16];
        hidden_markers.push(desc.clone());
        if branch == "S" {
            hidden_markers.push(format!("S{i:07}"));
        }
        let no = if branch == "S" { format!("S{i:07}") } else { format!("N{i:07}") };
        parts.push((part(&no, &e(desc.as_bytes()), [0x00, 0x00, 0x12, 0x3C], qty, flags, branch), vec![stock("L001", [0, 0, 0x1C], 1)], vec!["NOTE"]));
    }
    load(&d, &parts);
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let c = caller("teller", &[("branch", "N")]);
    let descs = Mutex::new(Descs::new(4096));
    let mut held = HashMap::new();
    let mut texts = vec![];
    let mut after: Option<String> = None;
    loop {
        let mut q = vec![("limit", "7")];
        if let Some(a) = &after {
            q.push(("after", a.as_str()));
        }
        let v = http(&app, &c, "PARTDB/PART", &q).unwrap();
        texts.push(v.to_string());
        let qq: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let mut frames = vec![];
        let mut emit = |f: Vec<u8>| {
            frames.extend(f);
            true
        };
        let mut out = RowsOut::new(1, &descs, 1 << 20, &mut emit);
        oliviadb_server::dli::rows(&app, &c, "PARTDB/PART", &qq, &mut out).unwrap();
        out.release();
        drop(out);
        texts.push(String::from_utf8_lossy(&frames).into_owned());
        assert_eq!(decode::answer(&frames, &mut held, true), v, "rows and JSON");
        // Stored bytes of the hidden binary fields must not occur in the frames either.
        for n in v["nodes"].as_array().unwrap() {
            let p = n["path"].as_str().unwrap();
            texts.push(http(&app, &c, p, &[("tree", "true")]).unwrap().to_string());
        }
        match v["next"].as_str() {
            Some(n) => after = Some(n.to_string()),
            None => break,
        }
    }
    let all = texts.join("\n");
    for t in texts.iter().filter(|t| t.starts_with('{')) {
        assert!(!t.contains("\"QTY\"") && !t.contains("\"FLAGS\""), "a hidden field named: {t}");
    }
    for s in &hidden_markers {
        assert!(!all.contains(s.as_str()), "{s} leaked");
    }
    // What the view shows is there: the masks' visible tails and the north parts.
    for (root, _, _) in &parts {
        let no = String::from_utf8(oliviadb_dli::ebcdic::from_ebcdic(&root[..8])).unwrap();
        if no.starts_with('N') {
            assert!(all.contains(no.trim()), "{no} missing");
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The server holds the stores: a DL/I program cannot open them while it runs, and a second
/// server does not start on them; once it is gone, a program opens them again.
#[test]
fn reorg_includes_mapped_dli_storage_and_preserves_a_view() {
    use oliviadb_mcp::HostTools;

    let d = tmp("reorg-mapped");
    load(&d, &sample());
    let mut cfg = config(&d);
    // Two names for the same store must not rewrite it twice. The second name
    // has no view and thus the server would not otherwise open it eagerly.
    cfg.databases.push(("OTHER".into(), d.join("PARTDB")));
    let dli = Dli::open(&cfg).unwrap();
    dli.engine().with_system(|sys| sys.db_mut(1).flush().unwrap());
    let app = app(&d, dli);
    let read = caller("full", &[]);
    let before = http(&app, &read, "PARTDB/PART/P001", &[("tree", "true")]).unwrap();
    let mut admin = caller("operator", &[]);
    admin.identity.profiles = vec![Profile::Admin];
    let tools = oliviadb_server::mcp::DataTools::new(&app, &admin).unwrap();
    let job = tools.call("admin_reorg_start", &json!({})).unwrap().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let report = loop {
        let v = tools.call("admin_reorg_status", &json!({"id": job["id"]})).unwrap().unwrap();
        if v["state"] != "running" {
            break v;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(report["state"], "complete", "{report}");
    let rows = report["trees"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[4]["tree"], "dli/1");
    assert!(rows[4]["before_bytes"].as_u64().unwrap() > 0);
    assert_eq!(http(&app, &read, "PARTDB/PART/P001", &[("tree", "true")]).unwrap(), before);
    drop(tools);
    drop(app);
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_server_holds_its_stores() {
    let d = tmp("held");
    load(&d, &sample());
    let dli = Dli::open(&config(&d)).unwrap();
    let r = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default());
    assert!(matches!(r, Err(oliviadb_dli::Error::Engine(oliviadb_core::Error::InUse(_)))), "{:?}", r.err());
    // The mapped database's own store is held too (opened at start, not at the first read).
    let r = oliviadb_core::Db::open(OsVfs::arc(), d.join("PARTDB").to_str().unwrap(), Options::default(), Arc::new(oliviadb_core::clock::SystemClock));
    let m = match r {
        Err(oliviadb_core::Error::InUse(m)) => m,
        o => panic!("{:?}", o.err()),
    };
    assert!(m.contains(&std::process::id().to_string()), "{m}");
    let again = Dli::open(&config(&d)).err().unwrap();
    assert!(again.contains("in use"), "{again}");
    drop(dli);
    System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).expect("free once the server is gone");
    let _ = std::fs::remove_dir_all(&d);
}

/// The same databases over MCP (`POST /mcp`, tool `dli_read`, docs/mcp.md "Data of the
/// server"): the view PSB decides what each caller reads, as for `GET /v1/dli/...`. The
/// expectations are those of `a_view_shows_what_its_psb_grants` (from the DBD, the view
/// PSBs and the parts written by `sample`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dli_read_over_mcp_as_the_view_psb_grants() {
    use http_body_util::BodyExt;
    let d = tmp("mcp");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let proto = oliviadb_server::mcp::PROTOCOL;
    let rpc = |c: Caller, method: &'static str, mut params: Value| {
        let app = app.clone();
        async move {
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": proto});
            let mut h = hyper::HeaderMap::new();
            h.insert("mcp-protocol-version", proto.parse().unwrap());
            h.insert("mcp-method", method.parse().unwrap());
            if let Some(n) = params["name"].as_str() {
                h.insert("mcp-name", n.parse().unwrap());
            }
            let msg = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            let r = oliviadb_server::mcp::post(&app, &c, &h, msg.to_string().as_bytes());
            serde_json::from_slice::<Value>(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
        }
    };
    let read = |c: Caller, args: Value| {
        let rpc = &rpc;
        async move {
            let r = rpc(c, "tools/call", json!({"name": "dli_read", "arguments": args})).await;
            assert!(r.get("error").is_none(), "{r}");
            let sc = r["result"]["structuredContent"].clone();
            if r["result"]["isError"] == true { Err(sc["status"].as_u64().unwrap()) } else { Ok(sc) }
        }
    };
    let north = caller("teller", &[("branch", "N")]);
    let list = rpc(north.clone(), "tools/list", json!({})).await;
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"dli_read"), "{names:?}");
    assert!(!names.contains(&"aggregate_read"), "no native aggregates served here: {names:?}");
    // ROWS: branch N only; SENFLD: no QTY or FLAGS; MASK (PARTIAL,2) of the description.
    let l = read(north.clone(), json!({"path": "PARTDB/PART"})).await.unwrap();
    let nodes = l["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2, "{l}");
    assert_eq!(nodes[0]["fields"], json!({"PARTNO": "P001", "DESC": "****ET", "PRICE": "1250", "BRANCH": "N"}));
    assert_eq!(read(north.clone(), json!({"path": "PARTDB/PART/P002"})).await.unwrap_err(), 404, "another branch");
    assert_eq!(read(north.clone(), json!({"path": "PARTDB/PART/P001/NOTE/~01"})).await.unwrap_err(), 404, "NOTE is not sensitive");
    let t = read(north.clone(), json!({"path": "PARTDB/PART/P001", "tree": true})).await.unwrap();
    let kids: Vec<&String> = t["children"].as_object().unwrap().keys().collect();
    assert_eq!(kids, ["STOCK"]);
    // A listing page: limit and after.
    let full = caller("full", &[]);
    let p = read(full.clone(), json!({"path": "PARTDB/PART", "limit": 2})).await.unwrap();
    assert_eq!((p["nodes"].as_array().unwrap().len(), &p["next"]), (2, &json!("P002")), "{p}");
    let p = read(full.clone(), json!({"path": "PARTDB/PART", "after": "P002"})).await.unwrap();
    assert_eq!(p["nodes"][0]["path"], "PARTDB/PART/P003", "{p}");
    // Twins with ordinals: `next` goes back as it came (OliviaDB/oliviadb#994).
    let p = read(full.clone(), json!({"path": "PARTDB/PART/P001/NOTE", "limit": 1})).await.unwrap();
    assert!(p["next"].is_string(), "{p}");
    let p = read(full.clone(), json!({"path": "PARTDB/PART/P001/NOTE", "after": p["next"]})).await.unwrap();
    assert_eq!(p["nodes"][0]["path"], "PARTDB/PART/P001/NOTE/~02", "{p}");
    // The full view: every field, H as an integer.
    let p2 = read(full, json!({"path": "PARTDB/PART/P002"})).await.unwrap();
    assert_eq!(p2["fields"]["QTY"], -1, "{p2}");
    // No view PSB: nothing.
    assert_eq!(read(caller("nobody", &[]), json!({"path": "PARTDB/PART/P001"})).await.unwrap_err(), 403);
    let _ = std::fs::remove_dir_all(&d);
}

/// Route 0x07 over a real connection: the row form of the HTTP answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_0x07_over_the_native_protocol() {
    let d = tmp("wire");
    load(&d, &sample());
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), l, None, wire::Limits::default(), false));
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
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
    wire::put_lp(&mut b, b"k-full");
    s.write_all(&wire::frame(op::AUTH, 1, &b)).await.unwrap();
    assert_eq!(recv(&mut s, &mut buf).await.op, op::AUTH_OK);
    let mut held = HashMap::new();
    for (stream, path, q) in [(3u32, "PARTDB/PART/P001", vec![("tree", "true")]), (5, "PARTDB/PART", vec![("limit", "2")])] {
        let mut b = vec![route::DLI];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, b"");
        s.write_all(&wire::frame(op::REQUEST, stream, &b)).await.unwrap();
        let mut frames = vec![];
        loop {
            let f = recv(&mut s, &mut buf).await;
            assert_eq!(f.stream, stream);
            assert_ne!(f.op, op::ERROR, "{}", String::from_utf8_lossy(&f.body));
            wire::encode(&mut frames, f.op, f.flags, f.stream, &f.body);
            if f.op == op::ROWS && f.flags & wire::F_MORE == 0 {
                break;
            }
        }
        let got = decode::answer(&frames, &mut held, path.split('/').count().is_multiple_of(2));
        assert_eq!(got, http(&app, &caller("full", &[]), path, &q).unwrap(), "{path}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A view reads through a PSB that gives the segment a read: G, R, D and A (R and D include G), GO.
/// I alone, and O or P alone, give none: the answer is 403 naming the missing read option, as a
/// DL/I program of that PSB gets AM for a get.
#[test]
fn a_views_read_follows_the_processing_options() {
    let d = tmp("procopt");
    load(&d, &sample());
    let letters = ["G", "R", "D", "A", "GO", "GP", "I", "O", "P"];
    let mut cfg = config(&d);
    for l in letters {
        let src = FULL.replace("PROCOPT=G", &format!("PROCOPT={l}")).replace("FULLVIEW", &format!("V{l}"));
        std::fs::write(d.join(format!("v{l}.psb")), src).unwrap();
        cfg.views.push((format!("v{l}"), d.join(format!("v{l}.psb"))));
    }
    let app = app(&d, Dli::open(&cfg).unwrap());
    for l in letters {
        let r = http(&app, &caller(&format!("v{l}"), &[]), "PARTDB/PART", &[]);
        if matches!(l, "G" | "R" | "D" | "A" | "GO" | "GP") {
            assert_eq!(r.unwrap()["nodes"].as_array().unwrap().len(), 3, "PROCOPT={l}");
        } else {
            let (s, m) = r.unwrap_err();
            assert!(s == 403 && m.contains("no read PROCOPT"), "PROCOPT={l}: {s} {m}");
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The change stream of the open-core server has no layer 1: a database of the dli section is
/// refused by saying whose stream it is on (docs/network-api.md "Change stream",
/// OliviaDB/oliviadb#914). A principal without a view of it learns nothing about it.
#[test]
fn a_dli_database_has_no_change_stream_here_and_the_refusal_says_so() {
    let dir = tmp("changes");
    load(&dir, &sample());
    let app = app(&dir, Dli::open(&config(&dir)).unwrap());
    let ask = |who: &str, path: &str| oliviadb_server::cdc::batch(&app, &caller(who, &[]), &[path.to_string()], "start", 10).unwrap_err();
    for path in ["PARTDB", "PARTDB/PART"] {
        let p = ask("full", path);
        assert_eq!(p.status, 422, "{}", p.detail);
        assert_eq!(p.detail, "PARTDB is a DL/I database of the dli section; its changes are streamed by the Enterprise replica (layer 1), not by this server");
    }
    assert_eq!(ask("nobody", "PARTDB").detail, "no aggregate \"PARTDB\" (this server streams: MEMORY)");
}

/// Deletes one segment with a DL/I program while the server is down: GHU of the root, then
/// with `child` the nth GHNP of that segment type, then DLET.
fn delete(dir: &Path, root: &str, child: Option<(&str, usize)>) {
    let mut sys = System::open(OsVfs::arc(), dir.join("system").to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&dir.join("library")).unwrap();
    sys.map_database("PARTDB", dir.join("PARTDB").to_str().unwrap()).unwrap();
    let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut io = vec![0u8; 64];
    let ssa = e(format!("PART    (PARTNO  = {root:<8})").as_bytes());
    assert_eq!(p.call(&mut sys, &e(b"GHU "), PcbRef::Db(0), &mut m, &mut io, &[&ssa]), Status::OK);
    if let Some((seg, nth)) = child {
        let ssa = e(format!("{seg:<8} ").as_bytes());
        for _ in 0..nth {
            assert_eq!(p.call(&mut sys, &e(b"GHNP"), PcbRef::Db(0), &mut m, &mut io, &[&ssa]), Status::OK);
        }
    }
    assert_eq!(p.call(&mut sys, &e(b"DLET"), PcbRef::Db(0), &mut m, &mut io, &[]), Status::OK);
    p.terminate(&mut sys).unwrap();
}

/// A listing resumed after a segment that was deleted between the two pages goes on with the
/// segments that follow it in hierarchic sequence: roots, children, twins without a sequence
/// field and twins of a sequence field that is not unique (OliviaDB/oliviadb#994).
#[test]
fn a_page_after_a_deleted_segment_goes_on() {
    for keyed_notes in [false, true] {
        let d = tmp(if keyed_notes { "resume-keyed" } else { "resume" });
        let parts: Vec<Part> = ["P001", "P002", "P003", "P004"]
            .iter()
            .map(|no| {
                (
                    part(no, &e(b"WIDGET"), [0, 0, 0, 0x0C], 0, [0, 0], "N"),
                    if *no == "P001" { ["L001", "L002", "L003"].iter().map(|l| stock(l, [0, 0, 0x0C], 1)).collect() } else { vec![] },
                    if *no == "P001" { vec!["AAA", "BBB", "CCC", "DDD"] } else { vec![] },
                )
            })
            .collect();
        // With `keyed_notes` the NOTEs have a sequence field that is not unique, so that the
        // four here are told apart by their keys and ordinals.
        let dbd = if keyed_notes { DBD.replace("NAME=TEXT,BYTES=10", "NAME=(TEXT,SEQ,M),BYTES=10") } else { DBD.to_string() };
        load_as(&d, &dbd, &parts);
        let full = caller("full", &[]);
        let open = || app(&d, Dli::open(&config(&d)).unwrap());
        let page = |a: &App, path: &str, after: Option<&str>| {
            let mut q = vec![("limit", "2")];
            if let Some(x) = after {
                q.push(("after", x));
            }
            let v = http(a, &full, path, &q).unwrap();
            let descs = Mutex::new(Descs::new(16));
            let r = rows(a, &full, path, &q, &descs, &mut HashMap::new(), 1 << 20);
            assert_eq!(r["nodes"].as_array().unwrap().len(), v["nodes"].as_array().unwrap().len(), "{path} {after:?}");
            let names = v["nodes"].as_array().unwrap().iter().map(|n| {
                let f = &n["fields"];
                f["TEXT"].as_str().or(f["LOC"].as_str()).or(f["PARTNO"].as_str()).unwrap().to_string()
            });
            (names.collect::<Vec<_>>(), v["next"].as_str().map(str::to_string))
        };
        let a = open();
        let (roots, next_root) = page(&a, "PARTDB/PART", None);
        assert_eq!(roots, ["P001", "P002"]);
        let (locs, next_loc) = page(&a, "PARTDB/PART/P001/STOCK", None);
        assert_eq!(locs, ["L001", "L002"]);
        let (notes, next_note) = page(&a, "PARTDB/PART/P001/NOTE", None);
        assert_eq!(notes, ["AAA", "BBB"]);
        drop(a);
        // The last segment of each page, and one before it for the twins: positions move.
        delete(&d, "P001", Some(("STOCK", 2)));
        delete(&d, "P001", Some(("NOTE", 2)));
        delete(&d, "P001", Some(("NOTE", 1)));
        delete(&d, "P002", None);
        let a = open();
        assert_eq!(page(&a, "PARTDB/PART", next_root.as_deref()).0, ["P003", "P004"]);
        assert_eq!(page(&a, "PARTDB/PART/P001/STOCK", next_loc.as_deref()), (vec!["L003".to_string()], None));
        assert_eq!(page(&a, "PARTDB/PART/P001/NOTE", next_note.as_deref()), (vec!["CCC".to_string(), "DDD".to_string()], None));
        // A key given by hand need not be one that is there.
        assert_eq!(page(&a, "PARTDB/PART", Some("P0025")).0, ["P003", "P004"]);
        // An empty `after` is no `after`.
        assert_eq!(page(&a, "PARTDB/PART", Some("")).0, ["P001", "P003"]);
        // What the key cannot hold, what the code page lacks, a twin that is not there and a
        // continuation of another listing are refused, not answered with an empty page.
        let refused = |path: &str, after: &str| http(&a, &full, path, &[("after", after)]).unwrap_err();
        let (st, why) = refused("PARTDB/PART", "A\u{20AC}");
        assert_eq!(st, 422, "{why}");
        assert!(why.contains("PART.PARTNO") && why.contains("U+20AC is not in code page IBM037"), "{why}");
        assert_eq!(refused("PARTDB/PART", "P00000000001").0, 422);
        let absent = if keyed_notes { "DDD~09" } else { "~09" };
        assert_eq!(refused("PARTDB/PART/P001/NOTE", absent).0, 422);
        assert_eq!(refused("PARTDB/PART/P003/NOTE", next_note.as_deref().unwrap()).0, 422);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// A character of the data's code page beyond ASCII is one character in every field that
/// holds it, the key field included, not `x:` and the bytes (OliviaDB/oliviadb#996). X'51'
/// is é in IBM037, two bytes in UTF-8: a field of n bytes is at most 2n there.
#[test]
fn a_letter_of_the_code_page_is_text() {
    let d = tmp("letters");
    let mut p = part("P001", &[0x51; 12], [0, 0, 0, 0x0C], 0, [0, 0], "N");
    p[1] = 0x51;
    load(&d, &[(p, vec![], vec![])]);
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let full = caller("full", &[]);
    let path = "PARTDB/PART/P%C3%A901";
    let v = http(&app, &full, path, &[]).unwrap();
    assert_eq!(v["key"]["PARTNO"], "P\u{e9}01", "{v}");
    assert_eq!(v["fields"]["PARTNO"], "P\u{e9}01", "{v}");
    assert_eq!(v["fields"]["DESC"], "\u{e9}".repeat(12), "{v}");
    let descs = Mutex::new(Descs::new(16));
    assert_eq!(without_version(rows(&app, &full, path, &[], &descs, &mut HashMap::new(), 1 << 20)), without_version(v));
    let _ = std::fs::remove_dir_all(&d);
}

/// A view that masks the key field or leaves it out (SENFLD) names the segment by sealed names:
/// the key is in no answer, in neither form, and is refused as an address (docs/agent-data.md,
/// "What does not leak").
#[test]
fn a_view_that_withholds_a_key_field_names_nodes_by_sealed_names() {
    let d = tmp("withheld");
    load(&d, &sample());
    let masked = teller().replace("FIELD=DESC,HOW=(PARTIAL,2)", "FIELD=PARTNO,HOW=REDACT");
    let left_out = teller().replace("         SENFLD NAME=PARTNO,START=1\n", "");
    let mut cfg = config(&d);
    for (name, src) in [("masked", masked), ("leftout", left_out)] {
        std::fs::write(d.join(format!("{name}.psb")), src).unwrap();
        cfg.views.push((name.into(), d.join(format!("{name}.psb"))));
    }
    let app = app(&d, Dli::open(&cfg).unwrap());
    {
        let name = "masked";
        let c = caller(name, &[("branch", "N")]);
        let l = http(&app, &c, "PARTDB/PART", &[]).unwrap();
        let t = http(&app, &c, "PARTDB/PART", &[("limit", "1")]).unwrap();
        assert!(!l.to_string().contains("P00") && !t.to_string().contains("P00"), "{name}: {l} {t}");
        let after = t["next"].as_str().unwrap();
        let second = http(&app, &c, "PARTDB/PART", &[("limit", "1"), ("after", after)]).unwrap();
        assert_eq!(second["nodes"][0]["fields"], l["nodes"][1]["fields"], "{name}: {second}");
        // The sealed path reads the same node again, and its children.
        let path = l["nodes"][0]["path"].as_str().unwrap();
        let one = http(&app, &c, path, &[]).unwrap();
        assert_eq!(one["fields"], l["nodes"][0]["fields"], "{name}: {one}");
        let tree = http(&app, &c, path, &[("tree", "true")]).unwrap();
        let stock = http(&app, &c, &format!("{path}/STOCK"), &[]).unwrap();
        assert!(!tree.to_string().contains("P00") && !stock.to_string().contains("P00"), "{name}: {tree} {stock}");
        let descs = Mutex::new(Descs::new(1024));
        let row = rows(&app, &c, "PARTDB/PART", &[], &descs, &mut HashMap::new(), 1 << 20);
        assert!(!row.to_string().contains("P00"), "{name}: {row}");
        // The key itself is no address, whether the node exists or not; nor is another view's name.
        assert_eq!(http(&app, &c, "PARTDB/PART/P001", &[]).unwrap_err().0, 404);
        assert_eq!(http(&app, &c, "PARTDB/PART/P999", &[]).unwrap_err().0, 404);
        assert_eq!(http(&app, &caller("teller", &[("branch", "N")]), path, &[]).unwrap_err().0, 404);
    }
    // SENFLD leaving the key out does not withhold it: it is in the path, not among the fields.
    let l = http(&app, &caller("leftout", &[("branch", "N")]), "PARTDB/PART/P001", &[]).unwrap();
    assert_eq!(l["path"], "PARTDB/PART/P001", "{l}");
    assert!(l["fields"].get("PARTNO").is_none(), "{l}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A stored entry whose path key does not parse by the DBD, written beside the engine under the
/// first root: what releases up to 0.6.10 could leave. A read that meets it is refused, as a DL/I
/// call answers AO there, instead of answering without it (docs/runbooks/incidents.md, "A DL/I
/// database damaged by a path insert").
#[test]
fn a_read_that_meets_a_damaged_entry_is_refused() {
    let d = tmp("damaged");
    load(&d, &sample());
    let store = d.join("PARTDB").to_str().unwrap().to_string();
    let mut sys = System::open(OsVfs::arc(), &store, Options::default()).unwrap();
    let mut entries = vec![];
    let mut it = sys.db.iter(sys.db.last_ts());
    it.seek(&[0, 1]).unwrap();
    while it.valid() && it.key().starts_with(&[0, 1]) {
        entries.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    drop(it);
    // The first root and its first STOCK (namespace 2, then per level a type code 2 and a key).
    let root = entries[0].clone();
    let stock = entries.iter().find(|e| e.0.len() > root.0.len()).unwrap().clone();
    // Under P001 a type the DBD lacks; and a STOCK stored without its PART.
    let ops =
        [([&root.0[..], &[0xEE, 0xEE, 0, 0]].concat(), Some(root.1.clone())), ([&stock.0[..2], &stock.0[root.0.len()..]].concat(), Some(stock.1.clone()))];
    sys.db.commit(&ops).unwrap();
    drop(sys);

    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let c = caller("full", &[]);
    for (path, q) in [("PARTDB/PART/P001", &[("tree", "true")][..]), ("PARTDB/PART/P001/STOCK", &[]), ("PARTDB/PART/P002/STOCK", &[])] {
        let (status, detail) = http(&app, &c, path, q).unwrap_err();
        assert_eq!(status, 500, "{path}: {detail}");
        assert!(detail.contains("bad-path-key") && detail.contains("docs/runbooks/incidents.md"), "{path}: {detail}");
    }
    // Reads that do not meet a damaged entry answer as before: the roots, a root itself,
    // another record.
    for path in ["PARTDB/PART", "PARTDB/PART/P001"] {
        assert!(http(&app, &c, path, &[]).is_ok(), "{path}");
    }
    assert!(http(&app, &c, "PARTDB/PART/P002", &[("tree", "true")]).is_ok());

    let psb = oliviadb_dli_view::agentpsb::AgentPsb::parse(FULL).unwrap();
    let user = oliviadb_sql::server::User {
        verifier: oliviadb_sql::wire::Verifier::from_password("x", b"0123456789abcdef", 4096),
        psb,
        attrs: HashMap::new(),
        limits: oliviadb_sql::exec::Limits { scan_rows: None, timeout_ms: Some(10_000) },
        profile: true,
    };
    let provider = oliviadb_sql::data::DliProvider {
        src: Arc::new(app.dli.as_ref().unwrap().sql_source(&["PARTDB"]).unwrap()),
        users: HashMap::from([("u".to_string(), user)]),
        writes: None,
    };
    use oliviadb_sql::data::Provider;
    let limits = provider.user("u").unwrap().1;
    let (tables, data) = provider.open("u", [0; 32], None).unwrap();
    let mut s = oliviadb_sql::exec::Session::with_data(tables, data, limits);
    let err = s.query("SELECT count(*) FROM partdb.stock").map(|_| ()).unwrap_err().to_string();
    assert!(err.contains("bad-path-key"), "{err}");
    let _ = std::fs::remove_dir_all(&d);
}

const VARDBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=6
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         SEGM  NAME=ITEM,PARENT=PART,BYTES=(14,6)
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=4,START=3,TYPE=C
         FIELD NAME=BRANCH,BYTES=4,START=7,TYPE=C
         FIELD NAME=TAIL,BYTES=4,START=11,TYPE=C
         DBDGEN
         FINISH
         END
";

/// A ROWS rule never shows a segment because its field cannot be judged (docs/agent-data.md):
/// a variable-length segment (its two-byte length first, counting itself: IMS 15 Database
/// Administration, "Variable-length segments") too short for the field or cut in it, or field
/// bytes that are no value, are hidden under NE; the parent, which has no such field by
/// design, is shown.
#[test]
fn a_rows_rule_hides_a_segment_too_short_for_its_field() {
    let d = tmp("rowsne");
    let lib = d.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("PARTDB.dbd"), VARDBD).unwrap();
    std::fs::write(
        lib.join("PARTLOAD.psb"),
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
",
    )
    .unwrap();
    for (file, rule) in [("teller.psb", "OP=NE,VALUE=NRTH"), ("full.psb", "OP=NE,VALUE=$USER.REGION")] {
        let psb = format!(
            "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=NARROW
{:<71}X
               {rule}
         END
",
            "         ROWS  DBDNAME=PARTDB,SEGMENT=ITEM,FIELD=BRANCH,"
        );
        std::fs::write(d.join(file), psb).unwrap();
    }
    let mut sys = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&lib).unwrap();
    sys.map_database("PARTDB", d.join("PARTDB").to_str().unwrap()).unwrap();
    let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
    let mut isrt = |sys: &mut System, io: &[u8], ssas: &[&[u8]]| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = io.to_vec();
        assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, ssas), Status::OK);
    };
    isrt(&mut sys, &e(b"P00001"), &[&e(b"PART     ")]);
    for (no, rest) in [("I001", e(b"SOUTTAIL")), ("I002", e(b"NRTHTAIL")), ("I003", vec![]), ("I004", e(b"NR")), ("I005", vec![0; 4])] {
        let mut io = ((6 + rest.len()) as u16).to_be_bytes().to_vec();
        io.extend(e(no.as_bytes()));
        io.extend(rest);
        isrt(&mut sys, &io, &[&e(b"PART    (PARTNO  = P00001)"), &e(b"ITEM     ")]);
    }
    p.terminate(&mut sys).unwrap();
    drop(sys);
    let app = app(&d, Dli::open(&config(&d)).unwrap());
    let texts = |c: &Caller, path: &str| -> Vec<String> {
        let l = http(&app, c, path, &[]).unwrap();
        l["nodes"].as_array().unwrap().iter().map(|n| n["key"].as_object().unwrap().values().next().unwrap().as_str().unwrap().to_string()).collect()
    };
    let narrow = caller("teller", &[]);
    assert_eq!(texts(&narrow, "PARTDB/PART/P00001/ITEM"), ["I001"]);
    assert_eq!(texts(&narrow, "PARTDB/PART"), ["P00001"]);
    assert_eq!(http(&app, &narrow, "PARTDB/PART/P00001/ITEM/I001", &[]).map(|_| ()), Ok(()));
    for hidden in ["I002", "I003", "I004", "I005"] {
        assert_eq!(http(&app, &narrow, &format!("PARTDB/PART/P00001/ITEM/{hidden}"), &[]).unwrap_err().0, 404, "{hidden}");
    }
    let t = http(&app, &narrow, "PARTDB/PART/P00001", &[("tree", "true")]).unwrap();
    assert_eq!(t["children"]["ITEM"].as_array().unwrap().len(), 1, "{t}");
    // The attribute the rule names is not the user's: nothing under it is shown.
    assert_eq!(texts(&caller("full", &[]), "PARTDB/PART/P00001/ITEM"), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&d);
}
