// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#960: damage that reads as a torn write. A manifest without a record is
//! refused; the record of an orderly stop catches a shortened log or manifest, and raises no alarm
//! for what a later run or a crash of the stopping process leaves.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options, stop};
use std::sync::Arc;

fn open(vfs: &Arc<SimVfs>) -> oliviadb_core::Result<Db> {
    let v: Arc<dyn Vfs> = vfs.clone();
    Db::open(v, "t", Options::tiny(), Arc::new(ManualClock::new(1000)))
}

fn fill(db: &mut Db, from: u32, to: u32) {
    for i in from..to {
        db.commit(&[(format!("k{i:05}").into_bytes(), Some(vec![b'x'; 200]))]).unwrap();
    }
}

fn cut(vfs: &SimVfs, name: &str, len: u64) {
    let path = format!("t/{name}");
    vfs.open(&path).unwrap().truncate(len).unwrap();
}

#[test]
fn a_manifest_cut_or_emptied_is_refused_and_nothing_is_removed() {
    for len in [0, 5] {
        let vfs = SimVfs::new(1);
        let mut db = open(&vfs).unwrap();
        fill(&mut db, 0, 200);
        db.flush().unwrap();
        drop(db);
        let files = vfs.list("t").unwrap();
        let manifest = files.iter().find(|n| n.starts_with("MANIFEST-")).unwrap();
        cut(&vfs, manifest, len);
        let e = open(&vfs).err().expect("refused").to_string();
        assert!(e.contains("holds no complete record") && e.contains(manifest.as_str()), "{e}");
        assert_eq!(vfs.list("t").unwrap(), files, "nothing removed");
    }
}

#[test]
fn a_shortened_log_or_manifest_differs_from_the_record_of_the_stop() {
    let vfs = SimVfs::new(2);
    let mut db = open(&vfs).unwrap();
    fill(&mut db, 0, 200);
    db.flush().unwrap();
    fill(&mut db, 200, 210);
    drop(db);
    let record = stop::take(vfs.as_ref(), "t").unwrap();
    stop::verify(vfs.as_ref(), "t", &record).unwrap();
    for (name, len) in &record {
        for keep in [len - 1, 0] {
            let copy = vfs.open(&format!("t/{name}")).unwrap();
            let mut was = vec![0u8; copy.len().unwrap() as usize];
            copy.read_at(0, &mut was).unwrap();
            cut(&vfs, name, keep);
            let e = stop::verify(vfs.as_ref(), "t", &record).unwrap_err().to_string();
            assert!(e.contains(name.as_str()), "{e}");
            let mut f = vfs.create(&format!("t/{name}")).unwrap();
            f.append(&was).unwrap();
            f.sync().unwrap();
            vfs.sync_dir("t").unwrap();
            stop::verify(vfs.as_ref(), "t", &record).unwrap();
        }
    }
}

/// What may happen after the record was taken: more writes, a flush and compaction that retire
/// files, then a kill with a torn tail. No alarm in any of it.
#[test]
fn work_and_crashes_after_the_record_raise_no_alarm() {
    for seed in 0..100 {
        let faults = Faults { torn_tail: true, torn_garbage: (1, 2), ..Faults::NONE };
        let vfs = SimVfs::with_faults(seed, faults);
        vfs.keep_some_directory_changes();
        let mut db = open(&vfs).unwrap();
        fill(&mut db, 0, 50 + (seed % 7) as u32 * 30);
        let record = stop::take(vfs.as_ref(), "t").unwrap();
        vfs.power_off_after(Some(seed % 37));
        for i in 0..300u32 {
            if db.commit(&[(format!("z{i:05}").into_bytes(), Some(vec![1; 300]))]).is_err() {
                break;
            }
        }
        drop(db);
        vfs.crash();
        stop::verify(vfs.as_ref(), "t", &record).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        open(&vfs).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    }
}
