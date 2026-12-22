// SPDX-License-Identifier: Apache-2.0
//! Directed tests of the node's Raft log: one sync per batch, the rules a batch must keep,
//! damaged files, segments whose removal did not reach the disk, a torn record with
//! garbage, and Raft groups that persist through the log and restart from it.
//!
//! \[R\] D. Ongaro and J. Ousterhout, "In Search of an Understandable Consensus Algorithm
//! (Extended Version)", USENIX ATC 2014.

use oliviadb_core::Error;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_raft::{Config, Entry, HardState, Membership, Message, NodeId, Raft, Role, Snapshot, SnapshotMeta};
use oliviadb_raftlog::{Batch, GroupId, Mutation, Op, Options, RaftLog};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

fn entries(g: GroupId, from: u64, n: u64, term: u64) -> Vec<Entry> {
    (from..from + n).map(|i| Entry { term, index: i, data: format!("g{g} i{i} t{term}").into_bytes(), conf: None }).collect()
}

fn opts(segment_bytes: u64) -> Options {
    Options { segment_bytes, ..Options::default() }
}

fn seg_path(seq: u64) -> String {
    format!("raft/{seq:020}.seg")
}

fn read_file(vfs: &SimVfs, path: &str) -> Vec<u8> {
    let f = vfs.open(path).unwrap();
    let mut b = vec![0u8; f.len().unwrap() as usize];
    f.read_at(0, &mut b).unwrap();
    b
}

/// Every group's (hard state, snapshot, entries).
fn contents(log: &RaftLog) -> BTreeMap<GroupId, (HardState, SnapshotMeta, Vec<Entry>)> {
    log.groups().collect::<Vec<_>>().into_iter().map(|g| (g, log.restore(g).unwrap())).collect()
}

#[test]
fn one_sync_for_a_batch_of_many_groups() {
    let vfs = SimVfs::new(1);
    let mut log = RaftLog::open(vfs.clone(), "raft", Options::default()).unwrap();
    let syncs = vfs.stats().syncs;
    let mut b = Batch::new();
    for g in 1..=200 {
        b.push(g, Op::HardState(HardState { term: 1, vote: Some(1) }));
        b.push(g, Op::Entries(entries(g, 1, 3, 1)));
    }
    log.write(&b).unwrap();
    // Creating the first segment adds a directory sync; the file is synced once.
    assert_eq!(vfs.stats().syncs - syncs, 1, "one file sync for 200 groups");
    let syncs = vfs.stats().syncs;
    let mut b = Batch::new();
    for g in 1..=200 {
        b.push(g, Op::Entries(entries(g, 4, 2, 1)));
    }
    log.write(&b).unwrap();
    assert_eq!(vfs.stats().syncs - syncs, 1);
    assert_eq!(log.stats().dir_syncs, 1);
    assert_eq!(log.entries(77, 1, 6).unwrap(), [entries(77, 1, 3, 1), entries(77, 4, 2, 1)].concat());
}

#[test]
fn a_batch_that_breaks_the_rules_is_refused_before_anything_is_written() {
    let vfs = SimVfs::new(2);
    let mut log = RaftLog::open(vfs.clone(), "raft", Options::default()).unwrap();
    let mut b = Batch::new();
    b.push(1, Op::HardState(HardState { term: 3, vote: None }));
    b.push(1, Op::Entries(entries(1, 1, 5, 2)));
    log.write(&b).unwrap();
    let bytes = vfs.total_bytes();
    let refused: Vec<(&str, Op)> = vec![
        ("a gap after the last entry", Op::Entries(entries(1, 7, 1, 2))),
        ("entries not in sequence", Op::Entries(vec![entries(1, 6, 1, 2)[0].clone(), entries(1, 8, 1, 2)[0].clone()])),
        ("a term lower than the entry before", Op::Entries(entries(1, 3, 1, 1))),
        ("a term that goes back ([R] Figure 2)", Op::HardState(HardState { term: 2, vote: None })),
        ("a compaction past the last entry", Op::Compact(SnapshotMeta { index: 6, term: 2, membership: Membership::default() })),
        ("a compaction with the wrong term", Op::Compact(SnapshotMeta { index: 3, term: 1, membership: Membership::default() })),
        ("no entries", Op::Entries(Vec::new())),
    ];
    for (what, op) in refused {
        let mut b = Batch::new();
        b.push(2, Op::Entries(entries(2, 1, 1, 1)));
        b.push(1, op);
        match log.write(&b) {
            Err(Error::Invalid(_)) => {}
            r => panic!("{what}: {r:?}"),
        }
        assert_eq!(vfs.total_bytes(), bytes, "{what}: nothing written");
        assert!(!log.is_poisoned());
    }
    // A compaction the batch itself makes possible is accepted.
    let mut b = Batch::new();
    b.push(1, Op::Entries(entries(1, 6, 2, 4)));
    b.push(1, Op::Compact(SnapshotMeta { index: 7, term: 4, membership: Membership::default() }));
    log.write(&b).unwrap();
    assert_eq!(log.info(1).unwrap().first_index(), 8);
    assert_eq!(log.groups().collect::<Vec<_>>(), [1], "group 2 of the refused batches was never written");
}

/// Fills a log over many small segments with two groups, one of which compacts, and
/// returns the segment files that were removed (with their bytes) and the final contents.
#[allow(clippy::type_complexity)]
fn fill_and_compact(vfs: &Arc<SimVfs>) -> (Vec<(u64, Vec<u8>)>, BTreeMap<GroupId, (HardState, SnapshotMeta, Vec<Entry>)>) {
    let mut log = RaftLog::open(vfs.clone(), "raft", opts(300)).unwrap();
    let mut removed = Vec::new();
    let mut files: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    for i in 0..40u64 {
        for s in log.segments() {
            files.insert(s, read_file(vfs, &seg_path(s)));
        }
        let mut b = Batch::new();
        b.push(1, Op::Entries(entries(1, 1 + 2 * i, 2, 1)));
        b.push(2, Op::Entries(entries(2, 1 + i, 1, 1)));
        if i % 10 == 9 {
            b.push(1, Op::Compact(SnapshotMeta { index: 2 * i, term: 1, membership: Membership::default() }));
            b.push(2, Op::Compact(SnapshotMeta { index: i, term: 1, membership: Membership::default() }));
        }
        let before = log.segments();
        log.write(&b).unwrap();
        for s in before {
            if !log.segments().contains(&s) {
                removed.push((s, files[&s].clone()));
            }
        }
    }
    assert!(removed.len() >= 4, "compaction removed segments: {removed:?}");
    (removed, contents(&log))
}

#[test]
fn removed_segments_that_come_back_are_ignored_or_replayed() {
    // A removal that did not reach the disk: the segment is there again after a crash. One
    // that is the oldest of an unbroken run is replayed (its checkpoint and records lead to
    // the same state); one separated by a gap is removed by recovery.
    for back in ["adjacent", "gap", "all"] {
        let vfs = SimVfs::new(3);
        let (removed, want) = fill_and_compact(&vfs);
        let pick: Vec<&(u64, Vec<u8>)> = match back {
            "adjacent" => vec![removed.last().unwrap()],
            "gap" => vec![&removed[removed.len() - 3]],
            _ => removed.iter().collect(),
        };
        let restored = vfs.list("raft").unwrap().len();
        for (s, bytes) in &pick {
            let mut f = vfs.create(&seg_path(*s)).unwrap();
            f.append(bytes).unwrap();
            f.sync().unwrap();
        }
        // The names are on the disk: what an unsynced removal leaves behind.
        vfs.sync_dir("raft").unwrap();
        vfs.crash();
        let log = RaftLog::open(vfs.clone(), "raft", opts(300)).unwrap();
        assert_eq!(contents(&log), want, "{back}");
        let files = vfs.list("raft").unwrap().len();
        match back {
            "gap" => assert_eq!(files, restored, "the segment behind the gap is removed"),
            _ => assert_eq!(files, restored + pick.len(), "{back}: the run is replayed"),
        }
    }
}

#[test]
fn a_crash_while_segments_are_removed_loses_nothing() {
    // The power fails at every operation of a write that compacts and so removes segments:
    // before its syncs (of the file and, for a new segment, of the directory: fsync(2)) the
    // batch is gone whole, after them it is there whole, however
    // many removals reached the disk.
    let mut during_removal = 0;
    for budget in 0..12 {
        let vfs = SimVfs::new(4);
        let mut log = RaftLog::open(vfs.clone(), "raft", opts(300)).unwrap();
        for i in 0..30u64 {
            log.write(Batch::new().push(1, Op::Entries(entries(1, 1 + i, 1, 1)))).unwrap();
        }
        assert!(log.segments().len() > 5);
        let mut b = Batch::new();
        b.push(1, Op::Entries(entries(1, 31, 1, 1)));
        b.push(1, Op::Compact(SnapshotMeta { index: 30, term: 1, membership: Membership::default() }));
        let before = log.stats();
        vfs.power_off_after(Some(budget));
        let r = log.write(&b);
        let after = log.stats();
        let synced = after.syncs > before.syncs && (after.segments_created == before.segments_created || after.dir_syncs > before.dir_syncs);
        if synced && r.is_err() {
            during_removal += 1;
        }
        drop(log);
        vfs.crash();
        let log = RaftLog::open(vfs.clone(), "raft", opts(300)).unwrap();
        let (_, snap, es) = log.restore(1).unwrap();
        if synced {
            assert_eq!((snap.index, es), (30, entries(1, 31, 1, 1)), "budget {budget}: the synced batch is there, whole");
        } else {
            assert_eq!((snap.index, es), (0, entries(1, 1, 30, 1)), "budget {budget}: the unsynced batch is gone, whole");
        }
    }
    assert!(during_removal >= 3, "power failed during removal {during_removal} times");
}

#[test]
fn a_damaged_sealed_segment_stops_recovery() {
    let vfs = SimVfs::new(5);
    let mut log = RaftLog::open(vfs.clone(), "raft", opts(300)).unwrap();
    for i in 0..20u64 {
        log.write(Batch::new().push(1, Op::Entries(entries(1, 1 + i, 1, 1)))).unwrap();
    }
    assert!(log.segments().len() > 2);
    let first = log.segments()[0];
    drop(log);
    vfs.corrupt_file(&seg_path(first), 30, 2);
    match RaftLog::open(vfs.clone(), "raft", opts(300)) {
        Err(Error::Corruption(e)) => assert!(e.contains("sealed segment"), "{e}"),
        r => panic!("{:?}", r.map(|_| ())),
    }
}

#[test]
fn a_damaged_record_before_a_valid_one_stops_recovery() {
    // Only the last record of the last segment can be a torn write (each batch is one
    // record, synced before the next is written); a damaged record followed by a valid one
    // was acknowledged, and losing it silently would lose acknowledged entries.
    let vfs = SimVfs::new(6);
    let mut log = RaftLog::open(vfs.clone(), "raft", Options::default()).unwrap();
    for i in 0..3u64 {
        log.write(Batch::new().push(1, Op::Entries(entries(1, 1 + i, 1, 1)))).unwrap();
    }
    drop(log);
    vfs.corrupt_file(&seg_path(1), 40, 0);
    match RaftLog::open(vfs.clone(), "raft", Options::default()) {
        Err(Error::Corruption(e)) => assert!(e.contains("followed by valid"), "{e}"),
        r => panic!("{:?}", r.map(|_| ())),
    }
}

/// A batch appended but not synced when the power failed, kept by the disk with a flipped
/// bit (a torn write with garbage). Recovery must drop it whole.
fn torn_record_with_garbage(mutation: Mutation) -> Result<(), String> {
    let vfs = SimVfs::new(7);
    let o = Options { mutation, ..Options::default() };
    let mut log = RaftLog::open(vfs.clone(), "raft", o.clone()).unwrap();
    log.write(Batch::new().push(1, Op::Entries(entries(1, 1, 3, 1)))).unwrap();
    let want = contents(&log);
    let len = read_file(&vfs, &seg_path(1)).len();
    vfs.power_off_after(Some(1));
    let mut b = Batch::new();
    b.push(1, Op::Entries(entries(1, 4, 3, 1)));
    log.write(&b).expect_err("the sync fails");
    drop(log);
    // A bit flipped inside the data of the last entry of the unsynced record.
    let total = read_file(&vfs, &seg_path(1)).len();
    assert!(total > len);
    vfs.corrupt_file(&seg_path(1), total - 3, 1);
    vfs.power_off_after(None);
    let log = RaftLog::open(vfs.clone(), "raft", o).map_err(|e| e.to_string())?;
    let got: BTreeMap<_, _> = log.groups().collect::<Vec<_>>().into_iter().map(|g| (g, log.restore(g))).collect();
    match got.get(&1) {
        Some(Ok(c)) if Some(c) == want.get(&1) => Ok(()),
        other => Err(format!("recovered {other:?}")),
    }
}

#[test]
fn a_torn_record_with_garbage_is_dropped_whole() {
    torn_record_with_garbage(Mutation::None).unwrap();
}

#[test]
fn mutation_skip_checksum_takes_a_torn_record() {
    let e = torn_record_with_garbage(Mutation::SkipChecksum).expect_err("caught");
    eprintln!("SkipChecksum caught: {e}");
}

// ---- Raft groups persisting through the log ----

/// Three nodes, each with one log for its replicas of three groups. Each round a node
/// gathers the `Ready`s of all its groups into one batch, writes it (one sync), and only
/// then sends the messages ([R] Figure 2: persistent state is updated on stable storage
/// before responding to RPCs).
struct Cluster {
    vfs: BTreeMap<NodeId, Arc<SimVfs>>,
    logs: BTreeMap<NodeId, RaftLog>,
    rafts: BTreeMap<(NodeId, GroupId), Raft>,
    inbox: VecDeque<(GroupId, Message)>,
    applied: BTreeMap<(NodeId, GroupId), Vec<Entry>>,
    down: Option<NodeId>,
}

const NODES: [NodeId; 3] = [1, 2, 3];
const GROUPS: [GroupId; 3] = [10, 20, 30];

fn config(id: NodeId, g: GroupId) -> Config {
    let mut c = Config::new(id, NODES.to_vec());
    c.seed = id * 1000 + g;
    c
}

impl Cluster {
    fn new() -> Cluster {
        let mut c =
            Cluster { vfs: BTreeMap::new(), logs: BTreeMap::new(), rafts: BTreeMap::new(), inbox: VecDeque::new(), applied: BTreeMap::new(), down: None };
        for id in NODES {
            let vfs = SimVfs::new(id);
            c.logs.insert(id, RaftLog::open(vfs.clone(), "raft", opts(4096)).unwrap());
            c.vfs.insert(id, vfs);
            for g in GROUPS {
                c.rafts.insert((id, g), Raft::new(config(id, g), HardState::default(), None, Vec::new()));
            }
        }
        c
    }

    /// Persist every group's `Ready` of node `id` in one batch, then send and apply.
    fn flush(&mut self, id: NodeId) {
        let mut b = Batch::new();
        let mut out = Vec::new();
        for g in GROUPS {
            let r = self.rafts.get_mut(&(id, g)).unwrap();
            let rd = r.ready();
            b.ready(g, &rd);
            // Compact every 8 applied entries ([R] 7); the log keeps the snapshot's metadata.
            let applied = self.applied.entry((id, g)).or_default();
            applied.extend(rd.committed.iter().cloned());
            if let Some(e) = rd.committed.last()
                && e.index - r.snapshot().meta.index >= 8
            {
                let meta = r.compact(e.index, Vec::new()).unwrap();
                b.push(g, Op::Compact(meta));
            }
            out.extend(rd.messages.into_iter().map(|m| (g, m)));
        }
        self.logs.get_mut(&id).unwrap().write(&b).unwrap();
        self.inbox.extend(out);
    }

    fn round(&mut self) {
        for id in NODES {
            if self.down == Some(id) {
                continue;
            }
            for g in GROUPS {
                self.rafts.get_mut(&(id, g)).unwrap().tick();
            }
            self.flush(id);
        }
        while let Some((g, m)) = self.inbox.pop_front() {
            let to = m.to;
            if self.down == Some(to) {
                continue;
            }
            self.rafts.get_mut(&(to, g)).unwrap().step(m);
            self.flush(to);
        }
    }

    fn leader(&self, g: GroupId) -> Option<NodeId> {
        NODES.into_iter().find(|&id| self.down != Some(id) && self.rafts[&(id, g)].role() == Role::Leader)
    }

    /// Runs rounds until `done` holds (at most `limit`).
    fn until(&mut self, limit: usize, what: &str, done: impl Fn(&Cluster) -> bool) {
        for _ in 0..limit {
            if done(self) {
                return;
            }
            self.round();
        }
        panic!("{what}: not reached in {limit} rounds");
    }

    fn propose(&mut self, n: u64, tag: &str) {
        for g in GROUPS {
            for k in 0..n {
                let l = self.leader(g).unwrap();
                self.rafts.get_mut(&(l, g)).unwrap().propose(format!("{tag} g{g} {k}").into_bytes()).unwrap();
            }
        }
    }

    /// What node `id` persisted for each group, as the Raft state machines hold it.
    fn persisted(&self, id: NodeId) -> BTreeMap<GroupId, (u64, u64, Vec<Entry>)> {
        GROUPS
            .into_iter()
            .map(|g| {
                let r = &self.rafts[&(id, g)];
                (g, (r.term(), r.snapshot().meta.index, r.log().to_vec()))
            })
            .collect()
    }
}

#[test]
fn raft_groups_persist_through_one_log_and_restart_from_it() {
    let mut c = Cluster::new();
    c.until(300, "a leader in every group", |c| GROUPS.iter().all(|&g| c.leader(g).is_some()));
    c.propose(20, "a");
    c.until(300, "the first proposals applied everywhere", |c| {
        c.applied.iter().filter(|(_, es)| es.iter().filter(|e| e.data.starts_with(b"a ")).count() == 20).count() == 9
    });
    // Node 2 loses power. Everything its groups promised was synced before the messages
    // went out, so its log holds exactly what its Raft state machines persisted.
    let before = c.persisted(2);
    c.down = Some(2);
    c.vfs[&2].crash();
    let log = RaftLog::open(c.vfs[&2].clone(), "raft", opts(4096)).unwrap();
    let mut after = BTreeMap::new();
    for g in GROUPS {
        let (hs, meta, es) = log.restore(g).unwrap();
        let (term, snap, entries) = &before[&g];
        assert_eq!((hs.term, meta.index, &es), (*term, *snap, entries), "group {g} after the crash");
        let snap = (meta.index > 0).then(|| Snapshot { meta: meta.clone(), data: Vec::new() });
        after.insert(g, Raft::new(config(2, g), hs, snap, es));
    }
    assert!(log.stats().segments_created > 1 || log.segments().len() == 1);
    c.logs.insert(2, log);
    // The others go on without it.
    c.until(300, "leaders without node 2", |c| GROUPS.iter().all(|&g| c.leader(g).is_some()));
    c.propose(10, "b");
    c.until(300, "proposals applied on nodes 1 and 3", |c| {
        c.applied.iter().filter(|((id, _), es)| *id != 2 && es.iter().filter(|e| e.data.starts_with(b"b ")).count() == 10).count() == 6
    });
    // Node 2 comes back from its log and catches up.
    for (g, r) in after {
        c.rafts.insert((2, g), r);
    }
    c.applied.retain(|(id, _), _| *id != 2);
    c.down = None;
    c.propose(5, "c");
    c.until(600, "node 2 caught up", |c| {
        GROUPS.iter().all(|&g| {
            let l = c.rafts[&(1, g)].commit();
            NODES.iter().all(|&id| c.rafts[&(id, g)].commit() == l) && c.applied.get(&(2, g)).is_some_and(|es| es.iter().any(|e| e.data.starts_with(b"c ")))
        })
    });
    // Each group's entries, as every node's log holds them, agree where they overlap.
    for g in GROUPS {
        let mut by_index: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        for id in NODES {
            let log = &c.logs[&id];
            let info = log.info(g).unwrap();
            for e in log.entries(g, info.first_index(), info.last_index + 1).unwrap() {
                let prev = by_index.insert(e.index, e.data.clone());
                assert!(prev.is_none_or(|p| p == e.data), "group {g} index {}: nodes disagree", e.index);
                assert!(e.data.is_empty() || e.data.windows(4).any(|w| w == format!("g{g} ").as_bytes()), "group {g} holds {:?}", e.data);
            }
        }
    }
}
