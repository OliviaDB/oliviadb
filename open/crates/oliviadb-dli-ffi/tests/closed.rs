// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#960, the testers' steps through the C ABI: a program loads three units with
//! `oliviadb_sync` after each, ends with `oliviadb_terminate` and `oliviadb_close`; then the log
//! is cut, emptied or damaged in the middle. The next open is refused and names the log. After a
//! program that died (no close), an open that cuts a record says so on standard error.

use oliviadb_dli::ebcdic::A2E;
use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_void};
use std::path::{Path, PathBuf};
use std::process::Command;

const DBD: &str =
    "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=100\n         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=CPSB\n";
const UNITS: usize = 3;
const PER_UNIT: usize = 1000;

fn e(s: &str) -> Vec<u8> {
    s.bytes().map(|c| A2E[c as usize]).collect()
}

fn last_error() -> String {
    unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned()
}

fn open(dir: &Path) -> *mut OliviaDbSystem {
    let dir = CString::new(dir.to_str().unwrap()).unwrap();
    unsafe { oliviadb_open(dir.as_ptr(), 0) }
}

/// Load the units; `die` ends the process without terminate or close.
fn load(dir: &Path, die: bool) {
    let s = open(dir);
    assert!(!s.is_null(), "{}", last_error());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0, "{}", last_error());
    }
    let psb = CString::new("CPSB").unwrap();
    let p = unsafe { oliviadb_schedule(s, psb.as_ptr(), 0) };
    assert!(!p.is_null(), "{}", last_error());
    let (func, mut mask) = (e("ISRT"), vec![0u8; 256]);
    for unit in 0..UNITS {
        for i in 0..PER_UNIT {
            let mut io = e(&format!("{:<100}", format!("{:04}", unit * PER_UNIT + i)));
            let mut ssa = e("CUST     ");
            let args =
                [OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: io.len() }, OliviaDbArg { ptr: ssa.as_mut_ptr() as *mut c_void, len: ssa.len() }];
            let ml = mask.len();
            unsafe { oliviadb_call(p, 1, func.as_ptr() as *const c_void, mask.as_mut_ptr() as *mut c_void, ml, args.as_ptr(), 2) };
            assert_eq!(&mask[10..12], &[0x40, 0x40], "unit {unit} record {i}: {}", last_error());
        }
        assert_eq!(unsafe { oliviadb_sync(p) }, 0, "{}", last_error());
    }
    if die {
        std::process::abort();
    }
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
    unsafe { oliviadb_close(s) };
}

/// Not a test of its own: the program of the other tests, run in a process of its own.
#[test]
fn program() {
    let Ok(dir) = std::env::var("OLIVIADB_TEST_STORE") else { return };
    match std::env::var("OLIVIADB_TEST_PROGRAM").unwrap().as_str() {
        "load" => load(Path::new(&dir), false),
        "die" => load(Path::new(&dir), true),
        _ => {
            let s = open(Path::new(&dir));
            assert!(!s.is_null(), "{}", last_error());
            unsafe { oliviadb_close(s) };
        }
    }
}

fn run(dir: &Path, what: &str) -> (bool, String) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["program", "--exact", "--nocapture"])
        .env("OLIVIADB_TEST_STORE", dir)
        .env("OLIVIADB_TEST_PROGRAM", what)
        .output()
        .unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-ffi-closed-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// The log that holds the most record bytes, and where its last non-zero byte ends (a log may
/// keep zero-filled space ahead of its records).
fn fullest_log(dir: &Path) -> (PathBuf, usize) {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "log"))
        .map(|p| {
            let used = std::fs::read(&p).unwrap().iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            (p, used)
        })
        .max_by_key(|(_, used)| *used)
        .unwrap()
}

#[test]
fn a_log_cut_emptied_or_damaged_after_oliviadb_close_refuses_the_open() {
    let d = scratch("damage");
    let (ok, said) = run(&d, "load");
    assert!(ok, "{said}");
    let (log, used) = fullest_log(&d);
    let whole = std::fs::read(&log).unwrap();
    let name = log.file_name().unwrap().to_str().unwrap();
    let cut = whole[..used / 2].to_vec();
    let mut damaged = whole.clone();
    damaged[used / 2..used / 2 + 64].fill(0x5A);
    for (how, bytes) in [("cut", cut), ("emptied", vec![]), ("damaged in the middle", damaged)] {
        std::fs::write(&log, &bytes).unwrap();
        let s = open(&d);
        assert!(s.is_null(), "{how}: the store opened");
        let e = last_error();
        assert!(e.contains(name) && e.contains("close"), "{how}: {e}");
        assert_eq!(std::fs::read(&log).unwrap(), bytes, "{how}: a refused open changes nothing");
    }
    std::fs::write(&log, &whole).unwrap();
    let (ok, said) = run(&d, "open");
    assert!(ok && !said.contains("were cut"), "{said}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_open_that_cuts_a_record_says_so() {
    let d = scratch("tail");
    let (ok, said) = run(&d, "die");
    assert!(!ok && !d.join("CLOSED").exists(), "{said}");
    let (log, used) = fullest_log(&d);
    let whole = std::fs::read(&log).unwrap();
    std::fs::write(&log, &whole[..used - 20]).unwrap();
    let (ok, said) = run(&d, "open");
    let name = log.file_name().unwrap().to_str().unwrap();
    assert!(ok && said.contains(name) && said.contains("bytes at the end of") && said.contains("were cut"), "{said}");
    let _ = std::fs::remove_dir_all(&d);
}
