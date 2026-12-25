// SPDX-License-Identifier: Apache-2.0
//! System-related fields of a secondary index (IMS 15.5 System Utilities, DBDGEN, "FIELD
//! statements": systrelfldname, BYTES=, START=, and "XDFLD statements",
//! https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf p.119-120):
//! `/CK..` is a part of the index source segment's concatenated key, `/SX..` a value IMS
//! generates, whose BYTES= and START= are disregarded and which only SUBSEQ= may name. OliviaDB
//! does not generate it, so every use of a /SX field is refused by name.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

fn system() -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(9);
    System::open(v, "sys", Options::tiny()).unwrap()
}

/// The source database: ITEM (key 2, colour 4) below CUST (key 2), indexed by colour.
fn dbd(fields: &str, xdfld: &str) -> String {
    format!(
        "         DBD   NAME=CUSTDB,ACCESS=HIDAM
         SEGM  NAME=CUST,PARENT=0,BYTES=2
         FIELD NAME=(CNO,SEQ,U),BYTES=2,START=1
         SEGM  NAME=ITEM,PARENT=CUST,BYTES=6
         FIELD NAME=(INO,SEQ,U),BYTES=2,START=1
         FIELD NAME=COLOR,BYTES=4,START=3
{fields}         LCHILD NAME=(XITEM,IIX),PTR=INDX
         XDFLD NAME=ITEMX,{xdfld}
         DBDGEN
         END
"
    )
}

fn refused(fields: &str, xdfld: &str, what: &str) {
    let e = system().define_dbd(&dbd(fields, xdfld)).expect_err(what).to_string();
    assert!(e.contains(what), "{e}");
}

const SX: &str = "         FIELD NAME=/SX1\n";

#[test]
fn a_sx_field_is_accepted_without_bytes_and_every_use_is_refused_by_name() {
    system().define_dbd(&dbd(SX, "SRCH=COLOR")).unwrap();
    // BYTES= and START= are disregarded, whatever they say.
    system().define_dbd(&dbd("         FIELD NAME=/SXA,BYTES=99,START=50\n", "SRCH=COLOR")).unwrap();
    refused(SX, "SRCH=COLOR,SUBSEQ=/SX1", "SUBSEQ=/SX1: a /SX field is not supported; name a /CK field or a field of the source segment");
    refused(SX, "SRCH=COLOR,DDATA=/SX1", "DDATA=/SX1: only SUBSEQ= may name a /SX field");
    refused(SX, "SRCH=(COLOR,/SX1)", "SRCH=/SX1");
    refused("", "SRCH=COLOR,SUBSEQ=((/CK,1,2))", "list in parentheses");
    refused("         FIELD NAME=/XY\n", "SRCH=COLOR", "begins with /CK or /SX");
    refused("         FIELD NAME=(/SX1,SEQ,U)\n", "SRCH=COLOR", "no sequence field");
}

#[test]
fn a_sx_field_is_no_field_for_programs() {
    let mut sys = system();
    sys.define_dbd(&dbd(&format!("{SX}         FIELD NAME=/CK1,BYTES=2,START=1\n"), "SRCH=COLOR")).unwrap();
    sys.define_dbd(IIX4).unwrap();
    sys.define_psb("         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ITEM,PARENT=CUST\n         PSBGEN LANG=COBOL,PSBNAME=P\n         END\n").unwrap();
    let mut p = sys.schedule("P", RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    for ssa in [&b"ITEM    (/SX1    = 0000)"[..], b"ITEM    (/CK1    = C1)"] {
        let mut io = [0u8; 16];
        assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut io, &[ssa]), Status(*b"AK"), "{}", String::from_utf8_lossy(ssa));
    }
    p.terminate(&mut sys).unwrap();
}

#[test]
fn where_a_system_field_may_stand() {
    // Not an index source: CUST has no XDFLD that takes its entries from it.
    let src = dbd("", "SRCH=COLOR").replace("START=1\n         SEGM  NAME=ITEM", "START=1\n         FIELD NAME=/SX9\n         SEGM  NAME=ITEM");
    let e = system().define_dbd(&src).unwrap_err().to_string();
    assert!(e.contains("CUST is no index source segment"), "{e}");
    // /CK: START= counts in the concatenated key (4 bytes here).
    refused("         FIELD NAME=/CK1,BYTES=2,START=4\n", "SRCH=COLOR", "outside the concatenated key of segment ITEM (4 bytes)");
    refused("         FIELD NAME=/CK1,BYTES=2\n", "SRCH=COLOR", "START= missing");
    let fast = "         DBD   NAME=FPDB,ACCESS=DEDB,RMNAME=OLVHASH1
         AREA  DD1=FPAREA,SIZE=1024,ROOT=(10,5),UOW=(15,10)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1
         FIELD NAME=/SX1
         DBDGEN
         END
";
    assert!(system().define_dbd(fast).unwrap_err().to_string().contains("/SX is not valid for Fast Path"));
    // Database Administration, "Using the /SX operand": for HD databases.
    let hisam = dbd(SX, "SRCH=COLOR").replace("ACCESS=HIDAM", "ACCESS=HISAM");
    assert!(system().define_dbd(&hisam).unwrap_err().to_string().contains("/SX is for HDAM, HIDAM, PHDAM and PHIDAM"));
}

const IIX4: &str = "         DBD   NAME=IIX,ACCESS=INDEX
         SEGM  NAME=XITEM,PARENT=0,BYTES=4
         FIELD NAME=(COLOR,SEQ,M),BYTES=4,START=1
         LCHILD NAME=(ITEM,CUSTDB),INDEX=ITEMX,PTR=SNGL
         DBDGEN
         END
";

/// Equal search values are told apart, and ordered, by a /CK subsequence field: the item's own
/// number (bytes 3 and 4 of the concatenated key), so the second customer's item C1 comes before
/// the first customer's C9.
#[test]
fn a_ck_subsequence_field_orders_equal_search_values() {
    let mut sys = system();
    sys.define_dbd(&dbd("         FIELD NAME=/CK1,BYTES=2,START=3\n", "SRCH=COLOR,SUBSEQ=/CK1")).unwrap();
    sys.define_dbd(&IIX4.replace("BYTES=4", "BYTES=6").replace("SEQ,M", "SEQ,U")).unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ITEM,PARENT=CUST
         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=8,PROCSEQ=IIX
         SENSEG NAME=ITEM,PARENT=0
         SENSEG NAME=CUST,PARENT=ITEM
         PSBGEN LANG=COBOL,PSBNAME=P
         END
",
    )
    .unwrap();
    let mut p = sys.schedule("P", RT).unwrap();
    let mut masks: Vec<Vec<u8>> = (0..2)
        .map(|i| {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(i))];
            p.init_mask(PcbRef::Db(i), &mut m);
            m
        })
        .collect();
    for (cust, item) in [("R1", "C9RED "), ("R2", "C1RED ")] {
        let mut io = cust.as_bytes().to_vec();
        assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut masks[0], &mut io, &[b"CUST     "]), Status::OK);
        let mut io = item.as_bytes().to_vec();
        let parent = format!("CUST    (CNO     = {cust})");
        assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut masks[0], &mut io, &[parent.as_bytes(), b"ITEM     "]), Status::OK);
    }
    let mut got = vec![];
    loop {
        let mut io = [b' '; 16];
        let st = p.call(&mut sys, b"GN  ", PcbRef::Db(1), &mut masks[1], &mut io, &[b"ITEM     "]);
        if st != Status::OK {
            break;
        }
        got.push(String::from_utf8_lossy(&io[..2]).to_string());
    }
    assert_eq!(got, ["C1", "C9"]);
    p.terminate(&mut sys).unwrap();
}
