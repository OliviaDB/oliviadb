// SPDX-License-Identifier: Apache-2.0
//! A tree that a memory directory held and that is gone is not made anew: the open refuses and
//! names it. A first start that was stopped on its way goes on.

use oliviadb_memory::*;
use std::path::{Path, PathBuf};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-missing-tree-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open(d: &Path) -> Result<Memory, MemError> {
    Memory::open(Config::new(d, oliviadb_testkit::key("master-154")))
}

fn refused_naming(d: &Path, tree: &str) {
    for _ in 0..2 {
        let e = open(d).err().expect("refused").to_string();
        assert!(e.contains(&format!("the tree {tree} is missing or empty")), "{e}");
        assert!(!d.join(tree).join("CURRENT").exists(), "made anew");
    }
}

#[test]
fn a_tree_that_is_gone_is_refused() {
    for tree in ["durable", "session"] {
        for emptied in [false, true] {
            let d = dir("gone");
            drop(open(&d).unwrap());
            std::fs::remove_dir_all(d.join(tree)).unwrap();
            if emptied {
                std::fs::create_dir(d.join(tree)).unwrap();
            }
            refused_naming(&d, tree);
            // The way to start it empty on purpose.
            let others: String = std::fs::read_to_string(d.join("TREES")).unwrap().lines().filter(|l| *l != tree).map(|l| format!("{l}\n")).collect();
            std::fs::write(d.join("TREES"), others).unwrap();
            drop(open(&d).unwrap());
            std::fs::remove_dir_all(&d).unwrap();
        }
    }
}

#[test]
fn a_directory_of_an_earlier_version_with_keys_holds_the_durable_tree() {
    let d = dir("earlier");
    drop(open(&d).unwrap());
    std::fs::remove_file(d.join("TREES")).unwrap();
    std::fs::create_dir_all(d.join("keys")).unwrap();
    std::fs::write(d.join("keys/some-key"), b"k").unwrap();
    std::fs::remove_dir_all(d.join("durable")).unwrap();
    refused_naming(&d, "durable");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_first_start_that_was_stopped_goes_on() {
    let d = dir("first");
    drop(open(&d).unwrap());
    std::fs::remove_file(d.join("TREES")).unwrap();
    std::fs::remove_dir_all(d.join("session")).unwrap();
    drop(open(&d).unwrap());
    assert!(std::fs::read_to_string(d.join("TREES")).unwrap().contains("session"));
    std::fs::remove_dir_all(&d).unwrap();
}
