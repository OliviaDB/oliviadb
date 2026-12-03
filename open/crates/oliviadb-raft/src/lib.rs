// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! One Raft group as a pure state machine.
//!
//! No I/O and no clock: the caller feeds [`Raft::tick`], [`Raft::step`] (a message from a
//! peer), [`Raft::propose`], [`Raft::propose_conf_change`], [`Raft::read`] and
//! [`Raft::compact`], and takes a [`Ready`] after each call: the hard state, snapshot and log
//! entries to persist, the messages to send, the committed entries to apply and the reads
//! that may now be answered. The caller must persist a `Ready`'s hard state, snapshot and
//! entries before it sends its messages (a vote or an acknowledgement promises what is on
//! disk) and apply its committed entries in order.
//!
//! The rules are the published ones, and each function names where it comes from:
//!
//! * \[R\] D. Ongaro and J. Ousterhout, "In Search of an Understandable Consensus Algorithm
//!   (Extended Version)", USENIX ATC 2014: section 5 and Figure 2 (state, RequestVote,
//!   AppendEntries, rules for servers), 5.4.1 (election restriction), 5.4.2 (committing
//!   entries from previous terms), 7 and Figure 13 (log compaction, InstallSnapshot), 8 (a
//!   new leader's no-op, read-only operations).
//! * \[T\] D. Ongaro, "Consensus: Bridging Theory and Practice", PhD thesis, Stanford, 2014:
//!   chapter 3 (basic Raft), 4.1 (single-server membership changes: a server uses the latest
//!   configuration in its log, one change at a time), 4.2.1 (new servers join as non-voting
//!   members: learners), 4.2.2 (removing the current leader), 4.2.3 (disruptive servers:
//!   ignore RequestVote while a leader is heard), 5.1-5.4 (snapshots of the state machine,
//!   InstallSnapshot), 6.2 (a leader steps down without a quorum: check-quorum), 6.4
//!   (ReadIndex), 6.4.1 (leases), 9.6 (pre-vote).
//! * \[D\] D. Ongaro, "bug in single-server membership changes", raft-dev mailing list, July
//!   2015: a leader may append a configuration entry only after an entry of its own term
//!   has committed.
//!
//! A snapshot travels in one InstallSnapshot message (the paper's `offset`/`done` chunking
//! is not needed in memory; chunking belongs with the node's transport).

pub mod lin;
mod rng;
pub mod sim;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub type NodeId = u64;

/// The voting members and the learners of the group (\[T\] 4.1, 4.2.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Membership {
    pub voters: BTreeSet<NodeId>,
    /// Receive the log, never vote, never count towards a quorum.
    pub learners: BTreeSet<NodeId>,
}

impl Membership {
    pub fn with_voters(ids: impl IntoIterator<Item = NodeId>) -> Membership {
        Membership { voters: ids.into_iter().collect(), learners: BTreeSet::new() }
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.voters.contains(&id) || self.learners.contains(&id)
    }

    pub fn members(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.voters.iter().chain(self.learners.iter()).copied()
    }

    fn quorum(&self) -> usize {
        self.voters.len() / 2 + 1
    }
}

/// A log entry. `conf`: a configuration entry (\[T\] 4.1). An entry with empty `data` and no
/// `conf` is the no-op a new leader appends (\[R\] 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub term: u64,
    pub index: u64,
    pub data: Vec<u8>,
    pub conf: Option<Membership>,
}

/// What a snapshot replaces: the log up to `index` (\[R\] 7, \[T\] 5.1). `membership`: the
/// configuration as of `index`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub index: u64,
    pub term: u64,
    pub membership: Membership,
}

/// A snapshot: its place in the log and the state machine's state, opaque to Raft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub meta: SnapshotMeta,
    pub data: Vec<u8>,
}

/// What must survive a crash besides the log and the snapshot (\[R\] Figure 2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HardState {
    pub term: u64,
    pub vote: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub from: NodeId,
    pub to: NodeId,
    pub term: u64,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// \[T\] 9.6: asks whether a real election at `term` (the sender's term + 1) could win;
    /// the receiver's term does not change.
    PreVote {
        last_index: u64,
        last_term: u64,
    },
    PreVoteResp {
        granted: bool,
    },
    /// \[R\] Figure 2, RequestVote.
    Vote {
        last_index: u64,
        last_term: u64,
    },
    VoteResp {
        granted: bool,
    },
    /// \[R\] Figure 2, AppendEntries; also the heartbeat. `seq` numbers the leader's rounds
    /// for ReadIndex and leases (\[T\] 6.4): the follower echoes it.
    Append {
        prev_index: u64,
        prev_term: u64,
        entries: Vec<Entry>,
        commit: u64,
        seq: u64,
    },
    /// `success`: `index` is the last index known to match the leader. Otherwise `index` is
    /// where the leader should try next.
    AppendResp {
        success: bool,
        index: u64,
        seq: u64,
    },
    /// \[R\] Figure 13, InstallSnapshot, in one piece; answered with `AppendResp`.
    Snapshot {
        snapshot: Snapshot,
        seq: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Follower,
    PreCandidate,
    Candidate,
    Leader,
}

/// How a leader serves a read (\[T\] 6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMode {
    /// ReadIndex: a heartbeat round confirms the leadership after the read arrived.
    Safe,
    /// Leader lease (\[T\] 6.4.1): no round while a quorum acknowledged a heartbeat sent
    /// less than `election_ticks - lease_margin_ticks` ago. Safe only when clocks do not
    /// drift apart by more than the margin over an election timeout.
    Lease,
}

/// Deliberately broken variants, for the simulator's own tests: each one breaks one rule
/// so that a test can show the checker catches it. Never set outside those tests.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mutation {
    #[default]
    None,
    /// Grant a vote even after voting for another candidate in the term.
    VoteTwice,
    /// Accept AppendEntries that carry entries without comparing the term at `prev_index`.
    SkipLogCheck,
    /// Grant a vote without the election restriction (\[R\] 5.4.1).
    VoteIgnoresLog,
    /// Follower commits up to the leader's commit index even beyond the entries the
    /// leader's message proved to match (\[R\] Figure 2, AppendEntries rule 5).
    CommitBeyondMatch,
    /// Leader counts replicas for entries of earlier terms (\[R\] 5.4.2, Figure 8).
    CommitOldTerm,
    /// Leader answers reads at once, without confirming its leadership (\[T\] 6.4).
    ReadWithoutQuorum,
    /// The lease runs three election timeouts instead of one (\[T\] 6.4.1 bounds it by the
    /// election timeout).
    LeaseTooLong,
    /// Followers vote while they hear a leader, so a lease can outlive the leadership
    /// (\[T\] 4.2.3 is what makes 6.4.1 safe).
    LeaseWithoutVoteGuard,
    /// A new configuration change while one is still uncommitted (\[T\] 4.1).
    ConcurrentConfChanges,
    /// A configuration change before an entry of the leader's term committed (\[D\]).
    ConfChangeBeforeTermCommit,
    /// Learners count towards the commit quorum (\[T\] 4.2.1: they are non-voting).
    LearnerCountsInQuorum,
    /// A follower installing a snapshot keeps the entries after it even when its entry at
    /// the snapshot's index has another term (\[R\] Figure 13, receiver rules 6 and 7).
    SnapshotKeepsConflictingLog,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub id: NodeId,
    /// The voters of a new group, this node included, used until the log or a snapshot
    /// holds a configuration. Empty for a node that joins an existing group: it waits to be
    /// added and to receive the log (\[T\] 4.2.1).
    pub peers: Vec<NodeId>,
    /// The minimum election timeout; each timeout is drawn from `[e, 2e)` (\[R\] 5.2).
    pub election_ticks: u64,
    pub heartbeat_ticks: u64,
    pub pre_vote: bool,
    pub check_quorum: bool,
    pub read_mode: ReadMode,
    pub lease_margin_ticks: u64,
    /// At most this many entries in one AppendEntries.
    pub max_entries: usize,
    /// Seeds the election timeout jitter.
    pub seed: u64,
    #[doc(hidden)]
    pub mutation: Mutation,
}

impl Config {
    pub fn new(id: NodeId, peers: Vec<NodeId>) -> Config {
        Config {
            id,
            peers,
            election_ticks: 10,
            heartbeat_ticks: 2,
            pre_vote: true,
            check_quorum: true,
            read_mode: ReadMode::Safe,
            lease_margin_ticks: 1,
            max_entries: 64,
            seed: id,
            mutation: Mutation::None,
        }
    }
}

/// A read that may be answered once the state machine has applied `index`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadState {
    pub ctx: u64,
    pub index: u64,
}

/// The output of the calls since the last `ready()`.
#[derive(Clone, Debug, Default)]
pub struct Ready {
    /// Persist when `Some`.
    pub hard_state: Option<HardState>,
    /// A snapshot received from the leader: persist it, then restore the state machine
    /// from it (its entries are applied). The stored log then becomes exactly `entries`.
    pub snapshot: Option<Snapshot>,
    /// Persist: stored entries from `entries[0].index` on are replaced by these (all of the
    /// stored log when `snapshot` is set).
    pub entries: Vec<Entry>,
    /// Send after persisting.
    pub messages: Vec<Message>,
    /// Apply in order, after persisting.
    pub committed: Vec<Entry>,
    /// Answer after the state machine has applied `index`.
    pub reads: Vec<ReadState>,
    /// Reads this node could not serve (not the leader, or it stepped down).
    pub failed_reads: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposeError {
    NotLeader { leader: Option<NodeId> },
}

/// One membership change (\[T\] 4.1: one server at a time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfChange {
    /// A new voter, or a learner promoted.
    AddVoter(NodeId),
    AddLearner(NodeId),
    /// Removes a voter or a learner (the leader itself too, \[T\] 4.2.2).
    Remove(NodeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfChangeError {
    NotLeader {
        leader: Option<NodeId>,
    },
    /// The last change is not committed yet (\[T\] 4.1).
    Pending,
    /// No entry of this leader's term has committed yet (\[D\]).
    TermNotCommitted,
    /// The configuration would not change, or would lose its last voter.
    NoChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactError {
    /// The index is not applied yet, or is not past the current snapshot.
    OutOfRange,
}

struct PendingRead {
    ctx: u64,
    seq: u64,
    index: u64,
}

pub struct Raft {
    cfg: Config,
    rng: rng::Rng,
    // persistent ([R] Figure 2, 7)
    term: u64,
    vote: Option<NodeId>,
    snapshot: Snapshot,
    /// The entries after `snapshot.meta.index`.
    log: Vec<Entry>,
    // volatile
    membership: Membership,
    /// Index of the last configuration entry in the log (0: none; the snapshot's holds).
    conf_index: u64,
    role: Role,
    leader: Option<NodeId>,
    commit: u64,
    applied: u64,
    now: u64,
    election_elapsed: u64,
    election_timeout: u64,
    /// Ticks since this node last heard a leader of its term; starts at 0 after a restart
    /// so a restarted node does not vote for an election timeout ([T] 4.2.3, 6.4.1).
    leader_age: u64,
    heartbeat_elapsed: u64,
    quorum_elapsed: u64,
    votes: BTreeMap<NodeId, bool>,
    // leader state ([R] Figure 2)
    next: BTreeMap<NodeId, u64>,
    matched: BTreeMap<NodeId, u64>,
    active: BTreeSet<NodeId>,
    acked_seq: BTreeMap<NodeId, u64>,
    seq: u64,
    seq_tick: VecDeque<(u64, u64)>,
    term_start: u64,
    reads: Vec<PendingRead>,
    // output
    persisted: HardState,
    unstable_from: Option<u64>,
    snapshot_received: bool,
    out: Ready,
}

impl Raft {
    /// A node starting from what it persisted: its hard state, its snapshot (`None` for
    /// none) and the log entries after the snapshot. A new group: default hard state, no
    /// snapshot, an empty log.
    pub fn new(cfg: Config, hs: HardState, snapshot: Option<Snapshot>, log: Vec<Entry>) -> Raft {
        assert!(cfg.election_ticks > cfg.heartbeat_ticks && cfg.heartbeat_ticks > 0);
        let snapshot = snapshot.unwrap_or_else(|| Snapshot {
            meta: SnapshotMeta { index: 0, term: 0, membership: Membership::with_voters(cfg.peers.iter().copied()) },
            data: Vec::new(),
        });
        for (i, e) in log.iter().enumerate() {
            assert_eq!(e.index, snapshot.meta.index + i as u64 + 1, "log must follow the snapshot and be contiguous");
        }
        let start = snapshot.meta.index;
        let mut r = Raft {
            rng: rng::Rng::new(cfg.seed),
            cfg,
            term: hs.term,
            vote: hs.vote,
            snapshot,
            log,
            membership: Membership::default(),
            conf_index: 0,
            role: Role::Follower,
            leader: None,
            commit: start,
            applied: start,
            now: 0,
            election_elapsed: 0,
            election_timeout: 0,
            leader_age: 0,
            heartbeat_elapsed: 0,
            quorum_elapsed: 0,
            votes: BTreeMap::new(),
            next: BTreeMap::new(),
            matched: BTreeMap::new(),
            active: BTreeSet::new(),
            acked_seq: BTreeMap::new(),
            seq: 0,
            seq_tick: VecDeque::new(),
            term_start: 0,
            reads: Vec::new(),
            persisted: hs,
            unstable_from: None,
            snapshot_received: false,
            out: Ready::default(),
        };
        r.refresh_membership();
        r.reset_election_timeout();
        r
    }

    pub fn id(&self) -> NodeId {
        self.cfg.id
    }
    pub fn role(&self) -> Role {
        self.role
    }
    pub fn term(&self) -> u64 {
        self.term
    }
    pub fn leader(&self) -> Option<NodeId> {
        self.leader
    }
    pub fn commit(&self) -> u64 {
        self.commit
    }
    /// The entries after the snapshot.
    pub fn log(&self) -> &[Entry] {
        &self.log
    }
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }
    /// The configuration in force: the latest in the log, committed or not (\[T\] 4.1).
    pub fn membership(&self) -> &Membership {
        &self.membership
    }
    /// Whether the latest configuration is committed.
    pub fn conf_committed(&self) -> bool {
        self.conf_index <= self.commit
    }
    pub fn first_index(&self) -> u64 {
        self.snapshot.meta.index + 1
    }
    pub fn last_index(&self) -> u64 {
        self.snapshot.meta.index + self.log.len() as u64
    }

    /// The entry at `index`, if it is in the log (not compacted).
    pub fn entry(&self, index: u64) -> Option<&Entry> {
        let off = self.snapshot.meta.index;
        if index <= off { None } else { self.log.get((index - off - 1) as usize) }
    }

    fn last_term(&self) -> u64 {
        self.log.last().map_or(self.snapshot.meta.term, |e| e.term)
    }

    /// The term of the entry at `index`, if in the log or the snapshot's last.
    pub fn term_at(&self, index: u64) -> Option<u64> {
        if index == self.snapshot.meta.index { Some(self.snapshot.meta.term) } else { self.entry(index).map(|e| e.term) }
    }

    fn pos(&self, index: u64) -> usize {
        (index - self.snapshot.meta.index - 1) as usize
    }

    fn is_voter(&self) -> bool {
        self.membership.voters.contains(&self.cfg.id)
    }

    fn others(&self) -> Vec<NodeId> {
        self.membership.members().filter(|&p| p != self.cfg.id).collect()
    }

    fn other_voters(&self) -> Vec<NodeId> {
        self.membership.voters.iter().copied().filter(|&p| p != self.cfg.id).collect()
    }

    /// [T] 4.1: the latest configuration in the log, else the snapshot's.
    fn refresh_membership(&mut self) {
        match self.log.iter().rev().find(|e| e.conf.is_some()) {
            Some(e) => {
                self.membership = e.conf.clone().unwrap();
                self.conf_index = e.index;
            }
            None => {
                self.membership = self.snapshot.meta.membership.clone();
                self.conf_index = 0;
            }
        }
        if self.role == Role::Leader {
            self.sync_progress();
        }
    }

    /// The configuration as of `index` (for a snapshot's metadata).
    fn membership_at(&self, index: u64) -> Membership {
        let off = self.snapshot.meta.index;
        self.log[..(index - off) as usize].iter().rev().find_map(|e| e.conf.clone()).unwrap_or_else(|| self.snapshot.meta.membership.clone())
    }

    /// The leader tracks exactly the members of the configuration in force.
    fn sync_progress(&mut self) {
        let last = self.last_index();
        let members: BTreeSet<NodeId> = self.others().into_iter().collect();
        self.next.retain(|p, _| members.contains(p));
        self.matched.retain(|p, _| members.contains(p));
        self.acked_seq.retain(|p, _| members.contains(p));
        self.active.retain(|p| members.contains(p));
        for p in members {
            self.next.entry(p).or_insert(last + 1);
            self.matched.entry(p).or_insert(0);
        }
    }

    fn reset_election_timeout(&mut self) {
        let e = self.cfg.election_ticks;
        self.election_timeout = e + self.rng.below(e);
        self.election_elapsed = 0;
    }

    fn send(&mut self, to: NodeId, term: u64, body: Body) {
        self.out.messages.push(Message { from: self.cfg.id, to, term, body });
    }

    fn mark_unstable(&mut self, index: u64) {
        self.unstable_from = Some(self.unstable_from.map_or(index, |u| u.min(index)));
    }

    /// Takes the output accumulated since the last call.
    pub fn ready(&mut self) -> Ready {
        let mut out = std::mem::take(&mut self.out);
        let hs = HardState { term: self.term, vote: self.vote };
        if hs != self.persisted {
            out.hard_state = Some(hs);
            self.persisted = hs;
        }
        if self.snapshot_received {
            self.snapshot_received = false;
            self.unstable_from = None;
            out.snapshot = Some(self.snapshot.clone());
            out.entries = self.log.clone();
        } else if let Some(from) = self.unstable_from.take() {
            let from = from.max(self.first_index());
            if from <= self.last_index() {
                out.entries = self.log[self.pos(from)..].to_vec();
            }
        }
        // The commit index never passes the log; only a broken variant could truncate below it.
        let commit = self.commit.min(self.last_index());
        if commit > self.applied {
            out.committed = self.log[self.pos(self.applied + 1)..self.pos(commit) + 1].to_vec();
            self.applied = commit;
        }
        out
    }

    /// The state machine has a snapshot of its state at `index` (applied): the log up to it
    /// is discarded (\[R\] 7, \[T\] 5.1). The caller persists the snapshot before it drops the
    /// stored entries up to `index`.
    pub fn compact(&mut self, index: u64, data: Vec<u8>) -> Result<SnapshotMeta, CompactError> {
        if index <= self.snapshot.meta.index || index > self.applied {
            return Err(CompactError::OutOfRange);
        }
        let meta = SnapshotMeta { index, term: self.term_at(index).unwrap(), membership: self.membership_at(index) };
        let cut = self.pos(index) + 1;
        self.log.drain(..cut);
        self.snapshot = Snapshot { meta: meta.clone(), data };
        Ok(meta)
    }

    // ---- roles ([R] 5.1, 5.2) ----

    fn become_follower(&mut self, term: u64, leader: Option<NodeId>) {
        if term > self.term {
            self.term = term;
            self.vote = None;
        }
        if self.role == Role::Leader {
            self.fail_reads();
        }
        self.role = Role::Follower;
        self.leader = leader;
        self.reset_election_timeout();
    }

    fn fail_reads(&mut self) {
        let failed: Vec<u64> = self.reads.drain(..).map(|r| r.ctx).collect();
        self.out.failed_reads.extend(failed);
    }

    fn start_election(&mut self) {
        // Learners, removed servers and servers not yet added never campaign ([T] 4.2.1).
        if !self.is_voter() {
            self.reset_election_timeout();
            return;
        }
        if self.cfg.pre_vote {
            self.become_pre_candidate();
        } else {
            self.become_candidate();
        }
    }

    /// [T] 9.6: ask first, at our term + 1, without changing our term.
    fn become_pre_candidate(&mut self) {
        self.role = Role::PreCandidate;
        self.leader = None;
        self.votes.clear();
        self.votes.insert(self.cfg.id, true);
        self.reset_election_timeout();
        if self.won() {
            self.become_candidate();
            return;
        }
        let (li, lt, t) = (self.last_index(), self.last_term(), self.term + 1);
        for p in self.other_voters() {
            self.send(p, t, Body::PreVote { last_index: li, last_term: lt });
        }
    }

    /// [R] 5.2: a new term, a vote for ourselves, RequestVote to every voter.
    fn become_candidate(&mut self) {
        self.term += 1;
        self.vote = Some(self.cfg.id);
        self.role = Role::Candidate;
        self.leader = None;
        self.votes.clear();
        self.votes.insert(self.cfg.id, true);
        self.reset_election_timeout();
        if self.won() {
            self.become_leader();
            return;
        }
        let (li, lt, t) = (self.last_index(), self.last_term(), self.term);
        for p in self.other_voters() {
            self.send(p, t, Body::Vote { last_index: li, last_term: lt });
        }
    }

    /// A majority of the voters of our configuration granted.
    fn won(&self) -> bool {
        let granted = self.votes.iter().filter(|(p, g)| **g && self.membership.voters.contains(p)).count();
        granted >= self.membership.quorum()
    }

    /// [R] 5.3 (nextIndex, matchIndex) and 8: a new leader appends a no-op of its term,
    /// which commits the entries of earlier terms (5.4.2) and lets reads start (\[T\] 6.4).
    fn become_leader(&mut self) {
        self.role = Role::Leader;
        self.leader = Some(self.cfg.id);
        self.heartbeat_elapsed = 0;
        self.quorum_elapsed = 0;
        self.active.clear();
        self.acked_seq.clear();
        self.seq_tick.clear();
        self.next.clear();
        self.matched.clear();
        self.sync_progress();
        self.append_local(Vec::new(), None);
        self.term_start = self.last_index();
        self.new_seq();
        self.broadcast_append();
    }

    fn append_local(&mut self, data: Vec<u8>, conf: Option<Membership>) -> u64 {
        let index = self.last_index() + 1;
        let is_conf = conf.is_some();
        self.log.push(Entry { term: self.term, index, data, conf });
        self.mark_unstable(index);
        if is_conf {
            self.refresh_membership();
        }
        self.maybe_commit();
        index
    }

    fn new_seq(&mut self) {
        self.seq += 1;
        self.seq_tick.push_back((self.seq, self.now));
        // A round older than twice the election timeout can no longer give a lease.
        let horizon = self.now.saturating_sub(2 * self.cfg.election_ticks);
        while self.seq_tick.len() > 1 && self.seq_tick[0].1 < horizon {
            self.seq_tick.pop_front();
        }
    }

    fn seq_sent_at(&self, seq: u64) -> Option<u64> {
        self.seq_tick.iter().find(|(s, _)| *s == seq).map(|(_, t)| *t)
    }

    // ---- inputs ----

    /// One tick of the logical clock.
    pub fn tick(&mut self) {
        self.now += 1;
        self.leader_age = self.leader_age.saturating_add(1);
        if self.role == Role::Leader {
            self.heartbeat_elapsed += 1;
            self.quorum_elapsed += 1;
            // [T] 6.2: a leader that has not heard from a quorum for an election timeout
            // steps down, so clients find the real leader.
            if self.cfg.check_quorum && self.quorum_elapsed >= self.cfg.election_ticks {
                self.quorum_elapsed = 0;
                let heard = self.active.iter().filter(|p| self.membership.voters.contains(p)).count() + usize::from(self.is_voter());
                self.active.clear();
                if heard < self.membership.quorum() {
                    let t = self.term;
                    self.become_follower(t, None);
                    return;
                }
            }
            if self.heartbeat_elapsed >= self.cfg.heartbeat_ticks {
                self.heartbeat_elapsed = 0;
                self.new_seq();
                self.broadcast_append();
            }
        } else {
            self.election_elapsed += 1;
            if self.election_elapsed >= self.election_timeout {
                self.start_election();
            }
        }
    }

    /// Starts an election now, as when the election timeout elapses (what TimeoutNow does
    /// in leadership transfer, \[T\] 3.10). Voters still apply their own rules.
    pub fn campaign(&mut self) {
        if self.role != Role::Leader {
            self.start_election();
        }
    }

    /// Appends a command to the log; its index, or where the leader is.
    pub fn propose(&mut self, data: Vec<u8>) -> Result<u64, ProposeError> {
        assert!(!data.is_empty(), "empty data is the leader's no-op");
        if self.role != Role::Leader {
            return Err(ProposeError::NotLeader { leader: self.leader });
        }
        let index = self.append_local(data, None);
        self.broadcast_append();
        Ok(index)
    }

    /// Appends a configuration entry; it takes effect at once on the leader, and on each
    /// server when that server appends it (\[T\] 4.1).
    pub fn propose_conf_change(&mut self, cc: ConfChange) -> Result<u64, ConfChangeError> {
        if self.role != Role::Leader {
            return Err(ConfChangeError::NotLeader { leader: self.leader });
        }
        if self.conf_index > self.commit && self.cfg.mutation != Mutation::ConcurrentConfChanges {
            return Err(ConfChangeError::Pending);
        }
        if self.commit < self.term_start && self.cfg.mutation != Mutation::ConfChangeBeforeTermCommit {
            return Err(ConfChangeError::TermNotCommitted);
        }
        let mut m = self.membership.clone();
        match cc {
            ConfChange::AddVoter(id) => {
                m.learners.remove(&id);
                m.voters.insert(id);
            }
            ConfChange::AddLearner(id) => {
                if m.voters.contains(&id) {
                    return Err(ConfChangeError::NoChange);
                }
                m.learners.insert(id);
            }
            ConfChange::Remove(id) => {
                m.voters.remove(&id);
                m.learners.remove(&id);
            }
        }
        if m == self.membership || m.voters.is_empty() {
            return Err(ConfChangeError::NoChange);
        }
        let index = self.append_local(Vec::new(), Some(m));
        self.broadcast_append();
        Ok(index)
    }

    /// A linearizable read (\[T\] 6.4). `ctx` comes back in a [`ReadState`] once the read may
    /// be served at its index, or in `failed_reads`.
    pub fn read(&mut self, ctx: u64) {
        if self.role != Role::Leader {
            self.out.failed_reads.push(ctx);
            return;
        }
        // [T] 6.4 step 1: the read index is the commit index once an entry of this term
        // has committed; until then the no-op's index stands in for it.
        let index = self.commit.max(self.term_start);
        if self.cfg.mutation == Mutation::ReadWithoutQuorum {
            self.out.reads.push(ReadState { ctx, index: self.commit });
            return;
        }
        if self.cfg.read_mode == ReadMode::Lease && self.commit >= self.term_start && self.lease_valid() {
            self.out.reads.push(ReadState { ctx, index });
            return;
        }
        // [T] 6.4 step 2: a fresh heartbeat round confirms nobody has replaced us.
        self.new_seq();
        self.reads.push(PendingRead { ctx, seq: self.seq, index });
        self.broadcast_append();
        self.check_reads();
    }

    /// [T] 6.4.1: the lease runs from when the round a quorum of voters acknowledged was sent.
    fn lease_valid(&self) -> bool {
        let mut sent: Vec<u64> = if self.is_voter() { vec![self.now] } else { Vec::new() };
        for p in self.other_voters() {
            if let Some(t) = self.acked_seq.get(&p).and_then(|&s| self.seq_sent_at(s)) {
                sent.push(t);
            }
        }
        let q = self.membership.quorum();
        if sent.len() < q {
            return false;
        }
        sent.sort_unstable_by(|a, b| b.cmp(a));
        let start = sent[q - 1];
        let span = if self.cfg.mutation == Mutation::LeaseTooLong { 3 * self.cfg.election_ticks } else { self.cfg.election_ticks };
        self.now < start + span.saturating_sub(self.cfg.lease_margin_ticks)
    }

    fn check_reads(&mut self) {
        if self.reads.is_empty() {
            return;
        }
        let mut acked: Vec<u64> = self.other_voters().iter().map(|p| self.acked_seq.get(p).copied().unwrap_or(0)).collect();
        if self.is_voter() {
            acked.push(u64::MAX);
        }
        acked.sort_unstable_by(|a, b| b.cmp(a));
        let q = self.membership.quorum();
        let Some(&confirmed) = acked.get(q - 1) else { return };
        let commit = self.commit;
        let mut i = 0;
        while i < self.reads.len() {
            let r = &self.reads[i];
            if r.seq <= confirmed && commit >= r.index {
                let r = self.reads.remove(i);
                self.out.reads.push(ReadState { ctx: r.ctx, index: r.index });
            } else {
                i += 1;
            }
        }
    }

    /// A message from a peer. Messages from servers outside the configuration are taken
    /// too: a new server hears the leader before it learns it is a member (\[T\] 4.1).
    pub fn step(&mut self, m: Message) {
        if m.to != self.cfg.id || m.from == self.cfg.id {
            return;
        }
        // [T] 4.2.3: while a leader is heard (or we lead), a RequestVote is ignored, term and
        // all; so are pre-votes, below.
        let guarded = self.cfg.mutation != Mutation::LeaseWithoutVoteGuard
            && (self.role == Role::Leader || self.leader_age < self.cfg.election_ticks)
            && matches!(m.body, Body::Vote { .. } | Body::PreVote { .. });
        if m.term > self.term {
            match m.body {
                // [T] 9.6: a pre-vote never changes the receiver's term; a granted
                // response carries the term asked for, not a newer one.
                Body::PreVote { .. } => {}
                Body::PreVoteResp { granted: true } => {}
                Body::Vote { .. } if guarded => return,
                Body::Append { .. } | Body::Snapshot { .. } => self.become_follower(m.term, Some(m.from)),
                _ => self.become_follower(m.term, None),
            }
        } else if m.term < self.term {
            // [R] Figure 2: a stale request is refused with our term, so its sender steps
            // down; stale responses are dropped.
            let t = self.term;
            match m.body {
                Body::Append { .. } | Body::Snapshot { .. } => self.send(m.from, t, Body::AppendResp { success: false, index: 0, seq: 0 }),
                Body::PreVote { .. } => self.send(m.from, t, Body::PreVoteResp { granted: false }),
                Body::Vote { .. } => self.send(m.from, t, Body::VoteResp { granted: false }),
                _ => {}
            }
            return;
        }
        match m.body {
            Body::PreVote { last_index, last_term } => {
                // [T] 9.6: granted if the log is up to date and no leader is heard.
                let ok = m.term > self.term && !guarded && self.up_to_date(last_index, last_term);
                let t = if ok { m.term } else { self.term };
                self.send(m.from, t, Body::PreVoteResp { granted: ok });
            }
            Body::Vote { last_index, last_term } => {
                if guarded {
                    return;
                }
                // [R] Figure 2, RequestVote: one vote per term, for an up-to-date log.
                let free = self.vote.is_none() || self.vote == Some(m.from) || self.cfg.mutation == Mutation::VoteTwice;
                let ok = free && self.up_to_date(last_index, last_term);
                if ok {
                    self.vote = Some(m.from);
                    self.reset_election_timeout();
                }
                let t = self.term;
                self.send(m.from, t, Body::VoteResp { granted: ok });
            }
            Body::PreVoteResp { granted } => {
                if self.role == Role::PreCandidate && (m.term == self.term + 1 || !granted) {
                    self.votes.insert(m.from, granted);
                    if self.won() {
                        self.become_candidate();
                    }
                }
            }
            Body::VoteResp { granted } => {
                if self.role == Role::Candidate {
                    self.votes.insert(m.from, granted);
                    if self.won() {
                        self.become_leader();
                    }
                }
            }
            Body::Append { prev_index, prev_term, entries, commit, seq } => {
                self.heard_leader(m.term, m.from);
                self.on_append(m.from, prev_index, prev_term, entries, commit, seq);
            }
            Body::Snapshot { snapshot, seq } => {
                self.heard_leader(m.term, m.from);
                self.on_snapshot(m.from, snapshot, seq);
            }
            Body::AppendResp { success, index, seq } => {
                if self.role == Role::Leader && self.next.contains_key(&m.from) {
                    self.on_append_resp(m.from, success, index, seq);
                }
            }
        }
    }

    fn heard_leader(&mut self, term: u64, from: NodeId) {
        if self.role != Role::Follower {
            // [R] 5.2: a candidate that hears the leader of its term steps back.
            self.become_follower(term, Some(from));
        }
        self.leader = Some(from);
        self.leader_age = 0;
        self.election_elapsed = 0;
    }

    /// [R] 5.4.1: the candidate's log is at least as up to date as ours.
    fn up_to_date(&self, last_index: u64, last_term: u64) -> bool {
        self.cfg.mutation == Mutation::VoteIgnoresLog || last_term > self.last_term() || (last_term == self.last_term() && last_index >= self.last_index())
    }

    /// [R] Figure 2, AppendEntries receiver implementation.
    fn on_append(&mut self, from: NodeId, prev_index: u64, prev_term: u64, entries: Vec<Entry>, commit: u64, seq: u64) {
        let t = self.term;
        if prev_index < self.snapshot.meta.index {
            // The leader is behind what we compacted (all committed): ask from past our
            // commit index; nothing is claimed to match.
            let hint = self.commit + 1;
            self.send(from, t, Body::AppendResp { success: false, index: hint, seq });
            return;
        }
        // Rule 2: reply false if the log has no entry at prev_index whose term matches.
        let ours = self.term_at(prev_index);
        let skip = self.cfg.mutation == Mutation::SkipLogCheck && !entries.is_empty();
        if ours.is_none() || (!skip && ours != Some(prev_term)) {
            let hint = match ours {
                None => self.last_index() + 1,
                Some(ct) => {
                    // Back up over the whole conflicting term ([R] 5.3, the optimisation
                    // at the end of the section), never below the commit index.
                    let mut i = prev_index;
                    while i > self.commit + 1 && self.term_at(i - 1) == Some(ct) {
                        i -= 1;
                    }
                    i
                }
            };
            self.send(from, t, Body::AppendResp { success: false, index: hint, seq });
            return;
        }
        // Rules 3 and 4: drop a conflicting suffix, append what is new.
        let last_new = prev_index + entries.len() as u64;
        let mut conf_changed = false;
        for e in entries {
            conf_changed |= e.conf.is_some();
            match self.term_at(e.index) {
                Some(et) if et == e.term => {}
                Some(_) => {
                    // A truncated configuration entry gives way to the one before it
                    // ([T] 4.1), hence the refresh below.
                    let p = self.pos(e.index);
                    conf_changed |= self.log[p..].iter().any(|x| x.conf.is_some());
                    self.log.truncate(p);
                    self.mark_unstable(e.index);
                    self.log.push(e);
                }
                None => {
                    let i = e.index;
                    self.log.push(e);
                    self.mark_unstable(i);
                }
            }
        }
        if conf_changed {
            self.refresh_membership();
        }
        // Rule 5: commit = min(leaderCommit, index of last new entry).
        let bound = if self.cfg.mutation == Mutation::CommitBeyondMatch { self.last_index() } else { last_new };
        let c = commit.min(bound);
        if c > self.commit {
            self.commit = c;
        }
        self.send(from, t, Body::AppendResp { success: true, index: last_new, seq });
    }

    /// [R] Figure 13, InstallSnapshot receiver implementation (one chunk).
    fn on_snapshot(&mut self, from: NodeId, snap: Snapshot, seq: u64) {
        let t = self.term;
        let (index, term) = (snap.meta.index, snap.meta.term);
        if index <= self.commit {
            // Already have it, as committed entries or an earlier snapshot.
            self.send(from, t, Body::AppendResp { success: true, index, seq });
            return;
        }
        // Rule 6: an existing entry with the snapshot's index and term: keep what follows.
        // Rule 7: otherwise discard the whole log.
        let keep = self.term_at(index) == Some(term) || (self.cfg.mutation == Mutation::SnapshotKeepsConflictingLog && index <= self.last_index());
        if keep {
            let cut = self.pos(index) + 1;
            self.log.drain(..cut);
        } else {
            self.log.clear();
        }
        self.snapshot = snap;
        self.commit = index;
        self.applied = index;
        self.snapshot_received = true;
        self.refresh_membership();
        self.send(from, t, Body::AppendResp { success: true, index, seq });
    }

    fn on_append_resp(&mut self, from: NodeId, success: bool, index: u64, seq: u64) {
        self.active.insert(from);
        let a = self.acked_seq.entry(from).or_insert(0);
        *a = (*a).max(seq);
        if success {
            let m = self.matched.entry(from).or_insert(0);
            if index > *m {
                *m = index;
            }
            let n = self.next.entry(from).or_insert(1);
            *n = (*n).max(index + 1);
            self.maybe_commit();
            if self.role == Role::Leader && self.next.get(&from).is_some_and(|&n| n <= self.last_index()) {
                self.send_append(from);
            }
        } else if index > 0 {
            let floor = self.matched.get(&from).copied().unwrap_or(0) + 1;
            self.next.insert(from, index.max(floor).min(self.last_index() + 1));
            self.send_append(from);
        }
        if self.role == Role::Leader {
            self.check_reads();
        }
    }

    /// [R] 5.3/5.4.2: the highest index stored on a quorum of voters commits if it is of
    /// this term.
    fn maybe_commit(&mut self) {
        if self.role != Role::Leader {
            return;
        }
        let counted: Vec<NodeId> = if self.cfg.mutation == Mutation::LearnerCountsInQuorum { self.others() } else { self.other_voters() };
        let mut m: Vec<u64> = counted.iter().map(|p| self.matched.get(p).copied().unwrap_or(0)).collect();
        if self.is_voter() {
            m.push(self.last_index());
        }
        m.sort_unstable_by(|a, b| b.cmp(a));
        let Some(&n) = m.get(self.membership.quorum() - 1) else { return };
        let ours = self.term_at(n) == Some(self.term) || self.cfg.mutation == Mutation::CommitOldTerm;
        if n > self.commit && ours {
            self.commit = n;
            self.broadcast_append();
            self.check_reads();
            // [T] 4.2.2: a leader that is not in the committed configuration steps down.
            if !self.is_voter() && self.conf_index <= self.commit {
                let t = self.term;
                self.become_follower(t, None);
            }
        }
    }

    fn broadcast_append(&mut self) {
        if self.role != Role::Leader {
            return;
        }
        for p in self.others() {
            self.send_append(p);
        }
    }

    fn send_append(&mut self, to: NodeId) {
        let Some(&next) = self.next.get(&to) else { return };
        let (t, commit, seq) = (self.term, self.commit, self.seq);
        if next <= self.snapshot.meta.index {
            // The entries it needs are compacted: send the snapshot ([R] 7).
            self.next.insert(to, self.snapshot.meta.index + 1);
            let snapshot = self.snapshot.clone();
            self.send(to, t, Body::Snapshot { snapshot, seq });
            return;
        }
        let prev_index = next - 1;
        let prev_term = self.term_at(prev_index).expect("next index within the log");
        let end = (next - 1 + self.cfg.max_entries as u64).min(self.last_index());
        let entries = if next <= end { self.log[self.pos(next)..=self.pos(end)].to_vec() } else { Vec::new() };
        // Optimistic pipelining: a lost message shows up as a rejection with a hint.
        if end >= next {
            self.next.insert(to, end + 1);
        }
        self.send(to, t, Body::Append { prev_index, prev_term, entries, commit, seq });
    }
}
