// SPDX-License-Identifier: Apache-2.0
//! A new log and its segments are durable by name too (fsync(2), the note on directories,
//! <https://man7.org/linux/man-pages/man2/fsync.2.html>): the power goes at every changing
//! operation, with unordered directory writes, and what `write` acknowledged is read back.

use oliviadb_core::sim::SimVfs;
use oliviadb_raft::Entry;
use oliviadb_raftlog::{Batch, Op, Options, RaftLog};

#[test]
fn a_new_log_in_new_directories_and_its_segment_switches() {
    for seed in 0..24u64 {
        for cut in 0.. {
            let vfs = SimVfs::new(seed * 10_000 + cut);
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            vfs.power_off_after(Some(cut));
            let opts = || Options { segment_bytes: 200, ..Options::default() };
            let mut acked = 0u64;
            let mut done = false;
            if let Ok(mut log) = RaftLog::open(vfs.clone(), "node/raft", opts()) {
                for index in 1..=8u64 {
                    let mut b = Batch::default();
                    b.push(1, Op::Entries(vec![Entry { term: 1, index, data: vec![index as u8; 100], conf: None }]));
                    if log.write(&b).is_err() {
                        break;
                    }
                    acked = index;
                }
                done = acked == 8;
            }
            vfs.crash();
            let log = RaftLog::open(vfs.clone(), "node/raft", opts()).unwrap_or_else(|e| panic!("seed {seed}, cut {cut}: {e}"));
            let last = log.info(1).map_or(0, |g| g.last_index);
            assert!(last >= acked, "seed {seed}, cut {cut}: {acked} acknowledged, {last} read back");
            if done {
                break;
            }
        }
    }
}
