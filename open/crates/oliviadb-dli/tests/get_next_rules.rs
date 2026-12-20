// SPDX-License-Identifier: Apache-2.0
//! GU, GN and GNP rules taken from the IMS 15.5 manuals, each test naming its source:
//!
//! * Application Programming APIs, "GNP/GHNP call", Usage
//!   (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming_APIs.pdf,
//!   printed p.16): SSAs for levels above the established parent must be satisfied by the
//!   current position at that level, else GE with the position unchanged; GP only when the
//!   last SSA is not below the parent.
//! * Messages and Codes, Volume 4, "DL/I status codes", GB
//!   (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Messages_and_Codes_Volume_4_IMS_Component_Codes.pdf,
//!   printed p.156): a GN for a key greater than a value that reaches the end of the database
//!   ends GB (unqualified, or qualified without a maximum key and no data returned); GE for a
//!   qualified GN with a maximum key.
//! * Application Programming, "Position after an unsuccessful retrieval or ISRT call"
//!   (https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming.pdf,
//!   printed p.247-248): after GN A(=A1) B(=B11) C(=C113) ends GE, the position follows
//!   C112, the last segment examined, and an unqualified GN returns D111.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

/// A over B and E, B over C and D (the shape of the manual's example: C111, C112 and D111
/// under B11 under A1).
const SEGS: &[(&str, &str)] = &[("A", "0"), ("B", "A"), ("C", "B"), ("D", "B"), ("E", "A"), ("F", "C")];

struct Run {
    sys: System,
    prog: Program,
    mask: Vec<u8>,
}

/// An SSA: `A` unqualified, `A*D` with command codes, `A=A1` / `A>A1` / `A>=A1` qualified
/// on the key.
fn ssa(s: &str) -> Vec<u8> {
    if s.contains('(') {
        return s.as_bytes().to_vec();
    }
    for op in [">=", "=", ">"] {
        if let Some((seg, k)) = s.split_once(op) {
            return format!("{seg:<8}({:<8}{op:>2}{k:<4})", format!("{seg}KEY")).into_bytes();
        }
    }
    match s.split_once('*') {
        Some((seg, cc)) => format!("{seg:<8}*{cc} ").into_bytes(),
        None => format!("{s:<8} ").into_bytes(),
    }
}

impl Run {
    fn new(records: &[&str]) -> Run {
        Self::with_keys(records, "U", "U")
    }

    fn with_keys(records: &[&str], a_key: &str, b_key: &str) -> Run {
        let v: Arc<dyn Vfs> = SimVfs::new(7);
        let mut sys = System::open(v, "gn", Options::tiny()).unwrap();
        let mut dbd = "         DBD   NAME=GNDB,ACCESS=(HIDAM,VSAM)\n".to_string();
        let mut psb = "         PCB   TYPE=DB,DBDNAME=GNDB,PROCOPT=AP,KEYLEN=16\n".to_string();
        for (seg, parent) in SEGS {
            let key = match *seg {
                "A" => a_key,
                "B" => b_key,
                _ => "U",
            };
            dbd += &format!("         SEGM  NAME={seg},PARENT={parent},BYTES=4\n");
            if key.is_empty() {
                dbd += &format!("         FIELD NAME={seg}KEY,BYTES=4,START=1\n");
            } else {
                dbd += &format!("         FIELD NAME=({seg}KEY,SEQ,{key}),BYTES=4,START=1\n");
            }
            if *seg == "B" {
                dbd += "         FIELD NAME=BDATA,BYTES=1,START=3\n";
            }
            psb += &format!("         SENSEG NAME={seg},PARENT={parent}\n");
        }
        psb += "         PSBGEN LANG=COBOL,PSBNAME=GNPSB\n";
        sys.define_dbd(&dbd).unwrap();
        sys.define_psb(&psb).unwrap();
        let prog = sys.schedule("GNPSB", RT).unwrap();
        let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut mask);
        let mut r = Run { sys, prog, mask };
        // Each record: a path of keys from the root, as "A1/B11/C111".
        for rec in records {
            let keys: Vec<&str> = rec.split('/').collect();
            let mut ssas: Vec<String> =
                keys[..keys.len() - 1].iter().map(|k| if k.starts_with('B') && b_key.is_empty() { "B".into() } else { format!("{}={k}", &k[..1]) }).collect();
            let last = keys[keys.len() - 1];
            ssas.push(last[..1].to_string());
            let refs: Vec<&str> = ssas.iter().map(|s| s.as_str()).collect();
            assert_eq!(r.call("ISRT", &refs, last).0, Status::OK, "load {rec}");
        }
        r.prog.sync_point(&mut r.sys).unwrap();
        r
    }

    fn call(&mut self, func: &str, ssas: &[&str], data: &str) -> (Status, String) {
        let ssas: Vec<Vec<u8>> = ssas.iter().map(|s| ssa(s)).collect();
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_slice()).collect();
        let mut io = vec![b' '; 16];
        io[..data.len()].copy_from_slice(data.as_bytes());
        let st = self.prog.call(&mut self.sys, format!("{func:<4}").as_bytes(), PcbRef::Db(0), &mut self.mask, &mut io, &refs);
        (st, String::from_utf8_lossy(&io[..4]).trim_end().to_string())
    }

    fn get(&mut self, func: &str, ssas: &[&str]) -> (Status, String) {
        self.call(func, ssas, "")
    }

    /// The key feedback area (offset 36, length at offset 28).
    fn kfb(&self) -> String {
        let n = RT.read_fullword(&self.mask[28..32]) as usize;
        String::from_utf8_lossy(&self.mask[36..36 + n]).to_string()
    }
}

fn gnp_data() -> Run {
    Run::new(&["A1", "A1/B11", "A1/B11/C111", "A1/B11/C112", "A2", "A2/B21", "A2/B21/C211"])
}

#[test]
fn gnp_ssa_above_the_parent_satisfied_by_the_current_position() {
    let mut r = gnp_data();
    assert_eq!(r.get("GU", &["A=A1", "B=B11"]), (Status::OK, "B11".into()));
    // Parent B11; the SSA for A (above it) is satisfied by the position on A1.
    assert_eq!(r.get("GNP", &["A=A1", "C"]), (Status::OK, "C111".into()));
    assert_eq!(r.get("GNP", &["A=A1", "C"]), (Status::OK, "C112".into()));
}

#[test]
fn gnp_ssa_above_the_parent_not_satisfied_is_ge_with_position_unchanged() {
    let mut r = gnp_data();
    assert_eq!(r.get("GU", &["A=A1", "B=B11"]), (Status::OK, "B11".into()));
    assert_eq!(r.get("GNP", &["A=A2", "C"]).0, Status::GE);
    // "the existing position remains unchanged": parentage on B11, the next C is C111.
    assert_eq!(r.get("GNP", &["C"]), (Status::OK, "C111".into()));
}

#[test]
fn gnp_ssa_at_the_parent_level_is_checked_against_the_parent() {
    // The page gives GP only for a last SSA that is not below the parent; an SSA at the
    // parent's own level is checked against the position there (the parent).
    let mut r = gnp_data();
    assert_eq!(r.get("GU", &["A=A1"]), (Status::OK, "A1".into()));
    assert_eq!(r.get("GNP", &["A=A1", "B"]), (Status::OK, "B11".into()));
    let mut r = gnp_data();
    assert_eq!(r.get("GU", &["A=A1"]), (Status::OK, "A1".into()));
    assert_eq!(r.get("GNP", &["A=A2", "B"]).0, Status::GE);
}

#[test]
fn gnp_whose_last_ssa_is_not_below_the_parent_is_gp() {
    let mut r = gnp_data();
    assert_eq!(r.get("GU", &["A=A1", "B=B11"]), (Status::OK, "B11".into()));
    assert_eq!(r.get("GNP", &["A=A1"]).0, Status::GP);
    assert_eq!(r.get("GNP", &["A=A1", "B"]).0, Status::GP);
}

#[test]
fn gn_for_a_key_greater_than_the_last_root_is_gb() {
    let mut r = Run::new(&["A1", "A1/B11", "A2"]);
    assert_eq!(r.get("GU", &["A=A2"]), (Status::OK, "A2".into()));
    assert_eq!(r.get("GN", &["A>A2"]).0, Status::GB);
    assert_eq!(r.get("GU", &["A=A2"]), (Status::OK, "A2".into()));
    assert_eq!(r.get("GN", &["A>=A3"]).0, Status::GB);
}

#[test]
fn gn_with_a_maximum_key_beyond_the_last_root_is_ge() {
    let mut r = Run::new(&["A1", "A1/B11", "A2"]);
    assert_eq!(r.get("GU", &["A=A2"]), (Status::OK, "A2".into()));
    assert_eq!(r.get("GN", &["A=A9"]).0, Status::GE);
    assert_eq!(r.get("GN", &[]).0, Status::GB);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn unqualified_gn_at_the_end_is_gb() {
    let mut r = Run::new(&["A1", "A1/B11", "A2"]);
    assert_eq!(r.get("GU", &["A=A2"]), (Status::OK, "A2".into()));
    assert_eq!(r.get("GN", &[]).0, Status::GB);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn after_a_gn_that_ends_ge_the_position_follows_the_last_segment_examined() {
    let mut r = Run::new(&["A1", "A1/B11", "A1/B11/C111", "A1/B11/C112", "A1/B11/D111", "A2"]);
    assert_eq!(r.get("GU", &["A=A1"]), (Status::OK, "A1".into()));
    assert_eq!(r.get("GN", &["A=A1", "B=B11", "C=C113"]).0, Status::GE);
    // The key feedback area reflects the levels it could satisfy: A1 and B11.
    assert_eq!(r.kfb(), "A1  B11 ");
    assert_eq!(r.get("GN", &[]), (Status::OK, "D111".into()));
}

// IBM IMS 15.5 Application Programming, "Current position after unsuccessful calls",
// "Position after an unsuccessful retrieval or ISRT call":
// https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apg/ims_currentpostafterfail.htm
// After GE, an unqualified GN resumes after the last occurrence examined. A/B/E here
// correspond to PART/STOCK/UNITX in issue #7, with unique keys throughout.
fn issue7_data() -> Run {
    Run::new(&["A1", "A1/B11", "A1/B12", "A1/E11", "A2"])
}

#[test]
fn unqualified_gn_after_a_gu_ending_ge_resumes_after_the_last_stock_twin() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A1", "B=B13"]).0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::OK, "E11".into()));
}

#[test]
fn unqualified_gn_after_a_gn_ending_ge_resumes_after_the_last_stock_twin() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A1"]), (Status::OK, "A1".into()));
    assert_eq!(r.get("GN", &["A=A1", "B=B13"]).0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::OK, "E11".into()));
}

/// A GNP that ends GE after the last twin of its type leaves the position where it was, so
/// a GNP for the next type under the parent finds it: Application Programming, IMS 15.5,
/// Table 41, example 1, single positioning (printed p.252): after GNP C returns C11, GNP B
/// is not found and the next GNP C returns C12.
#[test]
fn after_a_gnp_that_ends_ge_a_gnp_for_the_next_type_finds_it() {
    let mut r = Run::new(&["A1", "A1/B11", "A1/B12", "A1/E11", "A2"]);
    assert_eq!(r.get("GU", &["A=A1"]), (Status::OK, "A1".into()));
    assert_eq!(r.get("GNP", &["B"]), (Status::OK, "B11".into()));
    assert_eq!(r.get("GNP", &["B"]), (Status::OK, "B12".into()));
    assert_eq!(r.get("GNP", &["B"]).0, Status::GE);
    assert_eq!(r.get("GNP", &["E"]), (Status::OK, "E11".into()));
}

/// A path call (D) past the last root's last dependent still ends GB, as the reference runs
/// show (the root's data moved to the I/O area does not make it GE).
#[test]
fn a_path_gn_past_the_last_dependent_is_gb() {
    let mut r = Run::new(&["A1", "A1/B11", "A2", "A2/B21", "A2/B22"]);
    assert_eq!(r.get("GU", &["A=A2", "B=B21"]), (Status::OK, "B21".into()));
    assert_eq!(r.get("GN", &["A*D", "B*D"]).0, Status::OK);
    assert_eq!(r.get("GN", &["A*D", "B*D"]).0, Status::GB);
    // After GB the position is the start of the database.
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

// The four cursor states are observable through a follow-up call, not the PCB's
// key feedback alone. Sources: Application Programming, "Current position after
// unsuccessful calls" (linked above), and Messages and Codes, Volume 4, GB/GE/GP/II.
fn failure_path() -> Run {
    Run::new(&["A1", "A1/B11", "A1/B11/C111", "A1/B11/C112", "A1/B11/D111", "A1/B12", "A1/E11", "A2"])
}

macro_rules! ge_after_fixed_parent {
    ($name:ident, $func:literal, $setup:expr, $ssas:expr) => {
        #[test]
        fn $name() {
            let mut r = failure_path();
            assert_eq!(r.get("GU", &$setup).0, Status::OK);
            assert_eq!(r.get($func, &$ssas).0, Status::GE);
            assert_eq!(r.get("GN", &[]), (Status::OK, "D111".into()));
        }
    };
}

ge_after_fixed_parent!(ghu_ge_leaves_position_after_last_examined_child, "GHU", ["A=A1"], ["A=A1", "B=B11", "C=C113"]);
ge_after_fixed_parent!(ghn_ge_leaves_position_after_last_examined_child, "GHN", ["A=A1"], ["A=A1", "B=B11", "C=C113"]);
ge_after_fixed_parent!(gnp_ge_leaves_position_after_last_examined_child, "GNP", ["A=A1", "B=B11"], ["C=C113"]);
ge_after_fixed_parent!(ghnp_ge_leaves_position_after_last_examined_child, "GHNP", ["A=A1", "B=B11"], ["C=C113"]);
ge_after_fixed_parent!(path_gu_ge, "GU", ["A=A1"], ["A       *D(AKEY     =A1  )", "B       *D(BKEY     =B11 )", "C=C113"]);
ge_after_fixed_parent!(path_ghu_ge, "GHU", ["A=A1"], ["A       *D(AKEY     =A1  )", "B       *D(BKEY     =B11 )", "C=C113"]);
ge_after_fixed_parent!(path_gn_ge, "GN", ["A=A1"], ["A       *D(AKEY     =A1  )", "B       *D(BKEY     =B11 )", "C=C113"]);
ge_after_fixed_parent!(path_ghn_ge, "GHN", ["A=A1"], ["A       *D(AKEY     =A1  )", "B       *D(BKEY     =B11 )", "C=C113"]);
ge_after_fixed_parent!(path_gnp_ge, "GNP", ["A=A1", "B=B11"], ["B       *D(BKEY     =B11 )", "C=C113"]);
ge_after_fixed_parent!(path_ghnp_ge, "GHNP", ["A=A1", "B=B11"], ["B       *D(BKEY     =B11 )", "C=C113"]);

#[test]
fn gu_ge_after_a_parent_range_leaves_position_after_the_last_parent_examined() {
    // The relational B predicate can visit B11, B12 and B13. With A unique and
    // fixed, the next GN after GE sees E11, not the following root.
    let mut r = Run::new(&["A1", "A1/B11", "A1/B11/C111", "A1/B12", "A1/B13", "A1/E11", "A2"]);
    assert_eq!(r.get("GU", &["A=A1", "B>=B11", "C>=C113"]).0, Status::GE);
    assert_eq!(r.kfb(), "A1  B13 ");
    assert_eq!(r.get("GN", &[]), (Status::GK, "E11".into()));
}

#[test]
fn gn_ge_range_can_move_past_the_key_feedback_area() {
    let mut r = Run::new(&["A1", "A1/B11", "A1/B11/C111", "A1/B12", "A1/B13", "A1/E11", "A2"]);
    assert_eq!(r.get("GU", &["A=A1"]).0, Status::OK);
    let b = "B       (BKEY    >=B11 *BDATA    =1)";
    assert_eq!(r.get("GN", &["A=A1", b, "C=C113"]).0, Status::GE);
    assert_eq!(r.kfb(), "A1  B11 ");
    let (status, data) = r.get("GN", &[]);
    assert!(matches!(status, Status::OK | Status::GA | Status::GK));
    assert_eq!(data, "E11");
}

#[test]
fn gn_ge_with_a_nonunique_parent_skips_its_dependents() {
    let mut r = Run::with_keys(&["A1", "A1/B11", "A1/B11/C111", "A1/B11/D111", "A1/B12", "A2"], "U", "M");
    assert_eq!(r.get("GU", &["A=A1"]).0, Status::OK);
    assert_eq!(r.get("GN", &["A=A1", "B=B11", "C=C113"]).0, Status::GE);
    assert_eq!(r.kfb(), "A1  B11 ");
    assert_eq!(r.get("GN", &[]), (Status::OK, "B12".into()));
}

#[test]
fn gn_ge_with_an_unkeyed_parent_resumes_beyond_the_matched_root() {
    let mut r = Run::with_keys(&["A1", "A1/B11", "A1/B11/C111", "A1/E11", "A2"], "U", "");
    assert_eq!(r.get("GU", &["A=A1"]).0, Status::OK);
    assert_eq!(r.get("GN", &["A=A1", "B", "C=C113"]).0, Status::GE);
    let (status, data) = r.get("GN", &[]);
    assert!(matches!(status, Status::OK | Status::GA | Status::GK));
    assert_eq!(data, "A2");
}

#[test]
fn gn_ge_with_nonunique_ancestors_resumes_beyond_the_matched_root() {
    let mut r = Run::with_keys(&["A1", "A1/B11", "A1/B11/C111", "A1/E11", "A2"], "M", "M");
    assert_eq!(r.get("GU", &["A=A1"]).0, Status::OK);
    assert_eq!(r.get("GN", &["A=A1", "B=B11", "C=C113"]).0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::GA, "A2".into()));
}

#[test]
fn isrt_ge_missing_parent_positions_after_the_last_parent_examined() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.call("ISRT", &["A=A1", "B=B13", "C"], "C113").0, Status::GE);
    assert_eq!(r.kfb(), "A1  ");
    assert_eq!(r.get("GN", &[]), (Status::OK, "E11".into()));
}

#[test]
fn path_isrt_ge_missing_parent_positions_after_the_last_parent_examined() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.call("ISRT", &["A=A1", "B=B13", "C*D", "F"], "C113D111").0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::OK, "E11".into()));
}

#[test]
fn isrt_ii_positions_before_the_duplicate_root() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.call("ISRT", &["A"], "A1").0, Status::II);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn isrt_ii_positions_before_the_duplicate_dependent() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.call("ISRT", &["A=A1", "B"], "B12").0, Status::II);
    assert_eq!(r.get("GN", &[]), (Status::OK, "B12".into()));
}

#[test]
fn path_isrt_ii_positions_before_the_duplicate() {
    let mut r = issue7_data();
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.call("ISRT", &["A*D", "B"], "A1  B12 ").0, Status::II);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn ghn_gb_resets_to_the_start() {
    let mut r = failure_path();
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.get("GHN", &[]).0, Status::GB);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn path_ghn_gb_resets_to_the_start() {
    let mut r = Run::new(&["A1", "A2", "A2/B21"]);
    assert_eq!(r.get("GU", &["A=A2", "B=B21"]).0, Status::OK);
    assert_eq!(r.get("GHN", &["A*D", "B*D"]).0, Status::GB);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

macro_rules! parentage_stays {
    ($name:ident, $func:literal, $target:literal) => {
        #[test]
        fn $name() {
            let mut r = failure_path();
            assert_eq!(r.get("GU", &["A=A1", "B=B11"]).0, Status::OK);
            assert_eq!(r.get($func, &[$target]).0, Status::GP);
            assert_eq!(r.get("GNP", &["C"]), (Status::OK, "C111".into()));
        }
    };
}

parentage_stays!(gnp_gp_preserves_parentage, "GNP", "A");
parentage_stays!(ghnp_gp_preserves_parentage, "GHNP", "A");
parentage_stays!(path_gnp_gp_preserves_parentage, "GNP", "A*D");
parentage_stays!(path_ghnp_gp_preserves_parentage, "GHNP", "A*D");

#[test]
fn gnp_gp_without_parentage_preserves_start_position() {
    let mut r = failure_path();
    assert_eq!(r.get("GNP", &["C"]).0, Status::GP);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn ghnp_gp_without_parentage_preserves_start_position() {
    let mut r = failure_path();
    assert_eq!(r.get("GHNP", &["C"]).0, Status::GP);
    assert_eq!(r.get("GN", &[]), (Status::OK, "A1".into()));
}

#[test]
fn ghnp_ge_for_an_ancestor_mismatch_preserves_parentage_and_position() {
    let mut r = failure_path();
    assert_eq!(r.get("GU", &["A=A1", "B=B11"]).0, Status::OK);
    assert_eq!(r.get("GHNP", &["A=A2", "C"]).0, Status::GE);
    assert_eq!(r.get("GHNP", &["C"]), (Status::OK, "C111".into()));
}

#[test]
fn gnp_ge_without_a_qualification_leaves_the_parent_subtree_exhausted() {
    let mut r = Run::new(&["A1", "A1/B11", "A1/B12", "A2"]);
    assert_eq!(r.get("GU", &["A=A1", "B=B11"]).0, Status::OK);
    assert_eq!(r.get("GNP", &[]).0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::OK, "B12".into()));
}

#[test]
fn ghnp_ge_without_a_qualification_leaves_the_parent_subtree_exhausted() {
    let mut r = Run::new(&["A1", "A1/B11", "A1/B12", "A2"]);
    assert_eq!(r.get("GU", &["A=A1", "B=B11"]).0, Status::OK);
    assert_eq!(r.get("GHNP", &[]).0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::OK, "B12".into()));
}

#[test]
fn isrt_ge_without_an_established_parent_does_not_move() {
    let mut r = Run::new(&["A1", "A1/B11", "A2", "A2/E21", "A3"]);
    assert_eq!(r.get("GU", &["A=A2"]).0, Status::OK);
    assert_eq!(r.call("ISRT", &["C"], "C113").0, Status::GE);
    assert_eq!(r.get("GN", &[]), (Status::OK, "E21".into()));
}

#[test]
fn failed_dlet_does_not_change_position() {
    let mut r = failure_path();
    assert_eq!(r.get("GU", &["A=A1"]).0, Status::OK);
    assert_eq!(r.call("DLET", &[], "A1").0, Status::DJ);
    assert_eq!(r.get("GN", &[]), (Status::OK, "B11".into()));
}

#[test]
fn failed_repl_does_not_change_position() {
    let mut r = failure_path();
    assert_eq!(r.get("GU", &["A=A1"]).0, Status::OK);
    assert_eq!(r.call("REPL", &[], "A1").0, Status::DJ);
    assert_eq!(r.get("GN", &[]), (Status::OK, "B11".into()));
}
