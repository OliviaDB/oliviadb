// SPDX-License-Identifier: Apache-2.0
//! The node's Raft log: one sequence of segment files for all the Raft groups a node holds,
//! one sync per written batch, an index per group in memory.
//!
//! What a group must keep on stable storage, and when, is Raft's rule: the current term,
//! the vote and the log are "updated on stable storage before responding to RPCs" (\[R\]
//! Figure 2, "Persistent state on all servers"). A [`Batch`] gathers what many groups must
//! persist (a [`oliviadb_raft::Ready`] each: hard state, received snapshot, entries) and
//! [`RaftLog::write`] makes it durable with one append and one sync; only when `write`
//! returns `Ok` may the groups send the messages of their `Ready`s. A batch is atomic: after
//! a crash either all of it or none of it is there.
//!
//! The log operations a group needs, and where their rules come from:
//!
//! * entries ([`Op::Entries`]): stored entries from the first new index on are replaced, as
//!   the AppendEntries receiver does with a conflicting entry, "delete the existing entry
//!   and all that follow it" (\[R\] Figure 2, AppendEntries receiver, rule 3);
//! * a received snapshot ([`Op::Snapshot`]): the stored log is discarded and the group
//!   starts after the snapshot (\[R\] Figure 13, InstallSnapshot receiver, rule 7; entries
//!   Raft keeps after it come back as an [`Op::Entries`] in the same batch);
//! * compaction ([`Op::Compact`]): the log up through the snapshot's last included index is
//!   discarded (\[R\] 7, \[T\] 5.1); the snapshot's data are the state machine's to keep, the
//!   log keeps its metadata (index, term, configuration);
//! * the hard state ([`Op::HardState`]): term and vote; a term never decreases (\[R\]
//!   Figure 2, currentTerm "increases monotonically").
//!
//! \[R\] D. Ongaro and J. Ousterhout, "In Search of an Understandable Consensus Algorithm
//! (Extended Version)", USENIX ATC 2014. \[T\] D. Ongaro, "Consensus: Bridging Theory and
//! Practice", PhD thesis, Stanford, 2014.
//!
//! # Files
//!
//! The directory holds segments `<sequence>.seg` (twenty decimal digits). A segment is a
//! series of records, one per batch:
//!
//! ```text
//! record  = [crc32c of the rest: u32 LE][payload length: u32 LE][payload]
//! payload = [flags: u8] [checkpoint if flags & 1] [op count: varint] { op }
//! checkpoint = [segment sequence: u64] [group count: varint]
//!              { [group: u64] [hard state] [snapshot meta] [last index: u64] }
//! op      = [kind: u8] [group: u64] [body]
//!           kind 1 hard state, 2 snapshot meta, 3 entries, 4 compact (snapshot meta), 5 remove
//! entries = [count: varint] { [entry length: varint] [entry] }
//! entry   = [crc32c of the rest: u32 LE] [group: u64] [index: u64] [term: u64]
//!           [conf flag: u8] [membership if flag] [data: varint length, bytes]
//! ```
//!
//! The first record of every segment carries a checkpoint: each group's hard state,
//! snapshot metadata and last index as they were before that record. Each entry carries its
//! own checksum and its group, so a read checks the bytes it returns and that they belong
//! to the group and index asked for.
//!
//! # Recovery
//!
//! [`RaftLog::open`] replays the segments in order: the first segment's checkpoint sets the
//! groups up, later checkpoints must agree with what the replay built, and the records
//! rebuild each group's index. A record that does not check out is a torn write only when
//! it is the last thing in the last segment (its batch was never acknowledged, since a
//! batch is acknowledged after its sync and one sync covers one record); it is cut off. A
//! damaged record followed by a valid one, or anywhere in an earlier segment (those were
//! synced before the next one began), is corruption and recovery stops with an error. At the
//! end every group must hold every entry from its first to its last index; a missing one is
//! corruption. Recovery then syncs the last segment and the directory: a batch whose sync
//! failed may still be in the file without being on the disk, and once recovery reports it
//! the groups act on it (vote, acknowledge), so it must not vanish in a later crash.
//!
//! # Segment truncation
//!
//! After a write, segments older than the oldest segment that still holds a live entry of
//! any group (an entry not compacted away and not replaced) are removed, oldest first. A
//! crash part way leaves a run of newer segments, and a segment whose removal did not
//! reach the disk may come back; recovery replays the longest run of consecutive segments
//! that ends with the newest one and removes the rest, because a segment is removed only
//! when every segment before it may be.
//!
//! # Limits (stated, not hidden)
//!
//! * A damaged record that is the last of the last segment is taken for a torn write; a
//!   bit flipped by the medium in the last synced record looks the same and that batch is
//!   lost (as with the engine's write-ahead log).
//! * A write that starts a new segment syncs the file and its directory: two syncs for that
//!   batch, one for every other.
//! * After a failed append, sync or removal the log refuses writes ([`Error::Poisoned`]):
//!   what reached the disk is no longer known, so the owner reopens it (recovery).

use oliviadb_core::crc32c::crc32c;
use oliviadb_core::vfs::{VFile, Vfs, join};
use oliviadb_core::{Error, Result};
use oliviadb_raft::{Entry, HardState, Membership, NodeId, Ready, SnapshotMeta};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub type GroupId = u64;

/// What one group persists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    HardState(HardState),
    /// A snapshot received from the leader: the stored log is discarded, the group starts
    /// after it.
    Snapshot(SnapshotMeta),
    /// Stored entries from `entries[0].index` on are replaced by these.
    Entries(Vec<Entry>),
    /// The state machine holds a snapshot at `index`: the log up through it is discarded.
    Compact(SnapshotMeta),
    /// The group is gone from this node (its range moved away).
    Remove,
}

/// What many groups persist with one sync, in order.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    ops: Vec<(GroupId, Op)>,
}

impl Batch {
    pub fn new() -> Batch {
        Batch::default()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn ops(&self) -> &[(GroupId, Op)] {
        &self.ops
    }

    pub fn push(&mut self, group: GroupId, op: Op) -> &mut Batch {
        self.ops.push((group, op));
        self
    }

    /// What a group's `Ready` asks to persist: its hard state, a received snapshot, its
    /// entries (in that order).
    pub fn ready(&mut self, group: GroupId, rd: &Ready) -> &mut Batch {
        if let Some(hs) = rd.hard_state {
            self.push(group, Op::HardState(hs));
        }
        if let Some(s) = &rd.snapshot {
            self.push(group, Op::Snapshot(s.meta.clone()));
        }
        if !rd.entries.is_empty() {
            self.push(group, Op::Entries(rd.entries.clone()));
        }
        self
    }
}

/// A group's state apart from its entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupInfo {
    pub hard_state: HardState,
    /// The last compaction or received snapshot (index 0: none).
    pub snapshot: SnapshotMeta,
    pub last_index: u64,
}

impl GroupInfo {
    pub fn first_index(&self) -> u64 {
        self.snapshot.index + 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loc {
    seg: u64,
    off: u64,
    len: u32,
    term: u64,
}

#[derive(Clone, Debug, Default)]
struct Group {
    info: GroupInfo,
    /// `index[k]`: entry `snapshot.index + 1 + k`; `None` only during recovery (an entry in a
    /// removed segment, which a later record must drop).
    index: VecDeque<Option<Loc>>,
}

/// Deliberately broken variants, for the tests that show the crash tests catch them.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mutation {
    #[default]
    None,
    /// A write does not sync.
    NoSync,
    /// Recovery takes a record without checking its checksum.
    SkipChecksum,
    /// Replacing entries overwrites them one by one and keeps the stored ones after them.
    KeepTruncated,
    /// Segment truncation keeps only the segments of the group whose live entries start
    /// latest, instead of the earliest.
    RemoveLiveSegment,
    /// Recovery leaves a torn tail in the file, and new records go after it.
    NoTailCut,
    /// Recovery syncs the newest segment as it read it instead of writing it anew.
    TrustRecovered,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// A write that finds the current segment this long starts a new one.
    pub segment_bytes: u64,
    #[doc(hidden)]
    pub mutation: Mutation,
}

impl Default for Options {
    fn default() -> Options {
        Options { segment_bytes: 64 << 20, mutation: Mutation::None }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Batches written.
    pub writes: u64,
    /// File syncs (one per batch) and directory syncs (one per new segment).
    pub syncs: u64,
    pub dir_syncs: u64,
    pub bytes: u64,
    pub segments_created: u64,
    pub segments_removed: u64,
    /// Bytes cut off as a torn tail by the last recovery.
    pub torn_bytes: u64,
}

struct Segment {
    file: Box<dyn VFile>,
    len: u64,
}

/// The node's log. Single writer: the owner serializes writes (a tick driver gathers the
/// groups' `Ready`s into one batch).
pub struct RaftLog {
    vfs: Arc<dyn Vfs>,
    dir: String,
    opts: Options,
    segs: BTreeMap<u64, Segment>,
    groups: BTreeMap<GroupId, Group>,
    poisoned: bool,
    stats: Stats,
}

/// Largest record payload: its length field is a `u32`.
const MAX_PAYLOAD: usize = u32::MAX as usize;
const FLAG_CHECKPOINT: u8 = 1;
const OP_HARD_STATE: u8 = 1;
const OP_SNAPSHOT: u8 = 2;
const OP_ENTRIES: u8 = 3;
const OP_COMPACT: u8 = 4;
const OP_REMOVE: u8 = 5;

fn corrupt<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Corruption(format!("raft log: {}", what.into())))
}

fn invalid<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(format!("raft log: {}", what.into())))
}

fn seg_name(seq: u64) -> String {
    format!("{seq:020}.seg")
}

fn parse_seg_name(name: &str) -> Option<u64> {
    let digits = name.strip_suffix(".seg")?;
    if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

// ---- encoding ----

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_varint(out: &mut Vec<u8>, v: u64) {
    oliviadb_core::codec::put_varint(out, v);
}

fn put_membership(out: &mut Vec<u8>, m: &Membership) {
    for set in [&m.voters, &m.learners] {
        put_varint(out, set.len() as u64);
        for &id in set {
            put_u64(out, id);
        }
    }
}

fn put_meta(out: &mut Vec<u8>, m: &SnapshotMeta) {
    put_u64(out, m.index);
    put_u64(out, m.term);
    put_membership(out, &m.membership);
}

fn put_hard_state(out: &mut Vec<u8>, hs: &HardState) {
    put_u64(out, hs.term);
    match hs.vote {
        None => out.push(0),
        Some(v) => {
            out.push(1);
            put_u64(out, v);
        }
    }
}

fn put_entry(out: &mut Vec<u8>, group: GroupId, e: &Entry) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    put_u64(out, group);
    put_u64(out, e.index);
    put_u64(out, e.term);
    match &e.conf {
        None => out.push(0),
        Some(m) => {
            out.push(1);
            put_membership(out, m);
        }
    }
    put_varint(out, e.data.len() as u64);
    out.extend_from_slice(&e.data);
    let crc = crc32c(&out[start + 4..]);
    out[start..start + 4].copy_from_slice(&crc.to_le_bytes());
}

// ---- decoding ----

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.b.len() - self.p {
            return corrupt("record ends early");
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn varint(&mut self) -> Result<u64> {
        oliviadb_core::codec::get_varint(self.b, &mut self.p)
    }
    fn done(&self) -> bool {
        self.p == self.b.len()
    }
    fn membership(&mut self) -> Result<Membership> {
        let mut m = Membership::default();
        for set in [&mut m.voters, &mut m.learners] {
            let n = self.varint()?;
            for _ in 0..n {
                set.insert(self.u64()?);
            }
        }
        Ok(m)
    }
    fn meta(&mut self) -> Result<SnapshotMeta> {
        Ok(SnapshotMeta { index: self.u64()?, term: self.u64()?, membership: self.membership()? })
    }
    fn hard_state(&mut self) -> Result<HardState> {
        let term = self.u64()?;
        let vote: Option<NodeId> = match self.u8()? {
            0 => None,
            1 => Some(self.u64()?),
            f => return corrupt(format!("vote flag {f}")),
        };
        Ok(HardState { term, vote })
    }
}

/// The fixed part of a stored entry: group, index, term.
fn entry_head(b: &[u8]) -> Result<(GroupId, u64, u64)> {
    let mut r = Rd { b, p: 4 };
    Ok((r.u64()?, r.u64()?, r.u64()?))
}

fn decode_entry(b: &[u8]) -> Result<(GroupId, Entry)> {
    let mut r = Rd { b, p: 0 };
    let crc = r.u32()?;
    if crc32c(&b[4..]) != crc {
        return corrupt("entry checksum");
    }
    let group = r.u64()?;
    let index = r.u64()?;
    let term = r.u64()?;
    let conf = match r.u8()? {
        0 => None,
        1 => Some(r.membership()?),
        f => return corrupt(format!("conf flag {f}")),
    };
    let n = r.varint()?;
    let data = r.take(usize::try_from(n).unwrap_or(usize::MAX))?.to_vec();
    if !r.done() {
        return corrupt("entry has trailing bytes");
    }
    Ok((group, Entry { term, index, data, conf }))
}

/// An operation as it is applied to the index: entries as their places in a segment.
enum Applied {
    HardState(HardState),
    Snapshot(SnapshotMeta),
    Entries(Vec<(u64, Loc)>),
    Compact(SnapshotMeta),
    Remove,
}

struct Checkpoint {
    seq: u64,
    groups: Vec<(GroupId, GroupInfo)>,
}

/// A record payload: the checkpoint of a segment's first record, and the operations.
type Decoded = (Option<Checkpoint>, Vec<(GroupId, Applied)>);

/// Decodes a record payload; entry places are relative to the payload, in segment `seg`.
fn decode_payload(b: &[u8], seg: u64) -> Result<Decoded> {
    let mut r = Rd { b, p: 0 };
    let flags = r.u8()?;
    if flags & !FLAG_CHECKPOINT != 0 {
        return corrupt(format!("record flags {flags:#x}"));
    }
    let cp = if flags & FLAG_CHECKPOINT != 0 {
        let seq = r.u64()?;
        let n = r.varint()?;
        let mut groups = Vec::new();
        for _ in 0..n {
            let g = r.u64()?;
            let hard_state = r.hard_state()?;
            let snapshot = r.meta()?;
            let last_index = r.u64()?;
            if last_index < snapshot.index {
                return corrupt(format!("checkpoint: group {g} ends at {last_index} before its snapshot at {}", snapshot.index));
            }
            groups.push((g, GroupInfo { hard_state, snapshot, last_index }));
        }
        Some(Checkpoint { seq, groups })
    } else {
        None
    };
    let n = r.varint()?;
    let mut ops = Vec::new();
    for _ in 0..n {
        let kind = r.u8()?;
        let g = r.u64()?;
        let op = match kind {
            OP_HARD_STATE => Applied::HardState(r.hard_state()?),
            OP_SNAPSHOT => Applied::Snapshot(r.meta()?),
            OP_COMPACT => Applied::Compact(r.meta()?),
            OP_REMOVE => Applied::Remove,
            OP_ENTRIES => {
                let count = r.varint()?;
                if count == 0 {
                    return corrupt("empty entries operation");
                }
                let mut es = Vec::new();
                for _ in 0..count {
                    let len = r.varint()?;
                    let len = u32::try_from(len).or_else(|_| corrupt("entry length"))?;
                    let off = r.p as u64;
                    let blob = r.take(len as usize)?;
                    let (eg, index, term) = entry_head(blob)?;
                    if eg != g {
                        return corrupt(format!("entry of group {eg} under group {g}"));
                    }
                    if let Some(&(prev, _)) = es.last()
                        && index != prev + 1
                    {
                        return corrupt(format!("group {g}: entry {index} follows {prev}"));
                    }
                    es.push((index, Loc { seg, off, len, term }));
                }
                Applied::Entries(es)
            }
            k => return corrupt(format!("operation kind {k}")),
        };
        ops.push((g, op));
    }
    if !r.done() {
        return corrupt("record has trailing bytes");
    }
    Ok((cp, ops))
}

/// Reads the record at `off` of a file of `len` bytes: its payload, or `None` when it does
/// not check out (cut short, bad checksum, or a payload that does not decode).
fn read_record(file: &dyn VFile, off: u64, len: u64, check: bool) -> Result<Option<Vec<u8>>> {
    if len - off < 8 {
        return Ok(None);
    }
    let mut head = [0u8; 8];
    file.read_at(off, &mut head)?;
    let crc = u32::from_le_bytes(head[..4].try_into().unwrap());
    let n = u32::from_le_bytes(head[4..].try_into().unwrap()) as u64;
    if n > len - off - 8 {
        return Ok(None);
    }
    let mut buf = vec![0u8; 8 + n as usize];
    file.read_at(off, &mut buf)?;
    if check && crc32c(&buf[4..]) != crc {
        return Ok(None);
    }
    buf.drain(..8);
    Ok(Some(buf))
}

/// The validation state of one group while a batch is checked: enough to answer "which
/// term has index i" after the batch's earlier operations.
struct Stage {
    term: u64,
    snap_index: u64,
    snap_term: u64,
    last: u64,
    /// Stored entries up to here are still in the log.
    stored_upto: u64,
    /// Terms of entries added by this batch.
    added: BTreeMap<u64, u64>,
}

impl RaftLog {
    /// Opens the log in `dir`, recovering what was written (an empty directory: a new log).
    pub fn open(vfs: Arc<dyn Vfs>, dir: &str, opts: Options) -> Result<RaftLog> {
        vfs.mkdir_all(dir)?;
        let mut seqs: Vec<u64> = vfs.list(dir)?.iter().filter_map(|n| parse_seg_name(n)).collect();
        seqs.sort_unstable();
        // The longest run of consecutive segments that ends with the newest; older ones are
        // segments whose removal was decided but did not all reach the disk.
        let mut start = seqs.len().saturating_sub(1);
        while start > 0 && seqs[start - 1] + 1 == seqs[start] {
            start -= 1;
        }
        let mut log =
            RaftLog { vfs: vfs.clone(), dir: dir.to_string(), opts, segs: BTreeMap::new(), groups: BTreeMap::new(), poisoned: false, stats: Stats::default() };
        for &s in &seqs[..start] {
            vfs.remove(&join(dir, &seg_name(s)))?;
        }
        let run = seqs[start..].to_vec();
        for (k, &seq) in run.iter().enumerate() {
            let last = k + 1 == run.len();
            log.replay_segment(seq, last, k == 0)?;
        }
        for (g, grp) in &log.groups {
            if let Some(k) = grp.index.iter().position(|l| l.is_none()) {
                return corrupt(format!("group {g} misses entry {} (its segment is gone)", grp.info.first_index() + k as u64));
            }
        }
        // What recovery read may not be on the disk yet (a write whose sync failed before
        // the restart): the owner acts on it from now on, so the newest segment, the only one
        // written since the last successful sync, is written anew ([`oliviadb_core::vfs::rewrite`]).
        if let Some((&seq, seg)) = log.segs.iter_mut().next_back() {
            if log.opts.mutation == Mutation::TrustRecovered {
                seg.file.sync()?;
            } else {
                seg.file = oliviadb_core::vfs::rewrite(vfs.as_ref(), &join(dir, &seg_name(seq)), seg.len)?;
            }
        }
        vfs.sync_dir(dir)?;
        oliviadb_core::vfs::sync_ancestors(vfs.as_ref(), dir)?;
        Ok(log)
    }

    fn replay_segment(&mut self, seq: u64, last: bool, first_seg: bool) -> Result<()> {
        let path = join(&self.dir, &seg_name(seq));
        let mut file = self.vfs.open(&path)?;
        let mut len = file.len()?;
        let check = self.opts.mutation != Mutation::SkipChecksum;
        let mut off = 0u64;
        let mut records = 0u64;
        while off < len {
            let rec = read_record(&*file, off, len, check)?;
            let decoded = match &rec {
                Some(p) => match decode_payload(p, seq) {
                    Ok(d) => Some(d),
                    Err(e) if check => return Err(e),
                    Err(_) => None,
                },
                None => None,
            };
            let Some((cp, ops)) = decoded else {
                if !last {
                    return corrupt(format!("segment {seq}: damaged record at offset {off} in a sealed segment"));
                }
                if self.valid_record_follows(&*file, off, len)? {
                    return corrupt(format!("segment {seq}: damaged record at offset {off} followed by valid records"));
                }
                // A torn write: its batch was never acknowledged.
                self.stats.torn_bytes = len - off;
                if self.opts.mutation != Mutation::NoTailCut {
                    file.truncate(off)?;
                    file.sync()?;
                    len = off;
                }
                break;
            };
            let plen = rec.as_ref().unwrap().len() as u64;
            match (records, cp) {
                (0, Some(cp)) => {
                    if cp.seq != seq {
                        return corrupt(format!("segment {seq} starts with the checkpoint of segment {}", cp.seq));
                    }
                    if first_seg {
                        for (g, info) in cp.groups {
                            let n = (info.last_index - info.snapshot.index) as usize;
                            self.groups.insert(g, Group { info, index: std::iter::repeat_n(None, n).collect() });
                        }
                    } else {
                        let have: Vec<(GroupId, &GroupInfo)> = self.groups.iter().map(|(g, grp)| (*g, &grp.info)).collect();
                        let want: Vec<(GroupId, &GroupInfo)> = cp.groups.iter().map(|(g, i)| (*g, i)).collect();
                        if have != want {
                            return corrupt(format!("segment {seq}: checkpoint differs from the segments before it"));
                        }
                    }
                }
                (0, None) => return corrupt(format!("segment {seq} does not start with a checkpoint")),
                (_, Some(_)) => return corrupt(format!("segment {seq}: checkpoint at offset {off}")),
                (_, None) => {}
            }
            for (g, op) in ops {
                let op = shift(op, off + 8);
                self.apply(g, op)?;
            }
            records += 1;
            off += 8 + plen;
        }
        if records == 0 {
            // Nothing valid in it: a segment begun by a write that never finished.
            if !last {
                return corrupt(format!("segment {seq} is empty"));
            }
            drop(file);
            self.vfs.remove(&path)?;
            return Ok(());
        }
        if self.opts.mutation == Mutation::NoTailCut {
            len = file.len()?;
        }
        self.segs.insert(seq, Segment { file, len });
        Ok(())
    }

    /// Whether a valid record starts right after the (damaged) record at `off`, using its
    /// length field.
    fn valid_record_follows(&self, file: &dyn VFile, off: u64, len: u64) -> Result<bool> {
        if len - off < 8 {
            return Ok(false);
        }
        let mut head = [0u8; 8];
        file.read_at(off, &mut head)?;
        let n = u32::from_le_bytes(head[4..].try_into().unwrap()) as u64;
        let next = off + 8 + n;
        if next >= len {
            return Ok(false);
        }
        Ok(read_record(file, next, len, true)?.is_some_and(|p| decode_payload(&p, 0).is_ok()))
    }

    /// Applies one operation to the index (writes and recovery).
    fn apply(&mut self, g: GroupId, op: Applied) -> Result<()> {
        if matches!(op, Applied::Remove) {
            self.groups.remove(&g);
            return Ok(());
        }
        let keep_truncated = self.opts.mutation == Mutation::KeepTruncated;
        let grp = self.groups.entry(g).or_default();
        match op {
            Applied::HardState(hs) => grp.info.hard_state = hs,
            Applied::Snapshot(m) => {
                grp.index.clear();
                grp.info.last_index = m.index;
                grp.info.snapshot = m;
            }
            Applied::Compact(m) => {
                if m.index <= grp.info.snapshot.index || m.index > grp.info.last_index {
                    return corrupt(format!("group {g}: compaction to {} outside ({}, {}]", m.index, grp.info.snapshot.index, grp.info.last_index));
                }
                let n = (m.index - grp.info.snapshot.index) as usize;
                grp.index.drain(..n);
                grp.info.snapshot = m;
            }
            Applied::Entries(es) => {
                let first = es[0].0;
                let new_last = es.last().unwrap().0;
                if first <= grp.info.snapshot.index {
                    return corrupt(format!("group {g}: entry {first} at or before its snapshot at {}", grp.info.snapshot.index));
                }
                let keep = (first - grp.info.snapshot.index - 1) as usize;
                if keep_truncated && keep < grp.index.len() {
                    for (k, (_, loc)) in es.into_iter().enumerate() {
                        if keep + k < grp.index.len() {
                            grp.index[keep + k] = Some(loc);
                        } else {
                            grp.index.push_back(Some(loc));
                        }
                    }
                    grp.info.last_index = grp.info.last_index.max(new_last);
                } else {
                    grp.index.truncate(keep);
                    // Only in recovery: entries between lie in removed segments, and a
                    // later record must drop them.
                    grp.index.resize(keep, None);
                    grp.index.extend(es.into_iter().map(|(_, l)| Some(l)));
                    grp.info.last_index = new_last;
                }
            }
            Applied::Remove => unreachable!(),
        }
        Ok(())
    }

    // ---- reading ----

    /// The groups the log holds.
    pub fn groups(&self) -> impl Iterator<Item = GroupId> + '_ {
        self.groups.keys().copied()
    }

    pub fn info(&self, g: GroupId) -> Option<&GroupInfo> {
        self.groups.get(&g).map(|grp| &grp.info)
    }

    /// The term of entry `index` of group `g` (the snapshot's term at its index).
    pub fn term(&self, g: GroupId, index: u64) -> Option<u64> {
        let grp = self.groups.get(&g)?;
        if index == grp.info.snapshot.index {
            return Some(grp.info.snapshot.term);
        }
        if index < grp.info.snapshot.index || index > grp.info.last_index {
            return None;
        }
        grp.index[(index - grp.info.snapshot.index - 1) as usize].map(|l| l.term)
    }

    /// Entries `lo..hi` of group `g`, read from the segments and checked (checksum, group,
    /// index, term).
    pub fn entries(&self, g: GroupId, lo: u64, hi: u64) -> Result<Vec<Entry>> {
        let Some(grp) = self.groups.get(&g) else { return invalid(format!("no group {g}")) };
        if lo < grp.info.first_index() || hi > grp.info.last_index + 1 || lo > hi {
            return invalid(format!("group {g}: entries {lo}..{hi} outside {}..={}", grp.info.first_index(), grp.info.last_index));
        }
        let mut out = Vec::with_capacity((hi - lo) as usize);
        for i in lo..hi {
            let Some(loc) = grp.index[(i - grp.info.first_index()) as usize] else {
                return corrupt(format!("group {g}: entry {i} has no place"));
            };
            let Some(seg) = self.segs.get(&loc.seg) else {
                return corrupt(format!("group {g}: entry {i} in removed segment {}", loc.seg));
            };
            let mut buf = vec![0u8; loc.len as usize];
            seg.file.read_at(loc.off, &mut buf)?;
            let (eg, e) = decode_entry(&buf)?;
            if eg != g || e.index != i || e.term != loc.term {
                return corrupt(format!("group {g}: entry {i} reads as group {eg} entry {} term {}", e.index, e.term));
            }
            out.push(e);
        }
        Ok(out)
    }

    /// What a group restarts from ([`oliviadb_raft::Raft::new`]): its hard state, snapshot
    /// metadata and the entries after the snapshot.
    pub fn restore(&self, g: GroupId) -> Result<(HardState, SnapshotMeta, Vec<Entry>)> {
        let Some(grp) = self.groups.get(&g) else { return invalid(format!("no group {g}")) };
        let es = self.entries(g, grp.info.first_index(), grp.info.last_index + 1)?;
        Ok((grp.info.hard_state, grp.info.snapshot.clone(), es))
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Segment sequence numbers on disk (oldest first).
    pub fn segments(&self) -> Vec<u64> {
        self.segs.keys().copied().collect()
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    // ---- writing ----

    /// Makes a batch durable: one append and one sync (and a directory sync when it starts a
    /// new segment), then removes the segments no group needs any more. `Ok` acknowledges
    /// the batch. A batch that breaks a rule of the log is refused before anything is
    /// written (`Error::Invalid`); an I/O error leaves the log refusing writes until it is
    /// reopened.
    pub fn write(&mut self, b: &Batch) -> Result<()> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if b.ops.is_empty() {
            return Ok(());
        }
        self.validate(b)?;
        let active = self.segs.last_key_value().map(|(&s, seg)| (s, seg.len));
        let (seq, rotate) = match active {
            Some((s, len)) if len < self.opts.segment_bytes => (s, false),
            Some((s, _)) => (s + 1, true),
            None => (1, true),
        };
        let mut payload = Vec::new();
        payload.push(if rotate { FLAG_CHECKPOINT } else { 0 });
        if rotate {
            put_u64(&mut payload, seq);
            put_varint(&mut payload, self.groups.len() as u64);
            for (g, grp) in &self.groups {
                put_u64(&mut payload, *g);
                put_hard_state(&mut payload, &grp.info.hard_state);
                put_meta(&mut payload, &grp.info.snapshot);
                put_u64(&mut payload, grp.info.last_index);
            }
        }
        put_varint(&mut payload, b.ops.len() as u64);
        let mut applied = Vec::with_capacity(b.ops.len());
        let mut blob = Vec::new();
        for (g, op) in &b.ops {
            let kind = match op {
                Op::HardState(_) => OP_HARD_STATE,
                Op::Snapshot(_) => OP_SNAPSHOT,
                Op::Entries(_) => OP_ENTRIES,
                Op::Compact(_) => OP_COMPACT,
                Op::Remove => OP_REMOVE,
            };
            payload.push(kind);
            put_u64(&mut payload, *g);
            let a = match op {
                Op::HardState(hs) => {
                    put_hard_state(&mut payload, hs);
                    Applied::HardState(*hs)
                }
                Op::Snapshot(m) => {
                    put_meta(&mut payload, m);
                    Applied::Snapshot(m.clone())
                }
                Op::Compact(m) => {
                    put_meta(&mut payload, m);
                    Applied::Compact(m.clone())
                }
                Op::Remove => Applied::Remove,
                Op::Entries(es) => {
                    put_varint(&mut payload, es.len() as u64);
                    let mut locs = Vec::with_capacity(es.len());
                    for e in es {
                        blob.clear();
                        put_entry(&mut blob, *g, e);
                        put_varint(&mut payload, blob.len() as u64);
                        let off = payload.len() as u64;
                        payload.extend_from_slice(&blob);
                        locs.push((e.index, Loc { seg: seq, off, len: blob.len() as u32, term: e.term }));
                    }
                    Applied::Entries(locs)
                }
            };
            applied.push((*g, a));
        }
        if payload.len() > MAX_PAYLOAD {
            return invalid(format!("batch of {} bytes is longer than a record holds", payload.len()));
        }
        let mut rec = Vec::with_capacity(8 + payload.len());
        rec.extend_from_slice(&[0; 4]);
        rec.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        rec.extend_from_slice(&payload);
        let crc = crc32c(&rec[4..]);
        rec[..4].copy_from_slice(&crc.to_le_bytes());
        let off = match self.persist(seq, rotate, &rec) {
            Ok(off) => off,
            Err(e) => {
                self.poisoned = true;
                return Err(e);
            }
        };
        for (g, a) in applied {
            // Validated above; an error here is a bug in validation, and the log is not
            // trusted after it.
            if let Err(e) = self.apply(g, shift(a, off + 8)) {
                self.poisoned = true;
                return Err(e);
            }
        }
        if let Err(e) = self.remove_obsolete() {
            self.poisoned = true;
            return Err(e);
        }
        Ok(())
    }

    fn persist(&mut self, seq: u64, rotate: bool, rec: &[u8]) -> Result<u64> {
        if rotate {
            let file = self.vfs.create(&join(&self.dir, &seg_name(seq)))?;
            self.segs.insert(seq, Segment { file, len: 0 });
            self.stats.segments_created += 1;
        }
        let sync = self.opts.mutation != Mutation::NoSync;
        let seg = self.segs.get_mut(&seq).unwrap();
        let off = seg.len;
        seg.file.append(rec)?;
        seg.len += rec.len() as u64;
        if sync {
            seg.file.sync()?;
            self.stats.syncs += 1;
            if rotate {
                self.vfs.sync_dir(&self.dir)?;
                self.stats.dir_syncs += 1;
            }
        }
        self.stats.writes += 1;
        self.stats.bytes += rec.len() as u64;
        Ok(off)
    }

    /// Removes, oldest first, the segments before the oldest one holding a live entry.
    fn remove_obsolete(&mut self) -> Result<()> {
        let Some(&active) = self.segs.keys().next_back() else { return Ok(()) };
        let firsts = self.groups.values().filter_map(|grp| grp.index.iter().flatten().next().map(|l| l.seg));
        let bound = if self.opts.mutation == Mutation::RemoveLiveSegment { firsts.max() } else { firsts.min() };
        let bound = bound.map_or(active, |b| b.min(active));
        let old: Vec<u64> = self.segs.range(..bound).map(|(&s, _)| s).collect();
        for s in old {
            self.segs.remove(&s);
            self.vfs.remove(&join(&self.dir, &seg_name(s)))?;
            self.stats.segments_removed += 1;
        }
        Ok(())
    }

    /// Checks a batch against the rules of the log before anything is written.
    fn validate(&self, b: &Batch) -> Result<()> {
        let mut stages: BTreeMap<GroupId, Stage> = BTreeMap::new();
        let mut removed: BTreeSet<GroupId> = BTreeSet::new();
        for (g, op) in &b.ops {
            let st = stages.entry(*g).or_insert_with(|| match self.groups.get(g) {
                Some(grp) => Stage {
                    term: grp.info.hard_state.term,
                    snap_index: grp.info.snapshot.index,
                    snap_term: grp.info.snapshot.term,
                    last: grp.info.last_index,
                    stored_upto: grp.info.last_index,
                    added: BTreeMap::new(),
                },
                None => Stage { term: 0, snap_index: 0, snap_term: 0, last: 0, stored_upto: 0, added: BTreeMap::new() },
            });
            let stored = |i: u64| if removed.contains(g) { None } else { self.term(*g, i) };
            let term_at = |st: &Stage, i: u64| -> Option<u64> {
                if i == st.snap_index {
                    return Some(st.snap_term);
                }
                if i < st.snap_index || i > st.last {
                    return None;
                }
                st.added.get(&i).copied().or_else(|| if i <= st.stored_upto { stored(i) } else { None })
            };
            match op {
                Op::HardState(hs) => {
                    if hs.term < st.term {
                        return invalid(format!("group {g}: term {} after term {}", hs.term, st.term));
                    }
                    st.term = hs.term;
                }
                Op::Snapshot(m) => {
                    if m.index <= st.snap_index {
                        return invalid(format!("group {g}: snapshot at {} not after the one at {}", m.index, st.snap_index));
                    }
                    st.snap_index = m.index;
                    st.snap_term = m.term;
                    st.last = m.index;
                    st.stored_upto = 0;
                    st.added.clear();
                }
                Op::Compact(m) => {
                    if m.index <= st.snap_index || m.index > st.last {
                        return invalid(format!("group {g}: compaction to {} outside ({}, {}]", m.index, st.snap_index, st.last));
                    }
                    if term_at(st, m.index) != Some(m.term) {
                        return invalid(format!("group {g}: compaction to {} with term {}, the entry has {:?}", m.index, m.term, term_at(st, m.index)));
                    }
                    st.snap_index = m.index;
                    st.snap_term = m.term;
                    st.added = st.added.split_off(&(m.index + 1));
                }
                Op::Entries(es) => {
                    let Some(e0) = es.first() else { return invalid(format!("group {g}: no entries")) };
                    let first = e0.index;
                    if first <= st.snap_index || first > st.last + 1 {
                        return invalid(format!("group {g}: entries from {first} do not join the log ({}, {}]", st.snap_index, st.last));
                    }
                    let mut prev = term_at(st, first - 1).unwrap_or(0);
                    for (k, e) in es.iter().enumerate() {
                        if e.index != first + k as u64 {
                            return invalid(format!("group {g}: entry {} where {} belongs", e.index, first + k as u64));
                        }
                        if e.term < prev {
                            return invalid(format!("group {g}: entry {} has term {} after term {prev}", e.index, e.term));
                        }
                        prev = e.term;
                    }
                    st.stored_upto = st.stored_upto.min(first - 1);
                    st.added.split_off(&first);
                    st.added.extend(es.iter().map(|e| (e.index, e.term)));
                    st.last = es.last().unwrap().index;
                }
                Op::Remove => {
                    *st = Stage { term: 0, snap_index: 0, snap_term: 0, last: 0, stored_upto: 0, added: BTreeMap::new() };
                    removed.insert(*g);
                }
            }
        }
        Ok(())
    }
}

/// Makes entry places of a decoded or encoded payload absolute (the payload starts at
/// `base` in its segment).
fn shift(op: Applied, base: u64) -> Applied {
    match op {
        Applied::Entries(es) => Applied::Entries(es.into_iter().map(|(i, l)| (i, Loc { off: l.off + base, ..l })).collect()),
        a => a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_names_round_trip() {
        assert_eq!(parse_seg_name(&seg_name(42)), Some(42));
        assert_eq!(parse_seg_name("42.seg"), None);
        assert_eq!(parse_seg_name("0000000000000000004x.seg"), None);
    }
}
