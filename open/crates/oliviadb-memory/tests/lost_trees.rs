// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#1044, the testers' steps: a refused open changes no file of any tree, a
//! lost state tree is not made anew where `TREES` is missing, and a missing `CURRENT` is named.

use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn config(d: &Path) -> Config {
    std::fs::create_dir_all(d).unwrap();
    let master = KeyStore::master_from_file(&d.join("master.key")).unwrap();
    Config::new(d.join("memory"), master)
}

fn filled(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-lost-trees-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(config(&d)).unwrap();
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "th".into(),
        step_id: "s0".into(),
        text: "Ann Lee moved to Lyon.".into(),
        at_ms: None,
        entities: vec!["Ann Lee".into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    m.state.put("t", "p", &["docs".to_string()], "k", serde_json::json!({"v": 1}), &Default::default()).unwrap();
    m.state.with_tree(|db| db.flush()).unwrap();
    d
}

/// Every file below `d` with its length and time of last change.
fn files(d: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(d).unwrap() {
        let e = e.unwrap();
        let meta = e.metadata().unwrap();
        if meta.is_dir() {
            out.extend(files(&e.path()));
        } else {
            out.insert(e.path(), (meta.len(), meta.modified().unwrap()));
        }
    }
    out
}

fn refused(d: &Path) -> String {
    let before = files(d);
    let e = match Memory::open(config(d)) {
        Ok(_) => panic!("the directory opened"),
        Err(e) => e.to_string(),
    };
    let after = files(d);
    assert_eq!(before, after, "{e}");
    e
}

#[test]
fn a_refused_open_changes_no_tree() {
    let d = filled("table");
    let state = d.join("memory/state");
    let table = std::fs::read_dir(&state).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|x| x == "sst")).expect("a table");
    std::fs::remove_file(&table).unwrap();
    let e = refused(&d);
    assert!(e.contains(table.file_name().unwrap().to_str().unwrap()), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_lost_state_tree_is_not_made_anew() {
    let d = filled("state");
    std::fs::remove_file(d.join("memory/TREES")).unwrap();
    std::fs::remove_dir_all(d.join("memory/state")).unwrap();
    let e = refused(&d);
    assert!(e.contains("the tree state is missing"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_missing_current_is_named_with_the_files_left() {
    for trees_list in [true, false] {
        let d = filled(if trees_list { "current" } else { "current-unlisted" });
        if !trees_list {
            std::fs::remove_file(d.join("memory/TREES")).unwrap();
        }
        std::fs::remove_file(d.join("memory/state/CURRENT")).unwrap();
        let e = refused(&d);
        let missing = format!("{} is missing", Path::new("state").join("CURRENT").display());
        assert!(e.contains(&missing) && e.contains("MANIFEST-") && e.contains("backup"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
