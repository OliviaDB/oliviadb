// SPDX-License-Identifier: Apache-2.0
//! Restart of a program with GSAM data sets (oliviadb#1161). A restarted program must go on
//! from the positions of the checkpoint ("When you use an XRST call, IMS repositions GSAM
//! databases for processing": Application Programming, IMS 15.2, "Symbolic CHKP and XRST
//! with GSAM"), or be refused; it must never start again from record 1 with a blank status.
//! A repositioning that cannot be done ends the program U0273 ("An error was detected while
//! repositioning a GSAM data set during an XRST call": Messages and Codes, Volume 3: IMS
//! Abend Codes, IMS 15, abend 0273).

use oliviadb_core::{Options, sim::SimVfs};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

const RT: Runtime = Runtime::ASCII_BE;

fn system() -> System {
    let mut sys = System::open(SimVfs::new(9), "restart", Options::tiny()).unwrap();
    sys.define_dbd("         DBD   NAME=GS,ACCESS=(GSAM,BSAM)\n         DATASET DD1=GIN,DD2=GOUT,RECFM=F,RECORD=20\n").unwrap();
    sys.define_psb(
        "         PCB   TYPE=GSAM,DBDNAME=GS,PROCOPT=GS\n         PCB   TYPE=GSAM,DBDNAME=GS,PROCOPT=LS\n         PSBGEN LANG=COBOL,PSBNAME=COPY,CMPAT=YES\n",
    )
    .unwrap();
    let input: Vec<Vec<u8>> = (1..=10).map(|i| format!("{:<20}", format!("REC{i:02}")).into_bytes()).collect();
    sys.put_dataset_fixed("GIN", &input, 20).unwrap();
    sys
}

struct Run {
    p: Program,
    input: Vec<u8>,
    output: Vec<u8>,
    io: Vec<u8>,
}

impl Run {
    fn start(sys: &mut System) -> Run {
        let p = sys.schedule("COPY", RT).unwrap();
        let mut input = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut input);
        let mut output = vec![0u8; p.mask_len(PcbRef::Db(1))];
        p.init_mask(PcbRef::Db(1), &mut output);
        let io = vec![0u8; p.mask_len(PcbRef::Io)];
        Run { p, input, output, io }
    }

    /// Copy `n` records from the input PCB to the output PCB.
    fn copy(&mut self, sys: &mut System, n: usize) -> Vec<String> {
        let mut read = vec![];
        for _ in 0..n {
            let mut a = [0u8; 20];
            assert_eq!(self.p.call(sys, b"GN  ", PcbRef::Db(0), &mut self.input, &mut a, &[]), Status::OK);
            read.push(String::from_utf8_lossy(&a).trim().to_string());
            assert_eq!(self.p.call(sys, b"ISRT", PcbRef::Db(1), &mut self.output, &mut a, &[]), Status::OK);
        }
        read
    }

    fn call(&mut self, sys: &mut System, f: &[u8; 4], id: &str, area: &mut [u8]) -> Status {
        let mut len = 8u32.to_be_bytes();
        let mut id = format!("{id:<14}").into_bytes();
        let mut alen = (area.len() as u32).to_be_bytes();
        self.p.call_io(sys, f, &mut self.io, &mut [&mut len, &mut id, &mut alen, area])
    }
}

fn records(n: std::ops::RangeInclusive<u32>) -> Vec<String> {
    n.map(|i| format!("REC{i:02}")).collect()
}

fn output(sys: &mut System) -> Vec<String> {
    sys.dataset("GOUT").unwrap().iter().map(|r| String::from_utf8_lossy(r).trim().to_string()).collect()
}

fn checkpoint(sys: &mut System, r: &mut Run, id: &str, counter: u64) {
    assert_eq!(r.call(sys, b"CHKP", id, &mut counter.to_be_bytes()), Status::OK);
}

fn restart(sys: &mut System, id: &str) -> (Run, u64) {
    let mut r = Run::start(sys);
    let mut counter = [0u8; 8];
    assert_eq!(r.call(sys, b"XRST", id, &mut counter), Status::OK);
    assert_eq!(r.p.abend_code(), None, "{:?}", r.p.last_error());
    (r, u64::from_be_bytes(counter))
}

/// The issue's scenario, killed between checkpoints twice in a row: the input goes on at the
/// record after the checkpoint and the output has every record once.
#[test]
fn a_restart_goes_on_from_the_checkpoint_twice() {
    let mut sys = system();
    let mut a = Run::start(&mut sys);
    a.copy(&mut sys, 5);
    checkpoint(&mut sys, &mut a, "GSCHKP01", 5);
    a.copy(&mut sys, 2);
    drop(a); // killed
    let (mut b, n) = restart(&mut sys, "GSCHKP01");
    assert_eq!(n, 5);
    assert_eq!(b.copy(&mut sys, 2), records(6..=7));
    checkpoint(&mut sys, &mut b, "GSCHKP02", 7);
    b.copy(&mut sys, 1);
    drop(b);
    let (mut c, n) = restart(&mut sys, "GSCHKP02");
    assert_eq!(n, 7);
    assert_eq!(c.copy(&mut sys, 3), records(8..=10));
    c.p.terminate(&mut sys).unwrap();
    assert_eq!(output(&mut sys), records(1..=10));
}

/// Output committed after the checkpoint without one (a sync point) is cut off by the
/// restart, also when the restarted program then writes nothing.
#[test]
fn a_restart_cuts_the_output_to_the_checkpoint() {
    let mut sys = system();
    let mut a = Run::start(&mut sys);
    a.copy(&mut sys, 3);
    checkpoint(&mut sys, &mut a, "GSCHKP01", 3);
    a.copy(&mut sys, 4);
    a.p.sync_point(&mut sys).unwrap();
    drop(a);
    assert_eq!(output(&mut sys), records(1..=7));
    let (b, _) = restart(&mut sys, "GSCHKP01");
    b.p.terminate(&mut sys).unwrap();
    assert_eq!(output(&mut sys), records(1..=3));
}

/// An output data set not written before the checkpoint is written from its beginning.
#[test]
fn a_restart_before_the_first_insert_writes_from_the_beginning() {
    let mut sys = system();
    let mut a = Run::start(&mut sys);
    checkpoint(&mut sys, &mut a, "GSCHKP00", 0);
    a.copy(&mut sys, 4);
    a.p.sync_point(&mut sys).unwrap();
    drop(a);
    let (mut b, _) = restart(&mut sys, "GSCHKP00");
    assert_eq!(b.copy(&mut sys, 2), records(1..=2));
    b.p.terminate(&mut sys).unwrap();
    assert_eq!(output(&mut sys), records(1..=2));
}

/// Variable-length records reposition as fixed-length ones do.
#[test]
fn a_restart_repositions_variable_length_records() {
    let mut sys = system();
    sys.define_dbd("         DBD   NAME=GS,ACCESS=(GSAM,BSAM)\n         DATASET DD1=GIN,DD2=GOUT,RECFM=VB,RECORD=20\n").unwrap();
    let input: Vec<Vec<u8>> = (1..=10).map(|i| format!("REC{i:02}{}", "+".repeat(i % 4)).into_bytes()).collect();
    sys.put_dataset("GIN", &input).unwrap();
    let step = |r: &mut Run, sys: &mut System, n: usize| {
        for _ in 0..n {
            let mut a = [0u8; 20];
            assert_eq!(r.p.call(sys, b"GN  ", PcbRef::Db(0), &mut r.input, &mut a, &[]), Status::OK);
            assert_eq!(r.p.call(sys, b"ISRT", PcbRef::Db(1), &mut r.output, &mut a, &[]), Status::OK);
        }
    };
    let mut a = Run::start(&mut sys);
    step(&mut a, &mut sys, 3);
    checkpoint(&mut sys, &mut a, "GSCHKP01", 3);
    step(&mut a, &mut sys, 2);
    drop(a);
    let (mut b, _) = restart(&mut sys, "GSCHKP01");
    step(&mut b, &mut sys, 4);
    checkpoint(&mut sys, &mut b, "GSCHKP02", 7);
    step(&mut b, &mut sys, 1);
    drop(b);
    let (mut c, _) = restart(&mut sys, "GSCHKP02");
    step(&mut c, &mut sys, 3);
    c.p.terminate(&mut sys).unwrap();
    assert_eq!(sys.dataset("GOUT").unwrap(), input);
}

fn after_five(change: impl FnOnce(&mut System)) -> (System, Run) {
    let mut sys = system();
    let mut a = Run::start(&mut sys);
    a.copy(&mut sys, 5);
    checkpoint(&mut sys, &mut a, "GSCHKP01", 5);
    drop(a);
    change(&mut sys);
    let b = Run::start(&mut sys);
    (sys, b)
}

/// A repositioning that cannot be done ends the program U0273: the save area is not
/// restored and no data set is changed.
fn refused(why: &str, change: impl FnOnce(&mut System)) {
    let (mut sys, mut b) = after_five(change);
    let before = (sys.dataset("GIN").unwrap(), sys.dataset("GOUT").unwrap());
    let mut counter = [0u8; 8];
    b.call(&mut sys, b"XRST", "GSCHKP01", &mut counter);
    assert_eq!(b.p.abend_code(), Some("U0273"), "{why}");
    assert!(b.p.last_error().unwrap().contains(why), "{why}: {:?}", b.p.last_error());
    assert_eq!(counter, [0u8; 8]);
    assert_eq!((sys.dataset("GIN").unwrap(), sys.dataset("GOUT").unwrap()), before);
}

#[test]
fn a_data_set_that_does_not_fit_the_checkpoint_is_refused() {
    let short = |n: usize| (0..n).map(|_| vec![b'X'; 20]).collect::<Vec<_>>();
    refused("GIN holds 4 records", |s| s.put_dataset_fixed("GIN", &short(4), 20).unwrap());
    refused("GOUT holds 0 records", |s| s.put_dataset_fixed("GOUT", &[], 20).unwrap());
    refused("GOUT holds 4 records", |s| s.put_dataset_fixed("GOUT", &short(4), 20).unwrap());
    refused("GIN: record 5 has 8 bytes", |s| s.put_dataset("GIN", &vec![vec![b'X'; 8]; 10]).unwrap());
    refused("RECORD=", |s| {
        s.define_dbd("         DBD   NAME=GS,ACCESS=(GSAM,BSAM)\n         DATASET DD1=GIN,DD2=GOUT,RECFM=F,RECORD=30\n").unwrap();
    });
    refused("RECFM=", |s| {
        s.define_dbd("         DBD   NAME=GS,ACCESS=(GSAM,BSAM)\n         DATASET DD1=GIN,DD2=GOUT,RECFM=U,RECORD=20\n").unwrap();
        let input = s.dataset("GIN").unwrap();
        s.put_dataset("GIN", &input).unwrap();
    });
    refused("dummy", |s| s.set_dd("GIN", None));
}

/// A checkpoint without positions (made by 0.6, or by a PSB of this name without GSAM) is
/// refused.
#[test]
fn a_checkpoint_without_positions_is_refused() {
    let mut sys = system();
    let gsam =
        "         PCB   TYPE=GSAM,DBDNAME=GS,PROCOPT=GS\n         PCB   TYPE=GSAM,DBDNAME=GS,PROCOPT=LS\n         PSBGEN LANG=COBOL,PSBNAME=COPY,CMPAT=YES\n";
    sys.define_dbd(
        "         DBD   NAME=D,ACCESS=HIDAM\n         SEGM  NAME=ROOT,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n         DBDGEN\n",
    )
    .unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=D,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=ROOT,PARENT=0\n         PCB   TYPE=DB,DBDNAME=D,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=ROOT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=COPY,CMPAT=YES\n",
    )
    .unwrap();
    let mut a = Run::start(&mut sys);
    checkpoint(&mut sys, &mut a, "GSCHKP01", 5);
    drop(a);
    sys.define_psb(gsam).unwrap();
    let mut b = Run::start(&mut sys);
    let mut counter = [0u8; 8];
    b.call(&mut sys, b"XRST", "GSCHKP01", &mut counter);
    assert_eq!(b.p.abend_code(), Some("U0273"));
    assert!(b.p.last_error().unwrap().contains("holds no GSAM positions"), "{:?}", b.p.last_error());
    assert_eq!(counter, [0u8; 8]);
}

/// Records a BMP's ROLB backed out leave no gap: the next ISRT writes in their place.
#[test]
fn a_backed_out_insert_leaves_no_gap() {
    let mut sys = system();
    let mut a = Run::start(&mut sys);
    a.p.set_bmp(true);
    a.copy(&mut sys, 2);
    checkpoint(&mut sys, &mut a, "GSCHKP01", 2);
    a.copy(&mut sys, 2);
    assert_eq!(a.p.call_io(&mut sys, b"ROLB", &mut a.io, &mut []), Status::OK);
    assert_eq!(a.copy(&mut sys, 2), records(5..=6));
    checkpoint(&mut sys, &mut a, "GSCHKP02", 4);
    drop(a);
    assert_eq!(output(&mut sys), ["REC01", "REC02", "REC05", "REC06"]);
    restart(&mut sys, "GSCHKP02");
}
