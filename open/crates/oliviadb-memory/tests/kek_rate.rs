// SPDX-License-Identifier: Apache-2.0
//! Rate of creating the key of a new subject (issue 309); run with `--ignored --nocapture`.
use oliviadb_memory::crypto::KeyStore;
use std::sync::Arc;
use std::time::Instant;

fn rate(threads: usize, total: usize) -> f64 {
    let dir = std::env::temp_dir().join(format!("oliviadb-kek-rate-{threads}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ks = Arc::new(KeyStore::at(&dir, [7u8; 32]).unwrap());
    let t = Instant::now();
    let hs: Vec<_> = (0..threads)
        .map(|n| {
            let ks = ks.clone();
            std::thread::spawn(move || {
                for i in 0..total / threads {
                    ks.kek(&format!("s:{n}:{i}"), true).unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let r = total as f64 / t.elapsed().as_secs_f64();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

#[test]
#[ignore]
fn new_subject_keys_per_second() {
    println!("1 thread: {:.0}/s, 16 threads: {:.0}/s", rate(1, 300), rate(16, 1600));
}
