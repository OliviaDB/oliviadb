// SPDX-License-Identifier: Apache-2.0

//! A DL/I store last written by 0.6 has no `CLOSED` record. A run that opens it for writing and
//! closes it in order makes one, also when it changes nothing (docs/upgrade-0.7.md: start and stop
//! the server once, or load an extract that holds no segment). A run that only reads makes none.

use std::fs;
use std::process::Command;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         DATASET DD1=PARTDD,DEVICE=3390
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

#[test]
fn an_empty_load_makes_the_record_and_keeps_the_data() {
    let d = std::env::temp_dir().join(format!("ofc{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("lib")).unwrap();
    fs::write(d.join("lib/PARTDB.dbd"), DBD).unwrap();
    let header = "{\"oliviadb_extract\":1,\"dbd\":\"PARTDB\"}\n";
    let data: String = format!("x:{}", "C1".repeat(20));
    fs::write(d.join("one"), format!("{header}{{\"dbd\":\"PARTDB\",\"segment\":\"PART\",\"data\":\"{data}\"}}\n")).unwrap();
    fs::write(d.join("empty"), header).unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb")).current_dir(&d).args(args).args(["--store", "s", "--lib", "lib"]).output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let record = d.join("s/CLOSED");
    run(&["load", "--in", "one"]);
    let before = run(&["extract", "--dbd", "PARTDB"]);
    assert!(before.contains(&data), "{before}");
    fs::remove_file(&record).unwrap(); // as 0.6 leaves a store
    run(&["check"]);
    run(&["extract", "--dbd", "PARTDB"]);
    assert!(!record.exists(), "a run that only reads writes no record");
    run(&["load", "--in", "empty"]);
    assert!(record.is_file());
    // The header carries the version read at, which is new in every run.
    let segments = |s: &str| s.lines().skip(1).map(str::to_string).collect::<Vec<_>>();
    assert_eq!(segments(&run(&["extract", "--dbd", "PARTDB"])), segments(&before));
    let _ = fs::remove_dir_all(&d);
}

/// The server's ordinary start and stop on a store of 0.6, then 64 bytes of 0xff in its log
/// (OliviaDB/oliviadb#1042).
#[cfg(unix)]
#[test]
fn one_start_and_stop_of_the_server_makes_the_record() {
    use std::io::{BufRead, BufReader, Seek, Write};
    use std::process::Stdio;
    let d = std::env::temp_dir().join(format!("ofs{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("lib")).unwrap();
    fs::write(d.join("lib/PARTDB.dbd"), DBD).unwrap();
    let header = "{\"oliviadb_extract\":1,\"dbd\":\"PARTDB\"}\n";
    let records: String = (0..2000)
        .map(|i| {
            let key: String = format!("{i:08}").bytes().map(|b| format!("{:02x}", b + 0xc0)).collect();
            format!("{{\"dbd\":\"PARTDB\",\"segment\":\"PART\",\"data\":\"x:{key}{}\"}}\n", "40".repeat(12))
        })
        .collect();
    fs::write(d.join("empty"), header).unwrap();
    fs::write(d.join("all"), format!("{header}{records}")).unwrap();
    let cli = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_oliviadb")).current_dir(&d).args(args).args(["--store", "s", "--lib", "lib"]).output().unwrap();
    assert!(cli(&["load", "--in", "empty"]).status.success());
    // One commit: it is in the log.
    assert!(cli(&["load", "--replace", "--in", "all"]).status.success());
    fs::remove_file(d.join("s/CLOSED")).unwrap(); // as 0.6 leaves a store

    let mut server = Command::new(env!("CARGO_BIN_EXE_oliviadb"))
        .current_dir(&d)
        .args(["serve", "--store", "s", "--lib", "lib", "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("listening on"), "{line}");
    assert!(Command::new("kill").args(["-TERM", &server.id().to_string()]).status().unwrap().success());
    assert!(server.wait().unwrap().success());
    assert!(d.join("s/CLOSED").is_file());
    assert!(cli(&["check"]).status.success());

    let log = fs::read_dir(d.join("s")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "log")).max().unwrap();
    let mut f = fs::OpenOptions::new().write(true).open(&log).unwrap();
    f.seek(std::io::SeekFrom::Start(20_000)).unwrap();
    f.write_all(&[0xff; 64]).unwrap();
    drop(f);
    let o = cli(&["check"]);
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && said.contains("since the last orderly close"), "{}: {said}", o.status);
    let _ = fs::remove_dir_all(&d);
}
