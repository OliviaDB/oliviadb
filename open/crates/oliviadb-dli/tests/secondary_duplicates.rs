// SPDX-License-Identifier: Apache-2.0
//! A secondary index with equal keys (`FIELD NAME=(..,SEQ,M)`, no SUBSEQ=) gives every entry,
//! one by one (OliviaDB/oliviadb#1125).
//!
//! IMS Version 15.3 Database Administration, "How a secondary index is stored": pointer
//! segments with duplicate keys exist when keys are not unique, and each is retrieved.
//! Application Programming, "DL/I returns with secondary indexes": the key feedback area holds
//! the search portion of the index key. IMS returns duplicates last-in first-out; OliviaDB in
//! the order of the source segments' keys (docs/dli-coverage.md), which is what is expected here.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

fn dbds(access: &str) -> [String; 3] {
    [
        format!(
            "         DBD   NAME=CUSTDB,ACCESS={access}
         SEGM  NAME=CUST,PARENT=0,BYTES=20
         FIELD NAME=(CNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=CITY,BYTES=4,START=7,TYPE=C
         LCHILD NAME=(XCITY,CIX),PTR=INDX
         XDFLD NAME=CITYX,SRCH=CITY,NULLVAL=BLANK
         SEGM  NAME=ORDERS,PARENT=CUST,BYTES=10
         FIELD NAME=(ORDNO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=ITEM,BYTES=4,START=5,TYPE=C
         LCHILD NAME=(XITEM,IIX),PTR=INDX
         XDFLD NAME=ITEMX,SRCH=ITEM
"
        ),
        "         DBD   NAME=CIX,ACCESS=INDEX
         SEGM  NAME=XCITY,PARENT=0,BYTES=4
         FIELD NAME=(CITY,SEQ,M),BYTES=4,START=1
         LCHILD NAME=(CUST,CUSTDB),INDEX=CITYX,PTR=SNGL
"
        .into(),
        "         DBD   NAME=IIX,ACCESS=INDEX
         SEGM  NAME=XITEM,PARENT=0,BYTES=4
         FIELD NAME=(ITEM,SEQ,M),BYTES=4,START=1
         LCHILD NAME=(ORDERS,CUSTDB),INDEX=ITEMX,PTR=SNGL
"
        .into(),
    ]
}

/// PCB 1: the physical sequence; 2: by city; 3: the city index as a database; 4: by item, the
/// secondary data structure with the customer below the order.
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ORDERS,PARENT=CUST
         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=10,PROCSEQ=CIX
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ORDERS,PARENT=CUST
         PCB   TYPE=DB,DBDNAME=CIX,PROCOPT=G,KEYLEN=4
         SENSEG NAME=XCITY,PARENT=0
         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=14,PROCSEQ=IIX
         SENSEG NAME=ORDERS,PARENT=0
         SENSEG NAME=CUST,PARENT=ORDERS
         PSBGEN LANG=COBOL,PSBNAME=DUPPSB,CMPAT=YES
";

/// Roots by the last byte of their key: any order will do, the index has its own.
struct ByLastByte;
impl oliviadb_dli::randomizer::Randomizer for ByLastByte {
    fn randomize(&self, key: &[u8], rm: &oliviadb_dli::dbd::Rmname) -> (u32, u32) {
        (1 + u32::from(key.last().copied().unwrap_or(0)) % rm.blocks, 1)
    }
}

struct Db {
    sys: System,
    p: Program,
    masks: Vec<Vec<u8>>,
}

impl Db {
    fn new(access: &str) -> Db {
        let v: Arc<dyn Vfs> = SimVfs::new(7);
        let mut sys = System::open(v, "dup", Options::tiny()).unwrap();
        sys.randomizers.register("LASTB", Arc::new(ByLastByte));
        for d in dbds(access) {
            sys.define_dbd(&d).unwrap();
        }
        sys.define_psb(PSB).unwrap();
        let p = sys.schedule("DUPPSB", RT).unwrap();
        let masks = (0..4)
            .map(|i| {
                let mut m = vec![0u8; p.mask_len(PcbRef::Db(i))];
                p.init_mask(PcbRef::Db(i), &mut m);
                m
            })
            .collect();
        let mut db = Db { sys, p, masks };
        // Loaded out of key order. Blank city: not in the index (sparse).
        for (cust, city, orders) in [
            ("E00005", "ROME", &[("0001", "PEAR"), ("0002", "PEAR")][..]),
            ("A00001", "ZUG ", &[("0001", "PEAR")]),
            ("D00004", "ROME", &[]),
            ("B00002", "    ", &[]),
            ("C00003", "ROME", &[("0001", "FIGS")]),
            ("F00006", "OSLO", &[]),
        ] {
            assert_eq!(db.call(1, "ISRT", &format!("{cust}{city}"), &["CUST     "]).0, Status::OK);
            for (no, item) in orders {
                let parent = format!("CUST    (CNO     = {cust})");
                assert_eq!(db.call(1, "ISRT", &format!("{no}{item}"), &[&parent, "ORDERS   "]).0, Status::OK);
            }
        }
        db
    }

    /// The status, and the I/O area's text.
    fn call(&mut self, pcb: usize, func: &str, data: &str, ssas: &[&str]) -> (Status, String) {
        let mut io = vec![b' '; 40];
        io[..data.len()].copy_from_slice(data.as_bytes());
        let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        let f = format!("{func:<4}");
        let st = self.p.call(&mut self.sys, f.as_bytes(), PcbRef::Db(pcb - 1), &mut self.masks[pcb - 1], &mut io, &ssas);
        (st, String::from_utf8_lossy(&io).trim_end().to_string())
    }

    /// The key feedback area of the last call on `pcb` (IMS Application Programming, the
    /// DB PCB mask: its length at byte 28, the area from byte 36).
    fn kfb(&self, pcb: usize) -> String {
        let m = &self.masks[pcb - 1];
        let n = u32::from_be_bytes(m[28..32].try_into().unwrap()) as usize;
        String::from_utf8_lossy(&m[36..36 + n]).into_owned()
    }

    /// The first six bytes of every segment that unqualified `GN`s give until GB.
    fn all(&mut self, pcb: usize, func: &str, ssas: &[&str]) -> Vec<String> {
        let mut out = vec![];
        for _ in 0..40 {
            let (st, data) = self.call(pcb, func, "", ssas);
            if st == Status::GB || st == Status::GE {
                return out;
            }
            assert!(matches!(st, Status::OK | Status::GA | Status::GK), "{st:?} after {out:?}");
            out.push(data.chars().take(8).collect::<String>().trim_end().to_string());
        }
        panic!("no end: {out:?}");
    }
}

const ROME: &str = "CUST    (CITYX   = ROME)";

#[test]
fn every_duplicate_is_read_through_the_index() {
    for access in ["(HIDAM,VSAM)", "(HDAM,VSAM),RMNAME=(LASTB,1,10,100)", "(HISAM,VSAM)"] {
        let mut db = Db::new(access);
        let cust = "CUST     ";
        assert_eq!(db.all(2, "GN", &[cust]), ["F00006OS", "C00003RO", "D00004RO", "E00005RO", "A00001ZU"], "{access}");
        // GU, then GN, qualified by the indexed field; the key feedback is the search field.
        assert_eq!(db.call(2, "GU", "", &[ROME]), (Status::OK, "C00003ROME".into()), "{access}");
        assert_eq!(db.kfb(2), "ROME", "{access}");
        assert_eq!(db.all(2, "GN", &[ROME]), ["D00004RO", "E00005RO"], "{access}");
        assert_eq!(db.call(2, "GU", "", &[ROME]).1, "C00003ROME");
        assert_eq!(db.call(2, "GN", "", &[cust]).1, "D00004ROME", "{access}");
        // A qualification on another field of the root picks one of the equal keys.
        assert_eq!(db.call(2, "GU", "", &["CUST    (CITYX   = ROME&CNO     = E00005)"]).1, "E00005ROME", "{access}");
        assert_eq!(db.call(2, "GN", "", &[cust]).1, "A00001ZUG", "{access}");
        // GNP stays below the entry at hand.
        assert_eq!(db.call(2, "GU", "", &[ROME]).1, "C00003ROME");
        assert_eq!(db.all(2, "GNP", &[]), ["0001FIGS"], "{access}");
        assert_eq!(db.call(2, "GN", "", &[cust]).1, "D00004ROME", "{access}");
        assert_eq!(db.all(2, "GNP", &[]), [""; 0], "{access}");
        assert_eq!(db.call(2, "GN", "", &[cust]).1, "E00005ROME", "{access}");
        assert_eq!(db.all(2, "GNP", &[]), ["0001PEAR", "0002PEAR"], "{access}");
        // All segments in the secondary processing sequence.
        assert_eq!(db.call(2, "GU", "", &[ROME]).1, "C00003ROME");
        assert_eq!(db.all(2, "GN", &[]), ["0001FIGS", "D00004RO", "E00005RO", "0001PEAR", "0002PEAR", "A00001ZU", "0001PEAR"], "{access}");
    }
}

// Database Administration, "How secondary indexes restructure the hierarchy": the target segment
// cannot be inserted or deleted through the secondary data structure (status AM).
#[test]
fn hold_replace_and_delete_keep_the_position_among_duplicates() {
    let mut db = Db::new("(HIDAM,VSAM)");
    let cust = "CUST     ";
    let delete = |db: &mut Db, no: &str| {
        let ssa = format!("CUST    (CNO     = {no})");
        let (st, data) = db.call(1, "GHU", "", &[&ssa]);
        assert_eq!(st, Status::OK);
        assert_eq!(db.call(1, "DLET", &data, &[]).0, Status::OK);
    };
    assert_eq!(db.call(2, "GHU", "", &[ROME]).1, "C00003ROME");
    assert_eq!(db.call(2, "GHN", "", &[cust]).1, "D00004ROME");
    // A field outside the index.
    assert_eq!(db.call(2, "REPL", "D00004ROMEx", &[]).0, Status::OK);
    assert_eq!(db.call(2, "GHN", "", &[cust]).1, "E00005ROME");
    assert_eq!(db.call(2, "DLET", "E00005ROME", &[]).0, Status::AM);
    // The entry the position is on goes away: reading goes on with the next one.
    delete(&mut db, "E00005");
    assert_eq!(db.call(2, "GN", "", &[cust]).1, "A00001ZUG");
    assert_eq!(db.call(2, "GU", "", &[ROME]).1, "C00003ROME");
    delete(&mut db, "C00003");
    assert_eq!(db.call(2, "GN", "", &[cust]).1, "D00004ROMEx");
    assert_eq!(db.call(2, "GN", "", &[cust]).1, "A00001ZUG");
    assert_eq!(db.all(3, "GN", &[]), ["OSLO", "ROME", "ZUG"]);
}

#[test]
fn the_index_as_a_database_has_every_pointer_segment() {
    let mut db = Db::new("(HIDAM,VSAM)");
    assert_eq!(db.all(3, "GN", &[]), ["OSLO", "ROME", "ROME", "ROME", "ZUG"]);
    assert_eq!(db.call(3, "GU", "", &["XCITY   (CITY    = ROME)"]), (Status::OK, "ROME".into()));
    assert_eq!(db.kfb(3), "ROME");
    assert_eq!(db.all(3, "GN", &["XCITY   (CITY    = ROME)"]), ["ROME", "ROME"]);
    assert_eq!(db.call(3, "GU", "", &["XCITY   (CITY    > ROME)"]).1, "ZUG");
}

#[test]
fn a_dependent_target_with_equal_keys_is_given_once_per_entry() {
    let mut db = Db::new("(HIDAM,VSAM)");
    let pear = "ORDERS  (ITEMX   = PEAR)";
    // A00001's order, then E00005's two: the source segments' key order.
    assert_eq!(db.call(4, "GU", "", &[pear]).1, "0001PEAR");
    assert_eq!(db.kfb(4), "PEAR");
    assert_eq!(db.all(4, "GNP", &[]), ["A00001ZU"]);
    assert_eq!(db.call(4, "GN", "", &[pear]).1, "0001PEAR");
    assert_eq!(db.all(4, "GNP", &[]), ["E00005RO"]);
    assert_eq!(db.call(4, "GN", "", &[pear]).1, "0002PEAR");
    assert_eq!(db.all(4, "GNP", &[]), ["E00005RO"]);
    assert_eq!(db.call(4, "GN", "", &[pear]).0, Status::GE);
}

/// A partitioned secondary index cannot hold equal keys: refused when it is defined.
#[test]
fn a_psindex_with_equal_keys_is_refused_at_define() {
    let dbd = |seq: &str| {
        format!(
            "         DBD   NAME=PSIX,ACCESS=(PSINDEX,VSAM)\n         SEGM  NAME=XCITY,PARENT=0,BYTES=4\n         FIELD NAME=(CITY,SEQ,{seq}),BYTES=4,START=1\n"
        )
    };
    let v: Arc<dyn Vfs> = SimVfs::new(7);
    let mut sys = System::open(v, "psix", Options::tiny()).unwrap();
    let e = sys.define_dbd(&dbd("M")).unwrap_err().to_string();
    assert!(e.contains("PSINDEX needs unique keys") && e.contains("XCITY"), "{e}");
    sys.define_dbd(&dbd("U")).unwrap();
}
