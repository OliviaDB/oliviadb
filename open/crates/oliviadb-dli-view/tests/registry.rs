// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The semantic catalog's copybook layouts in the layout registry: a segment's layout
//! (packed and character fields, a REDEFINES variant) registered with its copybook as the
//! source and bound to the programs that write it, so their DL/I writes record it.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{Runtime, System};
use oliviadb_dli_view::catalog::{SegmentEntry, SemanticCatalog};
use oliviadb_dli_view::layout::{Cond, Enc, FieldLayout, SegLayout};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=20
         FIELD NAME=(ANO,SEQ,U),BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

fn f(name: &str, offset: usize, len: usize, enc: Enc, cond: Option<(&str, &[&str])>) -> FieldLayout {
    FieldLayout {
        name: name.into(),
        offset,
        len,
        enc,
        description: None,
        labels: vec![],
        cond: cond.map(|(field, values)| Cond { field: field.into(), values: values.iter().map(|v| v.to_string()).collect() }),
    }
}

/// The copybook the test's layout stands for (written here for the test).
const ACCTREC: &str = "       01 ACCT-REC.\n           05 ACCT-NO     PIC X(4).\n           05 ACCT-KIND   PIC X.\n           05 ACCT-BAL    PIC S9(9)V99 COMP-3.\n           05 ACCT-LIMIT  REDEFINES ACCT-BAL PIC 9(9) BINARY.\n";

#[test]
fn catalog_layouts_are_registered_and_bound() {
    let mut cat = SemanticCatalog::default();
    let layout = SegLayout {
        fields: vec![
            f("ACCT-NO", 0, 4, Enc::Char, None),
            f("ACCT-KIND", 4, 1, Enc::Char, None),
            f("ACCT-BAL", 5, 6, Enc::Packed { scale: 2, signed: true }, Some(("ACCT-KIND", &["S"]))),
            f("ACCT-LIMIT", 5, 4, Enc::Binary { scale: 0, signed: false }, Some(("ACCT-KIND", &["C", "L"]))),
        ],
        derived: vec![],
        description: None,
    };
    cat.segments.insert(
        ("ACCTDB".into(), "ACCT".into()),
        SegmentEntry {
            layout,
            source: "ACCTUPD, ACCT-REC, ACCTREC".into(),
            source_text: Some(ACCTREC.into()),
            read_by: Default::default(),
            written_by: ["ACCTUPD".to_string()].into(),
            discriminators: vec![],
        },
    );
    let vfs = SimVfs::new(5);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "cr", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    let got = cat.register_layouts(&mut sys, Runtime::EBCDIC).unwrap();
    assert_eq!(got, [("ACCTDB".to_string(), "ACCT".to_string(), 1)]);
    let e = sys.layout_by_number("ACCTDB", 1, u64::MAX).unwrap().unwrap();
    assert_eq!(
        e.layout.canonical(),
        "{\"fields\":[{\"encoding\":\"char(37)\",\"length\":4,\"name\":\"ACCT-NO\",\"number\":1,\"offset\":0},\
         {\"encoding\":\"char(37)\",\"length\":1,\"name\":\"ACCT-KIND\",\"number\":2,\"offset\":4}],\
         \"ims\":{\"dbd\":\"ACCTDB\"},\"length\":20,\"node_type\":\"ACCT\",\"variants\":[\
         {\"discriminator\":2,\"fields\":[{\"encoding\":\"binary-be\",\"length\":4,\"name\":\"ACCT-LIMIT\",\"number\":4,\"offset\":5,\"scale\":0,\"signed\":false}],\"values\":[\"C\",\"L\"]},\
         {\"discriminator\":2,\"fields\":[{\"encoding\":\"packed\",\"length\":6,\"name\":\"ACCT-BAL\",\"number\":3,\"offset\":5,\"scale\":2,\"signed\":true}],\"values\":[\"S\"]}]}"
    );
    assert_eq!(e.sources[0].kind, "copybook");
    // The copybook's text is kept with the layout, under its digest.
    let d = e.sources[0].digest.clone().unwrap();
    assert_eq!(d, oliviadb_core::layout::text_digest(ACCTREC));
    assert_eq!(sys.layouts(u64::MAX).unwrap()[0].1.sources[0].digest.as_deref(), Some(d.as_str()));
    assert_eq!(sys.layout_source_text(0, &d, u64::MAX).unwrap().as_deref(), Some(ACCTREC));
    // Writes by the program record the copybook's layout; others the default (none here).
    assert_eq!(sys.writer_layout(Some("ACCTUPD"), "ACCTDB", "ACCT").unwrap(), 1);
    assert_eq!(sys.writer_layout(Some("REPORTS"), "ACCTDB", "ACCT").unwrap(), 0);
    // Registering the catalog again changes nothing.
    assert_eq!(cat.register_layouts(&mut sys, Runtime::EBCDIC).unwrap()[0].2, 1);
}

const CDBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=10
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";
const CPSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CUST,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=CPSB
         END
";

fn layout(name: &str, enc: &str) -> String {
    format!(
        "{{\"fields\":[{{\"encoding\":\"char(37)\",\"length\":4,\"name\":\"CNO\",\"number\":1,\"offset\":0}},\
         {{\"encoding\":\"{enc}\",\"length\":6,\"name\":\"{name}\",\"number\":2,\"offset\":4}}],\
         \"ims\":{{\"dbd\":\"CUSTDB\"}},\"length\":10,\"node_type\":\"CUST\",\"variants\":[]}}"
    )
}

/// Reads as of a version decode each version by the layout its writer recorded: the same
/// customer written with a character layout and then replaced with a packed one reads, as
/// of each version, in that version's layout.
#[test]
fn as_of_reads_decode_by_the_writer_layout() {
    use oliviadb_dli::ebcdic::to_ebcdic as e;
    use oliviadb_dli::{PcbRef, Status};
    use oliviadb_memory::operational::{OperationalSource, PathElem};
    let vfs = SimVfs::new(6);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "ao", Options::tiny()).unwrap();
    sys.define_dbd(CDBD).unwrap();
    sys.define_psb(CPSB).unwrap();
    let text = sys.register_layout("CUSTDB", &layout("CNAME", "char(37)")).unwrap().number;
    let packed = sys.register_layout("CUSTDB", &layout("CBAL", "packed")).unwrap().number;
    let call = |sys: &mut System, p: &mut oliviadb_dli::Program, f: &[u8], io: &mut [u8], ssas: &[&[u8]]| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        assert_eq!(p.call(sys, &e(f), PcbRef::Db(0), &mut m, io, ssas), Status::OK);
    };
    let mut p = sys.schedule("CPSB", Runtime::EBCDIC).unwrap();
    p.set_write_layout("CUST", text, None);
    call(&mut sys, &mut p, b"ISRT", &mut e(b"C001ALICE "), &[&e(b"CUST     ")]);
    p.terminate(&mut sys).unwrap();
    let v1 = sys.db.last_ts();
    let mut p = sys.schedule("CPSB", Runtime::EBCDIC).unwrap();
    call(&mut sys, &mut p, b"GHU ", &mut [0u8; 10], &[&e(b"CUST     ")]);
    let mut new = e(b"C001");
    new.extend_from_slice(&[0, 0, 0, 0, 0x50, 0x0D]);
    p.set_write_layout("CUST", packed, None);
    call(&mut sys, &mut p, b"REPL", &mut new, &[]);
    p.terminate(&mut sys).unwrap();
    let src = oliviadb_dli_view::replica::ReplicaSource::new(Arc::new(std::sync::Mutex::new(sys)), &["CUSTDB"], Runtime::EBCDIC).unwrap();
    let root = PathElem { ty: "CUST".into(), key: Some("C001".into()), nth: 1 };
    let fields = |at: u64| src.record("CUSTDB", &root, at).unwrap().remove(0).fields;
    assert_eq!(fields(v1), [("CNO".to_string(), "C001".to_string()), ("CNAME".to_string(), "ALICE".to_string())]);
    assert_eq!(fields(u64::MAX), [("CNO".to_string(), "C001".to_string()), ("CBAL".to_string(), "-500".to_string())]);
}
