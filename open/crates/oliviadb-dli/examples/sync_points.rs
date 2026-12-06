// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Sync points per second with N programs in process, each inserting one root and taking a
//! sync point in a loop, with group commit on or off (`oliviadb_dli::gsync`), on the real
//! file system: `cargo run --release -p oliviadb-dli --example sync_points -- DIR PROGRAMS
//! SECONDS on|off`.

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=SPDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=REC,PARENT=0,BYTES=16
         FIELD NAME=(RK,SEQ,U),BYTES=8,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SPDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=REC,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SPPSB
";

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (dir, n, secs, on) = (&a[1], a[2].parse::<usize>().unwrap(), a[3].parse::<u64>().unwrap(), a[4] == "on");
    let _ = std::fs::remove_dir_all(dir);
    let mut sys = System::open(OsVfs::arc(), dir, Options::default()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let sys = Arc::new(Mutex::new(sys));
    let (stop, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
    let threads: Vec<_> = (0..n)
        .map(|t| {
            let (sys, stop, done) = (sys.clone(), stop.clone(), done.clone());
            std::thread::spawn(move || {
                let mut p = sys.lock().unwrap().schedule("SPPSB", Runtime::ASCII_BE).unwrap();
                p.set_group_commit(on);
                let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
                p.init_mask(PcbRef::Db(0), &mut mask);
                let mut i = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    // A call that waits for a lock (WAIT) is made again.
                    loop {
                        let mut io = format!("{t:02}{i:06}DATADATA").into_bytes();
                        let st = p.call(&mut sys.lock().unwrap(), b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"REC      ".as_slice()]);
                        if st == Status::WAIT {
                            std::thread::yield_now();
                            continue;
                        }
                        assert_eq!(st, Status::OK);
                        break;
                    }
                    p.sync_point(&mut sys.lock().unwrap()).unwrap();
                    if let Some(pending) = p.take_pending_sync() {
                        pending.wait(&sys).unwrap();
                        p.after_durable(&mut sys.lock().unwrap());
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                    i += 1;
                }
            })
        })
        .collect();
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs(secs));
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
    let c = done.load(Ordering::Relaxed);
    let syncs = sys.lock().unwrap().group_syncs(0);
    println!(
        "programs {n} group_commit {on}: {c} sync points in {:.1} s = {:.0}/s; log syncs by the group: {syncs}",
        t0.elapsed().as_secs_f64(),
        c as f64 / t0.elapsed().as_secs_f64()
    );
}
