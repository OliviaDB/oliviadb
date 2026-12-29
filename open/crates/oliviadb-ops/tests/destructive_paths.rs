// SPDX-License-Identifier: Apache-2.0

//! Commands that write or remove below a path the user gives must leave what is not theirs as it
//! was, byte for byte.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         DATASET DD1=PARTDD,DEVICE=3390
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB
         END
";

fn scratch(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("odp{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn write(p: &Path, text: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// Every file under `p` with its bytes.
fn contents(p: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    let mut todo = vec![p.to_path_buf()];
    while let Some(d) = todo.pop() {
        if d.is_dir() {
            todo.extend(fs::read_dir(&d).unwrap().map(|e| e.unwrap().path()));
        } else if d.is_file() {
            out.push((d.clone(), fs::read(&d).unwrap()));
        }
    }
    out.sort();
    out
}

/// Run the program; a server that goes on serving is killed after ten seconds.
fn run(args: &[&str]) -> (Option<i32>, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while c.try_wait().unwrap().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = c.kill();
    let o = c.wait_with_output().unwrap();
    (o.status.code(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// `args` fail and leave `theirs` as it was.
fn refused(args: &[&str], theirs: &Path) -> Result<(), String> {
    let before = contents(theirs);
    let (code, out) = run(args);
    let after = theirs.exists().then(|| contents(theirs));
    if after.as_ref() != Some(&before) {
        return Err(format!("{args:?} changed {}: {code:?} {out}", theirs.display()));
    }
    if code == Some(0) || code.is_none() {
        return Err(format!("{args:?} was not refused: {code:?} {out}"));
    }
    Ok(())
}

#[test]
fn what_is_not_the_commands_own_stays_as_it_was() {
    let d = scratch("t");
    let s = |p: &Path| p.to_str().unwrap().to_string();
    let lib = d.join("lib");
    write(&lib.join("PARTDB.dbd"), DBD);
    write(&lib.join("PARTPSB.psb"), PSB);
    let store = s(&d.join("store"));
    let mut db = Db::open(OsVfs::arc(), &store, Options::default(), Arc::new(ManualClock::new(12))).unwrap();
    db.commit(&[(b"k".to_vec(), Some(b"v".to_vec()))]).unwrap();
    db.sync_log().unwrap();
    drop(db);
    let mut wrong = vec![];
    let mut check = |r: Result<(), String>| wrong.extend(r.err());

    // Directories of the user's where a command wants a new one of its own.
    let theirs = d.join("theirs");
    write(&theirs.join("letter.txt"), "kept");
    let t = s(&theirs);
    check(refused(&["backup", "--store", &store, "--out", &t], &theirs));
    let base = s(&d.join("base"));
    let (code, out) = run(&["backup", "--store", &store, "--out", &base]);
    assert_eq!(code, Some(0), "{out}");
    check(refused(&["restore", "--backup", &base, "--store", &t], &theirs));
    check(refused(&["pitr", "begin", "--store", &store, "--out", &t], &theirs));

    // `demo` writes its library under fixed names.
    let demo = d.join("demo");
    write(&demo.join("library").join("BANKDB.dbd"), "my own definition");
    check(refused(&["demo", "--out", &s(&demo), "--customers", "1", "--days", "1"], &demo));

    // `dev` writes `config.json` into its directory.
    let project = d.join("project");
    write(&project.join("config.json"), "{\"name\": \"my application\"}\n");
    check(refused(&["dev", "--dir", &s(&project), "--no-start"], &project));

    // A schema given from elsewhere over the user's own `schema.olv`.
    let schemas = d.join("schemas");
    write(&schemas.join("schema.olv"), "my own schema\n");
    write(&d.join("other.olv"), "schema other version 1\n\naggregate Note {\n  key id: string(12)\n  1 body: string(200)\n}\n");
    check(refused(&["dev", &s(&d.join("other.olv")), "--dir", &s(&schemas), "--no-start"], &schemas));
    // `dev` again in its own directory, also with another schema.
    let own = s(&d.join("own"));
    for schema in [None, None, Some(s(&d.join("other.olv")))] {
        let mut args = vec!["dev", "--dir", own.as_str(), "--no-start"];
        args.extend(schema.as_deref());
        let (code, out) = run(&args);
        assert_eq!(code, Some(0), "{out}");
    }

    let conv = d.join("conv");
    write(&conv.join("in.ndjson"), "{\"path\":\"PARTDB/PART/A0000001\",\"fields\":{\"PARTNO\":\"A0000001\"}}\n");
    let input = s(&conv.join("in.ndjson"));
    let before = fs::read(&input).unwrap();
    // `bulk convert` reads one file and writes another; `bulk` is a command of Unix systems.
    #[cfg(unix)]
    {
        check(refused(
            &["bulk", "convert", "--dbd", &s(&lib.join("PARTDB.dbd")), "--from", "ndjson", "--to", "ims-unload", "--in", &input, "--out", &input],
            &conv,
        ));
        let convert = |out: &Path| {
            let mut a: Vec<String> = ["bulk", "convert", "--dbd"].map(String::from).to_vec();
            a.push(s(&lib.join("PARTDB.dbd")));
            a.extend(["--from", "ndjson", "--to", "ims-unload", "--in", &input, "--out"].map(String::from));
            a.push(s(out));
            a
        };
        fn strs(v: &[String]) -> Vec<&str> {
            v.iter().map(String::as_str).collect()
        }
        // The same file under another name.
        fs::hard_link(&input, conv.join("hard")).unwrap();
        check(refused(&strs(&convert(&conv.join("hard"))), &conv));
        std::os::unix::fs::symlink(&input, conv.join("soft")).unwrap();
        check(refused(&strs(&convert(&conv.join("soft"))), &conv));
        // A file that is there is replaced, as 0.7.0 did, and the command says so; `--force` asks for
        // it and nothing is said. A run that fails leaves the old file (OliviaDB/oliviadb#1114).
        let out = d.join("converted");
        let (code, said) = run(&strs(&convert(&out)));
        assert_eq!(code, Some(0), "{said}");
        assert!(!said.contains("replaced"), "{said}");
        write(&out, "mine");
        let (code, said) = run(&strs(&convert(&out)));
        assert_eq!(code, Some(0), "{said}");
        assert!(said.contains("has been replaced") && said.contains("0.8.0") && said.contains("--force"), "{said}");
        assert_ne!(fs::read(&out).unwrap(), b"mine");
        let mut forced = convert(&out);
        forced.push("--force".into());
        let (code, said) = run(&strs(&forced));
        assert_eq!(code, Some(0), "{said}");
        assert!(!said.contains("replaced"), "{said}");
    }
    // The same for a copybook; a run that cannot read its source leaves the file as it was.
    let book = d.join("book.cpy");
    write(&book, "mine");
    let (code, said) = run(&["layouts", "copybook", "--from", &input, "--out", &s(&book)]);
    assert_ne!(code, Some(0), "{said}");
    assert_eq!(fs::read(&book).unwrap(), b"mine");
    assert_eq!(fs::read(&input).unwrap(), before);

    // `restore --at` rebuilds the restored store beside itself.
    let near = d.join("near");
    write(&near.join("data.cut").join("letter.txt"), "kept");
    // Two commits and a restore to the first: the cut is what rebuilds.
    let two = s(&d.join("two"));
    let mut db = Db::open(OsVfs::arc(), &two, Options::default(), Arc::new(ManualClock::new(12))).unwrap();
    let first = db.commit(&[(b"a".to_vec(), Some(b"1".to_vec()))]).unwrap();
    db.commit(&[(b"b".to_vec(), Some(b"2".to_vec()))]).unwrap();
    db.sync_log().unwrap();
    drop(db);
    let base2 = s(&d.join("base2"));
    let (code, out) = run(&["backup", "--store", &two, "--out", &base2]);
    assert_eq!(code, Some(0), "{out}");
    let version = first.to_string();
    let kept = contents(&near.join("data.cut"));
    let (code, out) = run(&["restore", "--backup", &base2, "--store", &s(&near.join("data.new")), "--at", &version]);
    if !near.join("data.cut").exists() || contents(&near.join("data.cut")) != kept {
        check(Err(format!("restore --at removed a directory beside its destination: {code:?} {out}")));
    }
    assert!(code != Some(0) || near.join("data.new").join("CURRENT").is_file(), "{out}");

    // `serve --local` makes a socket and a directory of slot files beside it.
    #[cfg(unix)]
    for (name, at, file) in [("sock", "sock/letter", "sock/letter"), ("slots", "slots/s", "slots/s.slots/letter.txt")] {
        write(&d.join(file), "kept");
        let serve = ["serve", "--store", &store, "--lib", &s(&lib), "--listen", "127.0.0.1:0", "--local", &s(&d.join(at))];
        check(refused(&serve, &d.join(name)));
    }

    // A server killed on its socket leaves it behind: the next start takes its place.
    #[cfg(unix)]
    {
        let sock = d.join("own.sock");
        for _ in 0..2 {
            let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb"))
                .args(["serve", "--store", &store, "--lib", &s(&lib), "--listen", "127.0.0.1:0", "--local", &s(&sock)])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let end = Instant::now() + Duration::from_secs(30);
            let mut up = false;
            while !up && c.try_wait().unwrap().is_none() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
                up = std::os::unix::net::UnixStream::connect(&sock).is_ok();
            }
            let _ = c.kill();
            let _ = c.wait();
            assert!(up, "no server on the socket");
            assert!(sock.exists() && d.join("own.sock.slots").is_dir());
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let _ = fs::remove_dir_all(&d);
}
