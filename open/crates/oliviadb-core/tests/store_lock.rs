// SPDX-License-Identifier: Apache-2.0
//! The store lock (spec/storage-format.md, "Store lock"): a tree has one opener at a time.
//! A second process that opens a held store fails at once, naming the holder's process id;
//! a forcibly killed holder leaves no lock behind; within one process a second open
//! fails too, and closing the tree releases it. The holder is this test binary run again as
//! a child (`OLIVIADB_LOCK_HOLDER=<dir>`): it opens the store, says so on standard output and
//! waits on standard input, so the parent acts on what it observes, never on a delay.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Error, Options};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

const HOLDER: &str = "OLIVIADB_LOCK_HOLDER";

fn open(dir: &str) -> Result<Db, Error> {
    Db::open(OsVfs::arc(), dir, Options::default(), Arc::new(SystemClock))
}

fn tmp(tag: &str) -> String {
    let d = std::env::temp_dir().join(format!("oliviadb-store-lock-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d.to_str().unwrap().to_string()
}

/// The child's side: hold the store until standard input ends (or the process is killed).
#[test]
fn holder() {
    let Ok(dir) = std::env::var(HOLDER) else { return };
    let mut db = open(&dir).expect("the holder opens the store");
    db.commit(&[(b"k".to_vec(), Some(b"held".to_vec()))]).unwrap();
    println!("holding {}", std::process::id());
    std::io::stdout().flush().unwrap();
    let mut rest = vec![];
    let _ = std::io::stdin().read_to_end(&mut rest);
}

/// Start a holder of `dir` and wait until it says it holds the store. The callers wait for the
/// child; a holder that ends early fails the test.
#[allow(clippy::zombie_processes)]
fn hold(dir: &str) -> Child {
    let mut c = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "holder", "--nocapture", "--test-threads=1"])
        .env(HOLDER, dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(c.stdout.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        assert!(out.read_line(&mut line).unwrap() > 0, "the holder ended before it held the store");
        // libtest writes "test holder ... " before the test's own output on that line.
        if let Some(i) = line.find("holding ") {
            assert_eq!(line[i + "holding ".len()..].trim(), c.id().to_string());
            // The rest of the holder's output, read so that its writes never meet a closed pipe.
            std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
            return c;
        }
    }
}

fn in_use(r: Result<Db, Error>) -> String {
    match r {
        Err(Error::InUse(m)) => m,
        Err(e) => panic!("another error: {e}"),
        Ok(_) => panic!("the store opened while another opener held it"),
    }
}

#[test]
fn a_second_process_is_refused_and_a_killed_holder_releases_the_store() {
    if std::env::var(HOLDER).is_ok() {
        return;
    }
    let dir = tmp("procs");
    let mut child = hold(&dir);
    let m = in_use(open(&dir));
    assert!(m.contains(&format!("process {}", child.id())), "{m}");
    assert!(m.contains(&dir), "{m}");
    // Force termination: the holder cannot close anything; the OS drops its lock.
    child.kill().unwrap();
    child.wait().unwrap();
    let db = open(&dir).expect("the store opens once its holder is gone");
    assert_eq!(db.get(b"k", u64::MAX).unwrap().as_deref(), Some(&b"held"[..]), "the holder's commit is there");
    let pid = std::fs::read_to_string(std::path::Path::new(&dir).join("LOCK")).unwrap();
    assert_eq!(pid.trim(), std::process::id().to_string(), "the lock file names the new holder");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_holder_that_closes_releases_the_store() {
    if std::env::var(HOLDER).is_ok() {
        return;
    }
    let dir = tmp("close");
    let mut child = hold(&dir);
    in_use(open(&dir));
    drop(child.stdin.take()); // the holder's input ends: it closes the tree and exits
    assert!(child.wait().unwrap().success());
    open(&dir).expect("the store opens after its holder closed it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_opener_within_a_process_too() {
    if std::env::var(HOLDER).is_ok() {
        return;
    }
    let dir = tmp("same");
    let mut db = open(&dir).unwrap();
    let m = in_use(open(&dir));
    assert!(m.contains("this process"), "{m}");
    // Reopening the tree keeps the hold (no other opener can slip in, and the tree itself
    // is not refused).
    db.reopen().unwrap();
    in_use(open(&dir));
    drop(db);
    open(&dir).expect("closing the tree releases the store");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The operating system's lock outlives a close while a child forked from this process still has a copy of the
/// lock file (a thread that starts a program does it in the instants between fork and exec): the next open in this
/// process must not be refused for that (the CI failure of `export_plan_and_apply_against_a_store`: "is open in
/// this process" between two commands, while another test of the binary started a program). The copy is made
/// here by a second open file description of the lock file, locked with this process's id in it, released
/// after a moment; this process holds the store in no other way, so the open waits for it. A store this process
/// does hold is still refused at once (`one_opener_within_a_process_too`).
///
/// Unix only (issue 884): Windows has no fork, so no such copy exists. The stand-in here would not be one
/// either: a whole-file lock is mandatory there and hides the process id, while the store locks one byte
/// beyond it (`try_lock_store`).
#[cfg(unix)]
#[test]
fn a_copy_of_the_lock_in_a_child_that_has_not_executed_is_waited_for() {
    if std::env::var(HOLDER).is_ok() {
        return;
    }
    let dir = tmp("forkcopy");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::path::Path::new(&dir).join("LOCK");
    std::fs::write(&lock, format!("{}\n", std::process::id())).unwrap();
    let copy = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
    copy.try_lock().unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let closer = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(copy);
    });
    ready_rx.recv().unwrap();
    let db = open(&dir).expect("the store opens once the copy is gone");
    // And a store this process holds is refused at once, as before.
    let started = std::time::Instant::now();
    assert!(in_use(open(&dir)).contains("this process"));
    assert!(started.elapsed() < std::time::Duration::from_millis(500), "a hold of this process is refused at once");
    drop(db);
    closer.join().unwrap();
}

/// The same for an open that only reads (`oliviadb check`, `extract`), which writes no process id: the file
/// may name this process or an earlier writer. A store that stays held is refused, with the same message.
#[cfg(unix)]
#[test]
fn an_open_that_only_reads_waits_for_a_copy_of_the_lock_in_a_child_too() {
    use oliviadb_core::vfs::Vfs;
    if std::env::var(HOLDER).is_ok() {
        return;
    }
    for (tag, pid, released_after) in [("read-own", std::process::id(), 500), ("read-other", 1, 50)] {
        let dir = tmp(tag);
        std::fs::create_dir_all(&dir).unwrap();
        let lock = std::path::Path::new(&dir).join("LOCK");
        std::fs::write(&lock, format!("{pid}\n")).unwrap();
        let copy = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
        copy.try_lock().unwrap();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(released_after));
            drop(copy);
        });
        let hold = OsVfs.lock_store_reading(&dir).unwrap_or_else(|e| panic!("{tag}: {e}"));
        closer.join().unwrap();
        drop(hold);
        let held = std::fs::File::open(&lock).unwrap();
        held.try_lock().unwrap();
        let Err(Error::InUse(m)) = OsVfs.lock_store_reading(&dir) else { panic!("{tag}: a held store was opened") };
        assert!(m.contains("is open in another process; one process opens a store at a time"), "{m}");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
