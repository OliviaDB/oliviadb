// SPDX-License-Identifier: Apache-2.0
//! The `randomizers` of the `dli` section (docs/dli-quickstart.md, settings): the
//! installation's HDAM randomizing modules for the network server, as `oliviadb serve
//! --randomizer` gives them to the standalone server. An HDAM database whose module (the
//! DBD's RMNAME=) is registered neither by its name nor as `*` is refused when the server
//! opens its store; `"*": "OLVHASH1"` is the installation's explicit choice of OliviaDB's own
//! order of roots; a module name to a shared library runs that library's routine (its
//! interface: the C ABI's randomizer callback, docs/integration.md). Database
//! Administration, SC19-4214-02, "HDAM and PHDAM randomizing modules": the randomizing module
//! named in the DBD decides where each root goes; OliviaDB supplies no vendor module.

use oliviadb_dli::{PcbRef, Runtime, Status};
use oliviadb_server::dli::{Dli, DliConfig};
use serde_json::json;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;

const DBD: &str = "         DBD   NAME=HDB,ACCESS=(HDAM,VSAM),RMNAME=(DFSHDC40,2,5)
         SEGM  NAME=ROOT,PARENT=0,BYTES=12
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=HDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=HPSB
         END
";
const VIEW: &str = "         PCB   TYPE=DB,DBDNAME=HDB,PROCOPT=G,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=HVIEW
         ROWS  DBDNAME=HDB,ALL=YES
         END
";

/// A routine that fails for every key (return code 12): a call that needs it gets AO.
#[cfg(unix)]
const FAILING: &str = r#"
#include <stddef.h>
#include <stdint.h>
typedef struct { uint32_t anchors, blocks, bytes; } rm_t;
int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len, const rm_t *rm,
                        uint32_t *block, uint32_t *anchor) {
    (void)ctx; (void)module; (void)key; (void)len; (void)rm; (void)block; (void)anchor;
    return 12;
}
"#;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "olv-rm-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(d.join("library")).unwrap();
    std::fs::write(d.join("library/hdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("library/hpsb.psb"), PSB).unwrap();
    std::fs::write(d.join("view.psb"), VIEW).unwrap();
    d
}

/// The section as a configuration file gives it, paths relative to `d`.
fn config(d: &Path, randomizers: serde_json::Value) -> Result<DliConfig, String> {
    let mut v = json!({"store": "system", "library": "library", "runtime": "ascii-be", "views": {"viewer": "view.psb"}});
    if !randomizers.is_null() {
        v["randomizers"] = randomizers;
    }
    DliConfig::from_json(&v, &|p| d.join(p))
}

/// ISRT of one root through a program on the server's system: its status.
fn insert(dli: &Dli, key: &str) -> Status {
    dli.engine().with_system(|sys| {
        let mut prog = sys.schedule("HPSB", Runtime::ASCII_BE).unwrap();
        let mut m = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut m);
        let mut io = format!("{key:<12}").into_bytes();
        let st = prog.call(sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[b"ROOT     "]);
        prog.abort();
        st
    })
}

#[test]
fn an_unregistered_module_is_refused_and_olvhash1_is_chosen_explicitly() {
    // Each server on a store of its own: a store stays held until the server's threads let
    // it go, so the next server does not reopen it.
    let d = tmp("none");
    let e = Dli::open(&config(&d, serde_json::Value::Null).unwrap()).err().expect("DFSHDC40 is registered nowhere");
    assert!(e.contains("randomizing module DFSHDC40 is not registered"), "{e}");
    // The installation's choice: OliviaDB's own module for every module not named.
    let d = tmp("star");
    let dli = Dli::open(&config(&d, json!({"*": "OLVHASH1"})).unwrap()).unwrap();
    assert_eq!(insert(&dli, "K001"), Status::OK);
    // By the DBD's module name.
    let d = tmp("name");
    let dli = Dli::open(&config(&d, json!({"DFSHDC40": "OLVHASH1"})).unwrap()).unwrap();
    assert_eq!(insert(&dli, "K002"), Status::OK);
}

#[test]
fn a_bad_entry_stops_the_server() {
    let d = tmp("lib");
    // A library that is not there stops the server at start, naming the entry.
    let e = Dli::open(&config(&d, json!({"DFSHDC40": "missing.so"})).unwrap()).err().unwrap();
    assert!(e.contains("dli.randomizers.DFSHDC40") && e.contains("missing.so"), "{e}");
    // Entries that are neither a path nor OLVHASH1.
    assert!(config(&d, json!({"*": 5})).err().unwrap().contains("dli.randomizers.*"));
    assert!(config(&d, json!({"*": ""})).err().unwrap().contains("dli.randomizers.*"));
    assert!(config(&d, json!(["OLVHASH1"])).err().unwrap().contains("dli.randomizers: an object"));
    #[cfg(windows)]
    assert!(e.contains("dlopen"), "{e}");
}

// Shared-library randomizers use dlopen, which is not supported on Windows.
#[cfg(unix)]
#[test]
fn a_module_from_a_library_runs() {
    let d = tmp("lib-routine");
    let c = d.join("r.c");
    std::fs::write(&c, FAILING).unwrap();
    let lib = d.join(if cfg!(target_os = "macos") { "libr.dylib" } else { "libr.so" });
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    match Command::new(&cc).args(["-shared", "-fPIC", "-o"]).arg(&lib).arg(&c).status() {
        Ok(s) if s.success() => {}
        Ok(s) => panic!("{cc}: {s}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): the library part is skipped");
            return;
        }
    }
    // The library's routine is the module: it fails, so the insert gets AO (the C ABI's
    // randomizer callback: non-zero is a failure, docs/integration.md).
    let dli = Dli::open(&config(&d, json!({"DFSHDC40": "libr.".to_string() + lib.extension().unwrap().to_str().unwrap()})).unwrap()).unwrap();
    assert_eq!(insert(&dli, "K001"), Status(*b"AO"));
}

/// Every root in block 1, anchor point 1.
#[cfg(unix)]
const FIRST: &str = r#"
#include <stddef.h>
#include <stdint.h>
int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len, const void *rm,
                        uint32_t *block, uint32_t *anchor) {
    *block = 1; *anchor = 1; return 0;
}
"#;

/// A server given another module than the one that wrote the database does not open it.
#[cfg(unix)]
#[test]
fn a_server_refuses_a_database_another_module_wrote() {
    let d = tmp("other");
    let dli = Dli::open(&config(&d, json!({"*": "OLVHASH1"})).unwrap()).unwrap();
    // Committed, unlike `insert`'s.
    dli.engine().with_system(|sys| {
        let mut prog = sys.schedule("HPSB", Runtime::ASCII_BE).unwrap();
        let mut m = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut m);
        for n in 1..=20 {
            let mut io = format!("K{n:03}        ").into_bytes();
            assert_eq!(prog.call(sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[b"ROOT     "]), Status::OK);
        }
        prog.terminate(sys).unwrap();
    });
    drop(dli);
    let c = d.join("first.c");
    std::fs::write(&c, FIRST).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    match Command::new(&cc).args(["-shared", "-fPIC", "-o"]).arg(d.join("first.so")).arg(&c).status() {
        Ok(s) if s.success() => {}
        Ok(s) => panic!("{cc}: {s}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): skipped");
            return;
        }
    }
    let cfg = config(&d, json!({"DFSHDC40": "first.so"})).unwrap();
    // The store is held until the first server's threads let it go.
    let mut e = String::new();
    for _ in 0..100 {
        e = Dli::open(&cfg).err().expect("the database is refused");
        if !e.contains("lock") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(e.contains("database HDB") && e.contains("not the module that wrote"), "{e}");
}
