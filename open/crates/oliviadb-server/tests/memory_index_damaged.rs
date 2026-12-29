// SPDX-License-Identifier: Apache-2.0
//! A data directory that holds less than its last orderly stop recorded is refused before a tree
//! of it is opened for writing, and left as it is.

use oliviadb_core::vfs::OsVfs;
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::*;
use std::process::{Command, Stdio};

#[test]
fn a_damaged_directory_is_refused_and_left() {
    for flip in [false, true] {
        let dir = std::env::temp_dir().join(format!("oliviadb-server-damaged-{}-{flip}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
        let m = Memory::open(Config::new(dir.join("memory"), master)).unwrap();
        m.remember(&Remember {
            tenant: "acme".into(),
            principal: "ops".into(),
            thread: "t".into(),
            step_id: "s0".into(),
            text: "Ann Lee moved to Lyon.".into(),
            at_ms: None,
            entities: vec!["Ann Lee".into()],
            claims: vec![ClaimIn { entity: "Ann Lee".into(), attr: "city".into(), value: "Lyon".into(), valid_from: None, inferred: false }],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        })
        .unwrap();
        drop(m);
        let tree = dir.join("memory").join("durable");
        let record = oliviadb_core::stop::take(&OsVfs, tree.to_str().unwrap()).unwrap();
        let marker = serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "trees": {"memory/durable": record}});
        std::fs::write(dir.join("clean-shutdown"), marker.to_string()).unwrap();
        let (name, held) = record.iter().filter(|r| r.0.starts_with("wal-")).max_by_key(|r| r.1).unwrap();
        assert!(*held > 8);
        let log = tree.join(name);
        let mut bytes = std::fs::read(&log).unwrap();
        if flip {
            bytes[*held as usize - 3] ^= 0x40;
        } else {
            bytes.truncate(*held as usize - 3);
        }
        std::fs::write(&log, &bytes).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
            .args(["memory-index", "drop", "--dir", dir.join("memory").to_str().unwrap()])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{err}");
        assert!(err.contains("since the last orderly stop"), "{err}");
        assert!(std::fs::read(&log).unwrap() == bytes, "the log was changed");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
