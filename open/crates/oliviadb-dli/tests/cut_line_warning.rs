// SPDX-License-Identifier: Apache-2.0
//! A DBD or a program's PSB with a line that column 71 cuts is read as before, and the reading
//! says so on stderr (an agent PSB is refused: oliviadb-dli-view).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_dli::System;

#[test]
fn a_cut_line_in_a_dbd_or_psb_is_warned_of() {
    if std::env::var_os("CUT_LINE_CHILD").is_some() {
        let mut sys = System::open(SimVfs::new(1), "r", Options::tiny()).unwrap();
        // Line 3 holds text in columns 73 and 74 after a value that runs to column 71.
        sys.define_dbd(&format!(
            "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=R,PARENT=0,BYTES=4\n{}\n",
            format_args!("{} XX", &"         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1,TYPE=C,EXTERNALNAME=AAAAAA"[..71])
        ))
        .unwrap();
        sys.define_psb("         PCB   TYPE=DB,DBDNAME=D,PROCOPT=G,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=P\n").unwrap();
        let long = format!("{:<71}X\n", "         PCB   TYPE=DB,DBDNAME=D,PROCOPT=G,KEYLEN=4");
        sys.define_psb(&format!("{long}         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=Q\n")).ok();
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["a_cut_line_in_a_dbd_or_psb_is_warned_of", "--exact", "--nocapture"])
        .env("CUT_LINE_CHILD", "1")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("warning: DBD D: column 72") || err.contains("warning: DBD D: line 3"), "{err}");
    assert!(err.contains("warning: PSB Q: column 72 of line 1"), "{err}");
    assert!(!err.contains("PSB P:"), "{err}");
}
