// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The layout registry (spec/schema.md 4.2): content-addressed entries with local numbers,
//! sources as metadata, defaults valid from a version, program bindings, refusal of
//! registration on a node that may not register, entries kept across a reopen.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::System;
use oliviadb_dli::registry::Registration;
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=10
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=6
         FIELD NAME=NTEXT,BYTES=6,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

fn open(vfs: &Arc<SimVfs>) -> System {
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "lr", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys
}

fn cust(name: &str, extra: &str, source: Option<&str>) -> String {
    let src = source.map(|s| format!(",\"source\":{{\"kind\":\"java\",\"name\":\"{s}\"}}")).unwrap_or_default();
    format!(
        "{{\"fields\":[{{\"encoding\":\"char(37)\",\"length\":4,\"name\":\"CNO\",\"number\":1,\"offset\":0}},\
         {{\"encoding\":\"{extra}\",\"length\":6,\"name\":\"{name}\",\"number\":2,\"offset\":4}}],\
         \"ims\":{{\"dbd\":\"CUSTDB\"}},\"length\":10,\"node_type\":\"CUST\"{src},\"variants\":[]}}"
    )
}

#[test]
fn registry() {
    let vfs = SimVfs::new(7);
    let mut sys = open(&vfs);
    let a = sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", Some("a.Cust"))).unwrap();
    assert_eq!(a.number, 1);
    // The same bytes from another source: the same layout, the source added.
    let b = sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", Some("b.Customer"))).unwrap();
    assert_eq!((b.number, b.digest), (1, a.digest));
    assert_eq!(b.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["a.Cust", "b.Customer"]);
    // Another encoding is another layout.
    let c = sys.register_layout("CUSTDB", &cust("CBAL", "packed", None)).unwrap();
    assert_eq!(c.number, 2);
    assert_ne!(c.digest, a.digest);
    assert_eq!(sys.layout_by_number("CUSTDB", 2, u64::MAX).unwrap().unwrap().digest, c.digest);
    // Refused: unknown node type, another database, longer than the segment.
    assert!(sys.register_layout("CUSTDB", &cust("X", "bytes", None).replace("\"CUST\"", "\"ACCT\"")).is_err());
    assert!(sys.register_layout("CUSTDB", &cust("X", "bytes", None).replace("{\"dbd\":\"CUSTDB\"}", "{\"dbd\":\"OTHER\"}")).is_err());
    assert!(sys.register_layout("CUSTDB", &cust("X", "bytes", None).replace("\"length\":10", "\"length\":11")).is_err());

    // Defaults are versioned: a read as of a version sees the default valid then.
    sys.set_default_layout("CUSTDB", "CUST", 1).unwrap();
    let v1 = sys.db.last_ts();
    sys.set_default_layout("CUSTDB", "CUST", 2).unwrap();
    assert_eq!(sys.default_layout("CUSTDB", "CUST", v1).unwrap(), Some(1));
    assert_eq!(sys.default_layout("CUSTDB", "CUST", u64::MAX).unwrap(), Some(2));
    assert!(sys.set_default_layout("CUSTDB", "CUST", 9).is_err(), "an unknown number");
    // A program's binding wins over the default.
    sys.bind_layout("PGMA", "CUSTDB", "CUST", 1).unwrap();
    assert_eq!(sys.writer_layout(Some("PGMA"), "CUSTDB", "CUST").unwrap(), 1);
    assert_eq!(sys.writer_layout(Some("PGMB"), "CUSTDB", "CUST").unwrap(), 2);
    assert_eq!(sys.writer_layout(None, "CUSTDB", "NOTE").unwrap(), 0);

    // A node that may not register (a standby, a promoted standby) uses what is there.
    sys.layout_registration = Registration::Refused("standby".into());
    assert!(sys.register_layout("CUSTDB", &cust("CNAME", "zoned", None)).is_err());
    assert!(sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", Some("c.New"))).is_err(), "adding a source is a registration");
    assert_eq!(sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", Some("a.Cust"))).unwrap().number, 1, "a known layout and source");
    drop(sys);

    // Kept across a reopen.
    let mut sys = open(&vfs);
    let e = sys.layout_by_digest("CUSTDB", &a.digest).unwrap().unwrap();
    assert_eq!(e.number, 1);
    assert_eq!(e.layout.canonical(), a.layout.canonical());
    assert_eq!(sys.register_layout("CUSTDB", &cust("CNAME", "zoned", None)).unwrap().number, 3);
}

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=NOTE,PARENT=CUST
         PSBGEN LANG=COBOL,PSBNAME=CPSB
         END
";

/// The stored value of the segment at the first key under a prefix of the store.
fn stored(sys: &mut System, nth: usize) -> Vec<u8> {
    let st = sys.store("CUSTDB").unwrap();
    let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
    it.seek(&st.prefix()).unwrap();
    for _ in 0..nth {
        it.next().unwrap();
    }
    assert!(it.valid() && it.key().starts_with(&st.prefix()));
    it.value().to_vec()
}

#[test]
fn writer_layout_in_the_version_header() {
    use oliviadb_dli::ebcdic::to_ebcdic as e;
    use oliviadb_dli::{PcbRef, Runtime, Status};
    const RT: Runtime = Runtime::EBCDIC;
    let vfs = SimVfs::new(9);
    let mut sys = open(&vfs);
    sys.define_psb(PSB).unwrap();
    let l1 = sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", None)).unwrap().number;
    let l2 = sys.register_layout("CUSTDB", &cust("CBAL", "packed", None)).unwrap().number;
    let isrt = |sys: &mut System, p: &mut oliviadb_dli::Program, data: &[u8], seg: &str| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = data.to_vec();
        assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, &[&e(format!("{seg:<9}").as_bytes())]), Status::OK);
    };
    // No layout known: the header says none (one byte, 0).
    let mut p = sys.schedule("CPSB", RT).unwrap();
    isrt(&mut sys, &mut p, &e(b"C001ALICE "), "CUST");
    p.terminate(&mut sys).unwrap();
    assert_eq!(stored(&mut sys, 0), [&[0u8][..], &e(b"C001ALICE ")].concat());
    // The default of the node type.
    sys.set_default_layout("CUSTDB", "CUST", l1).unwrap();
    let mut p = sys.schedule("CPSB", RT).unwrap();
    isrt(&mut sys, &mut p, &e(b"C002BOB   "), "CUST");
    // Set by the writer for the next call (the Java mapping), with a variant; then the default again.
    p.set_write_layout("CUST", l2, Some(1));
    isrt(&mut sys, &mut p, &e(b"C003CAROL "), "CUST");
    isrt(&mut sys, &mut p, &e(b"C004DAVE  "), "CUST");
    p.terminate(&mut sys).unwrap();
    assert_eq!(stored(&mut sys, 1)[..2], [1, l1 as u8]);
    assert_eq!(stored(&mut sys, 2)[..4], [3, l2 as u8, 1, e(b"C")[0]]);
    assert_eq!(stored(&mut sys, 3)[..2], [1, l1 as u8]);
    // A program bound to a layout (the semantic catalog's binding), by its name.
    sys.bind_layout("PAYROLL", "CUSTDB", "CUST", l2).unwrap();
    let mut p = sys.schedule("CPSB", RT).unwrap();
    p.set_program_name(&mut sys, "PAYROLL").unwrap();
    isrt(&mut sys, &mut p, &e(b"C005EVE   "), "CUST");
    // DL/I sees the segment bytes only.
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut io = vec![0u8; 10];
    assert_eq!(p.call(&mut sys, &e(b"GU  "), PcbRef::Db(0), &mut m, &mut io, &[&e(b"CUST     ")]), Status::OK);
    assert_eq!(io, e(b"C001ALICE "));
    p.terminate(&mut sys).unwrap();
    assert_eq!(stored(&mut sys, 4)[..2], [1, l2 as u8]);
    // OliviaDB's own unload holds the segment bytes, without headers.
    let mut out = vec![];
    sys.export_database("CUSTDB", &mut out).unwrap();
    assert!(out.windows(10).any(|w| w == e(b"C003CAROL ")));
    assert!(!out.windows(3).any(|w| w == [3, l2 as u8, 1]));
}

#[test]
fn a_store_made_before_headers_keeps_its_format() {
    use oliviadb_dli::ebcdic::to_ebcdic as e;
    use oliviadb_dli::{PcbRef, Runtime, Status};
    let vfs = SimVfs::new(11);
    {
        // The catalog as an older version left it: the database's namespace, no header marker.
        let v: Arc<dyn Vfs> = vfs.clone();
        let mut sys = System::open(v, "lr", Options::tiny()).unwrap();
        let mut t = oliviadb_core::Txn::latest();
        t.put(b"\0\0dbd:CUSTDB", &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
        t.put(b"\0\0next-ns", &[0, 2]);
        t.commit(&mut sys.db).unwrap();
    }
    let mut sys = open(&vfs);
    sys.define_psb(PSB).unwrap();
    let mut p = sys.schedule("CPSB", Runtime::EBCDIC).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut io = e(b"C001ALICE ");
    assert_eq!(p.call(&mut sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, &[&e(b"CUST     ")]), Status::OK);
    p.terminate(&mut sys).unwrap();
    assert!(!sys.store("CUSTDB").unwrap().meta);
    assert_eq!(stored(&mut sys, 0), e(b"C001ALICE "));
}

/// JSON export decodes each version by the layout its writer recorded: the same segment
/// written first with one layout and then replaced with another reads, as of each version,
/// in the layout of that version; a version written before the node type had a default
/// stays undecoded even after a default is set.
#[test]
fn export_decodes_by_the_writer_layout() {
    use oliviadb_dli::ebcdic::to_ebcdic as e;
    use oliviadb_dli::{PcbRef, Runtime, Status};
    let vfs = SimVfs::new(13);
    let mut sys = open(&vfs);
    sys.define_psb(PSB).unwrap();
    let text = sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", None)).unwrap().number;
    let packed = sys.register_layout("CUSTDB", &cust("CBAL", "packed", None)).unwrap().number;
    let call = |sys: &mut System, p: &mut oliviadb_dli::Program, f: &[u8], io: &mut [u8], ssa: &[u8]| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let ssas: Vec<&[u8]> = if ssa.is_empty() { vec![] } else { vec![ssa] };
        assert_eq!(p.call(sys, &e(f), PcbRef::Db(0), &mut m, io, &ssas), Status::OK);
    };
    // A note written before NOTE had a default.
    let mut p = sys.schedule("CPSB", Runtime::EBCDIC).unwrap();
    p.set_write_layout("CUST", text, None);
    call(&mut sys, &mut p, b"ISRT", &mut e(b"C001ALICE "), &e(b"CUST     "));
    call(&mut sys, &mut p, b"ISRT", &mut e(b"HELLO "), &e(b"NOTE     "));
    p.terminate(&mut sys).unwrap();
    let v1 = sys.db.last_ts();
    // The customer replaced by a writer with the packed layout (no decimal places): -500.
    let mut p = sys.schedule("CPSB", Runtime::EBCDIC).unwrap();
    let mut io = vec![0u8; 10];
    call(&mut sys, &mut p, b"GHU ", &mut io, &e(b"CUST     "));
    let mut new = e(b"C001");
    new.extend_from_slice(&[0, 0, 0, 0, 0x50, 0x0D]);
    p.set_write_layout("CUST", packed, None);
    call(&mut sys, &mut p, b"REPL", &mut new, &[]);
    p.terminate(&mut sys).unwrap();
    let lnote = sys
        .register_layout("CUSTDB", "{\"fields\":[{\"encoding\":\"char(37)\",\"length\":6,\"name\":\"NTEXT\",\"number\":1,\"offset\":0}],\"ims\":{\"dbd\":\"CUSTDB\"},\"length\":6,\"node_type\":\"NOTE\",\"variants\":[]}")
        .unwrap().number;
    sys.set_default_layout("CUSTDB", "NOTE", lnote).unwrap();
    let id = |n: u32, sys: &mut System| sys.layout_by_number("CUSTDB", n, u64::MAX).unwrap().unwrap().id();
    let (tid, pid) = (id(text, &mut sys), id(packed, &mut sys));
    let mut old = vec![];
    sys.export_json("CUSTDB", v1, &mut old).unwrap();
    assert_eq!(
        String::from_utf8(old).unwrap(),
        format!(
            "{{\"children\":[{{\"data\":\"x:C8C5D3D3D640\",\"layout\":null,\"segment\":\"NOTE\"}}],\"dbd\":\"CUSTDB\",\"fields\":{{\"CNAME\":\"ALICE\",\"CNO\":\"C001\"}},\"layout\":\"{tid}\",\"segment\":\"CUST\"}}\n"
        )
    );
    let mut now = vec![];
    assert_eq!(sys.export_json("CUSTDB", u64::MAX, &mut now).unwrap(), 2);
    assert_eq!(
        String::from_utf8(now).unwrap(),
        format!(
            "{{\"children\":[{{\"data\":\"x:C8C5D3D3D640\",\"layout\":null,\"segment\":\"NOTE\"}}],\"dbd\":\"CUSTDB\",\"fields\":{{\"CBAL\":-500,\"CNO\":\"C001\"}},\"layout\":\"{pid}\",\"segment\":\"CUST\"}}\n"
        )
    );
}

/// Unload format 2 keeps the writer layouts across stores: a database whose versions record
/// two layouts (and a variant) is unloaded and reloaded into another store whose registry
/// numbers differently; there the segments decode by the same layouts (the JSON export is
/// the same) and DL/I sees the same bytes. Version 1 files still load (default layouts).
#[test]
fn unload_format_2_keeps_writer_layouts() {
    use oliviadb_dli::ebcdic::to_ebcdic as e;
    use oliviadb_dli::{PcbRef, Runtime, Status};
    let src_vfs = SimVfs::new(21);
    let mut src = open(&src_vfs);
    src.define_psb(PSB).unwrap();
    let text = src.register_layout("CUSTDB", &cust("CNAME", "char(37)", Some("a.Cust"))).unwrap().number;
    let packed = src.register_layout("CUSTDB", &cust("CBAL", "packed", None)).unwrap().number;
    let mut p = src.schedule("CPSB", Runtime::EBCDIC).unwrap();
    for (data, l, v) in [(e(b"C001ALICE "), text, None), ([e(b"C002"), vec![0, 0, 0, 0, 0x50, 0x0D]].concat(), packed, Some(2)), (e(b"C003CAROL "), 0, None)] {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        p.set_write_layout("CUST", l, v);
        let mut io = data.clone();
        assert_eq!(p.call(&mut src, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, &[&e(b"CUST     ")]), Status::OK);
    }
    p.terminate(&mut src).unwrap();
    let mut file = vec![];
    assert_eq!(src.export_database_layouts("CUSTDB", &mut file).unwrap(), 3);
    assert_eq!(&file[..8], b"HDBUNL02");
    let mut want = vec![];
    src.export_json("CUSTDB", u64::MAX, &mut want).unwrap();

    let dst_vfs = SimVfs::new(22);
    let mut dst = open(&dst_vfs);
    // Another layout first: the reloaded ones get other numbers here.
    dst.register_layout("CUSTDB", &cust("CX", "bytes", None)).unwrap();
    assert_eq!(dst.import_database("CUSTDB", &mut file.as_slice(), Runtime::EBCDIC).unwrap(), 3);
    let mut got = vec![];
    dst.export_json("CUSTDB", u64::MAX, &mut got).unwrap();
    assert_eq!(String::from_utf8(got).unwrap(), String::from_utf8(want).unwrap());
    let moved = dst.layout_by_digest("CUSTDB", &src.layout_by_number("CUSTDB", packed, u64::MAX).unwrap().unwrap().digest).unwrap().unwrap();
    assert_ne!(moved.number, packed, "renumbered by digest");
    let text_entry = dst.layout_by_digest("CUSTDB", &src.layout_by_number("CUSTDB", text, u64::MAX).unwrap().unwrap().digest).unwrap().unwrap();
    assert_eq!(text_entry.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), Vec::<&str>::new(), "sources are not part of the file");
    // DL/I: the same bytes.
    let (mut a, mut b) = (vec![], vec![]);
    src.export_database("CUSTDB", &mut a).unwrap();
    dst.export_database("CUSTDB", &mut b).unwrap();
    assert_eq!(a, b);
    // Version 1 loads too.
    let v1_vfs = SimVfs::new(23);
    let mut v1 = open(&v1_vfs);
    assert_eq!(v1.import_database("CUSTDB", &mut a.as_slice(), Runtime::EBCDIC).unwrap(), 3);
}

/// Sources with their text (spec/schema.md 4.2): the text is kept once under its SHA-256,
/// the source's JSON carries the digest, the layout keeps its identity and number; the
/// listing shows every entry with its sources, and the text is read back as given, as of a
/// version (a read before the registration does not see it).
#[test]
fn source_texts_with_the_layouts() {
    let vfs = SimVfs::new(11);
    let mut sys = open(&vfs);
    let copybook = "       01 CUST-REC.\n          05 CNO   PIC X(4).\n          05 CNAME PIC X(6).\n";
    let with_text = |name: &str| {
        cust("CNAME", "char(37)", None).replacen(
            "\"length\":10",
            &format!(
                "\"length\":10,\"source\":{{\"kind\":\"copybook\",\"name\":\"{name}\",\"text\":{}}}",
                oliviadb_core::json::Json::Str(copybook.into()).canonical()
            ),
            1,
        )
    };
    let before = sys.db.last_ts();
    let a = sys.register_layout("CUSTDB", &with_text("CUSTREC")).unwrap();
    let plain = sys.register_layout("CUSTDB", &cust("CNAME", "char(37)", Some("a.Cust"))).unwrap();
    assert_eq!((a.number, plain.number), (1, 1), "a text changes neither identity nor number");
    // A second source with the same text: one copy of the text.
    let b = sys.register_layout("CUSTDB", &with_text("CUSTREC2")).unwrap();
    assert_eq!(b.sources.len(), 3);
    let digest = oliviadb_core::layout::text_digest(copybook);
    let texts = b.sources.iter().filter(|s| s.digest.as_deref() == Some(digest.as_str())).count();
    assert_eq!(texts, 2);
    assert!(b.sources.iter().all(|s| s.text.is_none()), "entries name the text by digest");
    let all = sys.layouts(u64::MAX).unwrap();
    assert_eq!(all.len(), 1);
    let (ix, e) = &all[0];
    assert_eq!((e.number, e.id()), (1, a.id()));
    assert_eq!(sys.layout_source_text(*ix, &digest, u64::MAX).unwrap().as_deref(), Some(copybook));
    assert_eq!(sys.layout_source_text(*ix, &digest, before).unwrap(), None, "not yet registered then");
    assert_eq!(sys.layout_source_text(*ix, "sha256:00", u64::MAX).unwrap(), None);
    drop(sys);
    // Kept across a reopen.
    let sys = open(&vfs);
    let all = sys.layouts(u64::MAX).unwrap();
    assert_eq!(all[0].1.sources.len(), 3);
    assert_eq!(sys.layout_source_text(all[0].0, &digest, u64::MAX).unwrap().as_deref(), Some(copybook));
}
