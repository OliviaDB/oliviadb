// SPDX-License-Identifier: Apache-2.0
//! `oliviadb serve --randomizer NAME=LIB`: the installation's randomizing routine from a
//! shared library (here one written for the test). The routine fixes where roots go; an
//! unqualified GN visits them by block, then anchor point, and the roots of one anchor
//! point in ascending key order (Database Administration, SC19-4214-02, "When not enough
//! root storage room exists", p.156: "Roots are always chained in ascending key
//! sequence"). A routine that fails gives AO. A library that cannot be loaded, or that
//! does not export the routine, stops the server from starting. Skipped without a C
//! compiler.

use oliviadb_dli::Runtime;
#[cfg(unix)]
use oliviadb_ops::client::Client;
use oliviadb_ops::server;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
const ROUTINE: &str = r#"
#include <stddef.h>
#include <stdint.h>
typedef struct { uint32_t anchors, blocks, bytes; } rm_t;
int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len, const rm_t *rm,
                        uint32_t *block, uint32_t *anchor) {
    (void)ctx;
    if (module[0] != 'M' || len == 0) return 12;
    if (key[0] == 'Z') return 8;
    unsigned sum = 0;
    for (size_t i = 0; i < len; i++) sum += key[i];
    *block = 1 + sum % rm->blocks;
    *anchor = 1 + key[len - 1] % rm->anchors;
    return 0;
}
"#;

/// The routine above, in Rust: what the expected order is computed from.
#[cfg(unix)]
fn place(key: &[u8], anchors: u32, blocks: u32) -> (u32, u32) {
    let sum: u32 = key.iter().map(|&b| b as u32).sum();
    (1 + sum % blocks, 1 + key[key.len() - 1] as u32 % anchors)
}

const DBD: &str = "         DBD   NAME=HDB,ACCESS=(HDAM,VSAM),RMNAME=(MYRAND,2,5)
         SEGM  NAME=ROOT,PARENT=0,BYTES=12
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=HDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=HPSB,CMPAT=YES
";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-rmlib-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(d.join("lib")).unwrap();
    std::fs::write(d.join("lib/hdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("lib/hpsb.psb"), PSB).unwrap();
    d
}

#[cfg(unix)]
fn build(dir: &Path, src: &str) -> Option<PathBuf> {
    let c = dir.join("r.c");
    std::fs::write(&c, src).unwrap();
    let out = dir.join(if cfg!(target_os = "macos") { "libr.dylib" } else { "libr.so" });
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    match Command::new(&cc).args(["-shared", "-fPIC", "-o"]).arg(&out).arg(&c).status() {
        Ok(s) if s.success() => Some(out),
        Ok(s) => panic!("{cc}: {s}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): skipped");
            None
        }
    }
}

fn config(dir: &Path, lib: &Path) -> server::Config {
    let mut cfg = server::Config::new(dir.join("store"));
    cfg.libs = vec![dir.join("lib")];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.randomizers = vec![("MYRAND".into(), lib.to_path_buf())];
    cfg
}

// Shared-library randomizers use dlopen, which is not supported on Windows.
#[cfg(unix)]
#[test]
fn roots_go_where_the_installation_routine_puts_them() {
    let dir = tmp("order");
    let Some(lib) = build(&dir, ROUTINE) else { return };
    let srv = server::start(&config(&dir, &lib)).unwrap();
    assert!(srv.with_system(|s| s.notes().is_empty()), "no substitution");
    let mut c = Client::connect(&srv.addr.to_string()).unwrap();
    c.schedule("HPSB").unwrap();
    let keys = ["K007", "A100", "K001", "B222", "Q009", "K012", "C303", "M000", "A101", "X777", "K003", "D999"];
    for k in keys {
        let mut d = k.as_bytes().to_vec();
        d.resize(12, b'.');
        assert_eq!(c.call("ISRT", 1, &d, &[b"ROOT     "]).unwrap().status, "  ", "{k}");
    }
    let mut want: Vec<&str> = keys.to_vec();
    want.sort_by_key(|k| (place(k.as_bytes(), 2, 5), k.to_string()));
    let mut got = vec![];
    loop {
        // GU from the start of the database, then GN.
        let r = c.call(if got.is_empty() { "GU" } else { "GN" }, 1, &[0u8; 12], &[b"ROOT     "]).unwrap();
        if r.status != "  " {
            assert_eq!(r.status, "GB");
            break;
        }
        got.push(String::from_utf8_lossy(&r.io[..4]).to_string());
    }
    assert_eq!(got, want);
    // The routine fails for a key starting with Z: AO.
    let mut d = b"Z001".to_vec();
    d.resize(12, b'.');
    assert_eq!(c.call("ISRT", 1, &d, &[b"ROOT     "]).unwrap().status, "AO");
}

// Only Unix loads the library and can check the symbol is missing.
#[cfg(unix)]
#[test]
fn a_library_without_the_routine_stops_the_server() {
    let dir = tmp("bad");
    let Some(lib) = build(&dir, "int something_else(void) { return 0; }\n") else { return };
    let e = server::start(&config(&dir, &lib)).err().unwrap();
    assert!(e.contains("--randomizer MYRAND") && e.contains("oliviadb_randomizer"), "{e}");
}

#[test]
fn a_missing_library_stops_the_server() {
    let dir = tmp("missing");
    let e = server::start(&config(&dir, &dir.join("missing.so"))).err().unwrap();
    assert!(e.contains("--randomizer MYRAND") && e.contains("missing.so"), "{e}");
    #[cfg(windows)]
    assert!(e.contains("dlopen"), "{e}");
}

/// A library that any account can write is not loaded.
#[cfg(unix)]
#[test]
fn a_library_others_can_write_is_not_loaded() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tmp("open");
    let lib = dir.join("libr.so");
    std::fs::write(&lib, b"not even a library").unwrap();
    std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o666)).unwrap();
    let e = server::start(&config(&dir, &lib)).err().unwrap();
    assert!(e.contains("--randomizer MYRAND") && e.contains("other accounts can write"), "{e}");
}

/// Nor is one in a directory that any account can write, where it could be replaced.
#[cfg(unix)]
#[test]
fn a_library_in_a_directory_others_can_write_is_not_loaded() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tmp("open-dir");
    let libs = dir.join("libs");
    std::fs::create_dir(&libs).unwrap();
    let lib = libs.join("libr.so");
    std::fs::write(&lib, b"not even a library").unwrap();
    std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&libs, std::fs::Permissions::from_mode(0o777)).unwrap();
    let e = server::start(&config(&dir, &lib)).err().unwrap();
    assert!(e.contains("--randomizer MYRAND") && e.contains("can write the directory"), "{e}");
    // A link from a directory of one's own into it is refused too.
    let link = dir.join("link.so");
    std::os::unix::fs::symlink(&lib, &link).unwrap();
    let e = server::start(&config(&dir, &link)).err().unwrap();
    assert!(e.contains("can write the directory"), "{e}");
}
