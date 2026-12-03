// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Directed scenarios: message sequences driven by hand, for the cases the papers describe
//! step by step and random runs rarely reach. Every wait is on the nodes' observable state
//! (role, term, log, commit), bounded by a number of ticks.
//!
//! \[R\] Ongaro and Ousterhout, "In Search of an Understandable Consensus Algorithm", 2014.
//! \[T\] Ongaro, "Consensus: Bridging Theory and Practice", PhD thesis, Stanford, 2014.

use oliviadb_raft::lin::{self, Event, Op};
use oliviadb_raft::{ConfChange, ConfChangeError, Config, Entry, HardState, Message, Mutation, NodeId, Raft, ReadMode, Role};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Per index, the distinct entries (term, data, configuration) the nodes applied there.
type Applied = BTreeMap<u64, BTreeSet<(u64, Vec<u8>, String)>>;

struct Net {
    nodes: BTreeMap<NodeId, Raft>,
    inbox: VecDeque<Message>,
    blocked: BTreeSet<(NodeId, NodeId)>,
    /// What each node applied, in order.
    applied: BTreeMap<NodeId, Vec<Entry>>,
    kv: BTreeMap<NodeId, BTreeMap<u64, u64>>,
    reads: BTreeMap<NodeId, Vec<u64>>,
}

fn put(key: u64, value: u64) -> Vec<u8> {
    [key.to_be_bytes(), value.to_be_bytes()].concat()
}

impl Net {
    fn new(n: u64, tune: impl Fn(&mut Config)) -> Net {
        Net::with_spares(n, 0, tune)
    }

    /// `n` voters, then `spares` servers that start empty and wait to be added.
    fn with_spares(n: u64, spares: u64, tune: impl Fn(&mut Config)) -> Net {
        let mut nodes = BTreeMap::new();
        for id in 1..=n + spares {
            let peers = if id <= n { (1..=n).collect() } else { Vec::new() };
            let mut c = Config::new(id, peers);
            c.seed = 7 * id;
            tune(&mut c);
            nodes.insert(id, Raft::new(c, HardState::default(), None, Vec::new()));
        }
        Net { nodes, inbox: VecDeque::new(), blocked: BTreeSet::new(), applied: BTreeMap::new(), kv: BTreeMap::new(), reads: BTreeMap::new() }
    }

    fn node(&self, id: NodeId) -> &Raft {
        &self.nodes[&id]
    }

    /// Per index, the distinct entries (term, data, configuration) the nodes applied.
    fn applied_by_index(&self) -> Applied {
        let mut by_index = Applied::new();
        for entries in self.applied.values() {
            for e in entries {
                by_index.entry(e.index).or_default().insert((e.term, e.data.clone(), format!("{:?}", e.conf)));
            }
        }
        by_index
    }

    fn conf(&mut self, id: NodeId, cc: ConfChange) -> Result<u64, ConfChangeError> {
        let r = self.nodes.get_mut(&id).unwrap().propose_conf_change(cc);
        self.drain(id);
        r
    }

    fn drain(&mut self, id: NodeId) {
        let rd = self.nodes.get_mut(&id).unwrap().ready();
        self.inbox.extend(rd.messages);
        for e in rd.committed {
            if e.data.len() == 16 {
                let k = u64::from_be_bytes(e.data[..8].try_into().unwrap());
                let v = u64::from_be_bytes(e.data[8..].try_into().unwrap());
                self.kv.entry(id).or_default().insert(k, v);
            }
            self.applied.entry(id).or_default().push(e);
        }
        for r in rd.reads {
            self.reads.entry(id).or_default().push(r.ctx);
        }
    }

    fn cut(&mut self, a: NodeId, b: NodeId) {
        self.blocked.insert((a, b));
        self.blocked.insert((b, a));
    }

    fn isolate(&mut self, a: NodeId) {
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for b in ids {
            if b != a {
                self.cut(a, b);
            }
        }
        self.inbox.retain(|m| m.from != a && m.to != a);
    }

    fn join(&mut self, a: NodeId) {
        self.blocked.retain(|&(x, y)| x != a && y != a);
    }

    /// Delivers messages until none is left or `stop` holds; blocked ones are lost.
    fn deliver_until(&mut self, mut stop: impl FnMut(&Net) -> bool) -> bool {
        while let Some(m) = self.inbox.pop_front() {
            if self.blocked.contains(&(m.from, m.to)) {
                continue;
            }
            let to = m.to;
            self.nodes.get_mut(&to).unwrap().step(m);
            self.drain(to);
            if stop(self) {
                return true;
            }
        }
        false
    }

    fn deliver(&mut self) {
        self.deliver_until(|_| false);
    }

    /// One tick on every node, then delivery.
    fn tick(&mut self) {
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in ids {
            self.nodes.get_mut(&id).unwrap().tick();
            self.drain(id);
        }
        self.deliver();
    }

    /// Lets an election timeout pass with every message lost, so no voter still hears a
    /// leader (\[T\] 4.2.3), then makes `id` campaign; again if a voter's higher term
    /// turned it back (it has then adopted that term).
    fn elect(&mut self, id: NodeId) {
        let e = 10;
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for _attempt in 0..3 {
            for _ in 0..2 * e {
                for &n in &ids {
                    self.nodes.get_mut(&n).unwrap().tick();
                    self.drain(n);
                }
                self.inbox.clear();
            }
            self.nodes.get_mut(&id).unwrap().campaign();
            self.drain(id);
            if self.deliver_until(|net| net.node(id).role() == Role::Leader) {
                return;
            }
        }
        panic!("node {id} did not win: {:?}", self.nodes.values().map(|r| (r.id(), r.role(), r.term())).collect::<Vec<_>>());
    }

    fn propose(&mut self, id: NodeId, data: Vec<u8>) -> u64 {
        let i = self.nodes.get_mut(&id).unwrap().propose(data).expect("leader");
        self.drain(id);
        i
    }
}

/// \[T\] 6.4.1 and 4.2.3: a leader's lease is safe only because a follower that hears the
/// leader ignores RequestVote. Here node 3 is cut off from leader 1 but still reaches
/// node 2, which hears 1. Node 2's replies to 1 are then delayed. With the rule, 3 cannot
/// win while 1 is heard; without it, 3 wins, commits a write, and 1, whose lease from
/// node 2's last acknowledgement has not run out, serves the old value.
fn lease_scenario(mutation: Mutation) -> lin::Outcome {
    let mut net = Net::new(3, |c| {
        c.read_mode = ReadMode::Lease;
        c.mutation = mutation;
    });
    net.elect(1);
    net.deliver();
    let mut history = Vec::new();
    // t=1..2: x := 1 through leader 1.
    let i = net.propose(1, put(0, 1));
    net.deliver();
    assert!(net.node(1).commit() >= i);
    history.push(Event { client: 1, call: 1, ret: Some(2), op: Op::Put { key: 0, value: 1 } });
    for _ in 0..4 {
        net.tick();
    }
    net.cut(1, 3);
    let mut writer = 1;
    for _ in 0..30 {
        net.tick();
        if net.node(3).role() == Role::Leader {
            writer = 3;
            break;
        }
    }
    if writer == 3 {
        // Node 2's replies to node 1 are late from here on.
        net.blocked.insert((2, 1));
    }
    assert_eq!(net.node(1).role(), Role::Leader, "node 1 still believes it leads");
    // t=3..4: x := 2 through whichever node leads the highest term.
    let i = net.propose(writer, put(0, 2));
    net.deliver();
    assert!(net.node(writer).commit() >= i, "the write committed");
    assert_eq!(net.kv[&writer][&0], 2);
    history.push(Event { client: 2, call: 3, ret: Some(4), op: Op::Put { key: 0, value: 2 } });
    // t=5..6: read x at node 1.
    net.nodes.get_mut(&1).unwrap().read(99);
    net.drain(1);
    net.deliver();
    let served = net.reads.get(&1).is_some_and(|r| r.contains(&99));
    assert!(served, "the read was answered");
    let v = net.kv.get(&1).and_then(|kv| kv.get(&0)).copied();
    history.push(Event { client: 3, call: 5, ret: Some(6), op: Op::Get { key: 0, value: v } });
    lin::check(&history, 1 << 20)
}

#[test]
fn lease_holds_because_heard_followers_ignore_votes() {
    assert_eq!(lease_scenario(Mutation::None), lin::Outcome::Linearizable);
}

#[test]
fn mutation_lease_without_vote_guard_gives_a_stale_read() {
    assert!(matches!(lease_scenario(Mutation::LeaseWithoutVoteGuard), lin::Outcome::Violation { key: 0, .. }));
}

/// \[R\] 5.4.2 and Figure 8, with five servers: S1 leads, stores an entry at index 2 on S2
/// only; S5 leads the next term, writes its own index 2 locally; S1 leads again, copies
/// its index 2 to S3 (a majority now holds it) and is cut off before its new term's entry
/// spreads. If S1 counted replicas of that older entry it would commit and apply it; S5 then
/// wins (its last term is higher) and overwrites index 2 everywhere. Returns, per index,
/// the distinct entries the nodes applied there.
fn figure8(mutation: Mutation) -> Applied {
    let mut net = Net::new(5, |c| {
        c.mutation = mutation;
        c.max_entries = 1;
    });
    // (a) S1 leads; its no-op (index 1) reaches everyone; index 2 reaches S2 only.
    net.elect(1);
    net.deliver();
    assert!(net.nodes.values().all(|r| r.commit() == 1));
    for p in [3, 4, 5] {
        net.cut(1, p);
    }
    net.propose(1, put(0, 1));
    net.deliver_until(|n| n.node(2).last_index() == 2);
    // (b) S1 is down; S5 leads with S3 and S4; its no-op at index 2 stays on S5.
    net.isolate(1);
    net.cut(5, 2);
    net.elect(5);
    let t5 = net.node(5).term();
    assert_eq!(net.node(5).log()[1].term, t5);
    net.isolate(5);
    // (c) S1 back, leads with S2 and S3; its index 2 reaches S3, its new no-op does not.
    net.join(1);
    net.cut(1, 4);
    net.elect(1);
    net.deliver_until(|n| n.node(3).last_index() == 2);
    // S3's acknowledgement of index 2 reaches S1; nothing of S1's reaches anyone after.
    for p in [2, 3, 4, 5] {
        net.blocked.insert((1, p));
    }
    net.deliver();
    net.isolate(1);
    // (d) S5 back; S2, S3, S4 vote for it (its last term is the highest) and it commits.
    net.join(5);
    net.isolate(1);
    net.elect(5);
    net.deliver();
    for _ in 0..10 {
        net.tick();
    }
    assert!(net.node(5).commit() >= 3, "S5 committed its term");
    net.applied_by_index()
}

#[test]
fn figure8_an_old_term_entry_is_not_committed_by_counting() {
    let applied = figure8(Mutation::None);
    assert!(applied.values().all(|v| v.len() == 1), "State Machine Safety: {applied:?}");
}

#[test]
fn mutation_commit_old_term_breaks_state_machine_safety() {
    let applied = figure8(Mutation::CommitOldTerm);
    assert!(applied[&2].len() == 2, "two different entries applied at index 2: {applied:?}");
}

/// \[T\] 9.6: a node cut off for long keeps timing out. Without pre-vote its term grows and,
/// back on the network, it deposes a healthy leader; with pre-vote its term stays and the
/// leader keeps leading.
fn rejoin(pre_vote: bool) -> (u64, u64, bool) {
    let mut net = Net::new(3, |c| {
        c.pre_vote = pre_vote;
    });
    net.elect(1);
    net.deliver();
    let term = net.node(1).term();
    net.isolate(3);
    for _ in 0..100 {
        net.tick();
    }
    let isolated_term = net.node(3).term();
    net.join(3);
    for _ in 0..30 {
        net.tick();
    }
    (term, isolated_term, net.node(1).role() == Role::Leader && net.node(1).term() == term)
}

#[test]
fn pre_vote_keeps_a_rejoining_node_from_deposing_the_leader() {
    let (term, isolated, kept) = rejoin(true);
    assert_eq!(isolated, term, "pre-vote: the isolated node's term did not move");
    assert!(kept, "the leader kept leading");
    let (term, isolated, kept) = rejoin(false);
    assert!(isolated > term + 3, "without pre-vote the term grows while cut off");
    assert!(!kept, "and the rejoining node's term deposes the leader");
}

/// \[T\] 6.2: a leader that cannot reach a quorum steps down within about an election
/// timeout (here at most two: the check runs once per timeout); without the check it
/// stays leader.
#[test]
fn check_quorum_steps_down_an_isolated_leader() {
    for check in [true, false] {
        let mut net = Net::new(3, |c| c.check_quorum = check);
        net.elect(1);
        net.deliver();
        net.isolate(1);
        let mut ticks = 0;
        while net.node(1).role() == Role::Leader && ticks < 50 {
            net.tick();
            ticks += 1;
        }
        if check {
            assert!(ticks <= 20, "stepped down after {ticks} ticks");
        } else {
            assert_eq!(net.node(1).role(), Role::Leader);
        }
    }
}

/// \[T\] 6.4: a read waits until the leader has committed an entry of its term, and for
/// a round of heartbeats acknowledged by a quorum; a leader that cannot get one fails it
/// when it steps down.
#[test]
fn read_index_waits_for_a_quorum_round() {
    let mut net = Net::new(3, |_| {});
    net.elect(1);
    net.deliver();
    net.nodes.get_mut(&1).unwrap().read(1);
    net.drain(1);
    assert!(!net.reads.contains_key(&1), "not before the round");
    net.deliver();
    assert_eq!(net.reads[&1], vec![1]);
    // Cut off: the round never completes, and the read fails when the leader steps down.
    net.isolate(1);
    net.nodes.get_mut(&1).unwrap().read(2);
    let rd = net.nodes.get_mut(&1).unwrap().ready();
    assert!(rd.reads.is_empty());
    net.inbox.extend(rd.messages);
    let mut failed = Vec::new();
    for _ in 0..30 {
        net.nodes.get_mut(&1).unwrap().tick();
        failed.extend(net.nodes.get_mut(&1).unwrap().ready().failed_reads);
    }
    assert_eq!(failed, vec![2]);
}

/// \[R\] 5.4.1: a vote goes only to a candidate whose log is at least as up to date.
#[test]
fn election_restriction() {
    let mut net = Net::new(3, |_| {});
    net.elect(1);
    net.deliver();
    net.cut(1, 3);
    net.propose(1, put(0, 1));
    net.deliver();
    assert_eq!(net.node(2).last_index(), 2);
    assert_eq!(net.node(3).last_index(), 1);
    net.isolate(1);
    // Node 3 (shorter log) cannot win against node 2's vote; node 2 can.
    let e = 10;
    for _ in 0..2 * e {
        for n in [2, 3] {
            net.nodes.get_mut(&n).unwrap().tick();
            net.drain(n);
        }
        net.inbox.clear();
    }
    net.nodes.get_mut(&3).unwrap().campaign();
    net.drain(3);
    net.deliver();
    assert_ne!(net.node(3).role(), Role::Leader);
    net.elect(2);
}

/// \[D\] (Ongaro, raft-dev, July 2015): with single-server changes, a leader must not append
/// a configuration before an entry of its own term has committed. Four voters S1-S4 and a
/// spare S5. S1 leads term 1 and adds S5; the entry reaches S5 only. S2 leads the next term
/// with S3 and S4, and at once removes S1; in {S2, S3, S4} that commits with S3 alone.
/// S1, back, leads a third term with S4 and S5 under its own {S1..S5} and overwrites
/// what S2 committed. With the rule, S2 cannot change the configuration until its no-op
/// commits, which needs S4 or S1, and then S1 cannot win. Returns what was applied per
/// index and whether S2's change was accepted.
fn conf_before_term_commit(mutation: Mutation) -> (Applied, bool) {
    let mut net = Net::with_spares(4, 1, |c| c.mutation = mutation);
    net.elect(1);
    net.deliver();
    for p in [2, 3, 4] {
        net.cut(1, p);
    }
    net.conf(1, ConfChange::AddVoter(5)).expect("S1 adds S5");
    net.deliver();
    assert_eq!(net.node(5).membership().voters.len(), 5, "S5 has the new configuration");
    net.isolate(1);
    net.isolate(5);
    net.elect(2);
    net.cut(2, 4);
    let accepted = net.conf(2, ConfChange::Remove(1)).is_ok();
    net.deliver();
    net.isolate(2);
    net.join(1);
    net.join(5);
    net.isolate(2);
    net.elect(1);
    net.deliver();
    for _ in 0..10 {
        net.tick();
    }
    (net.applied_by_index(), accepted)
}

#[test]
fn conf_change_waits_for_an_entry_of_the_leaders_term() {
    let (applied, accepted) = conf_before_term_commit(Mutation::None);
    assert!(!accepted, "refused: no entry of S2's term committed");
    assert!(applied.values().all(|v| v.len() == 1), "State Machine Safety: {applied:?}");
}

#[test]
fn mutation_conf_change_before_term_commit_breaks_state_machine_safety() {
    let (applied, accepted) = conf_before_term_commit(Mutation::ConfChangeBeforeTermCommit);
    assert!(accepted);
    assert!(applied.values().any(|v| v.len() == 2), "two different entries applied at one index: {applied:?}");
}

/// \[T\] 4.1: one change at a time. Voters {S1, S2, S3}, spares S4 and S5. S1, cut off from
/// S2 and S3, adds S4 and, before that commits, S5: {S1..S5} commits with S1, S4, S5 while
/// S2 and S3, still under {S1, S2, S3}, elect S2 and commit with each other. Two disjoint
/// majorities, two histories.
fn concurrent_changes(mutation: Mutation) -> (Applied, Result<u64, ConfChangeError>) {
    let mut net = Net::with_spares(3, 2, |c| c.mutation = mutation);
    net.elect(1);
    net.deliver();
    net.cut(1, 2);
    net.cut(1, 3);
    net.conf(1, ConfChange::AddVoter(4)).expect("first change");
    let second = net.conf(1, ConfChange::AddVoter(5));
    net.deliver();
    for _ in 0..4 {
        net.tick();
    }
    net.isolate(1);
    net.isolate(4);
    net.isolate(5);
    net.elect(2);
    net.deliver();
    for _ in 0..4 {
        net.tick();
    }
    (net.applied_by_index(), second)
}

#[test]
fn one_conf_change_at_a_time() {
    let (applied, second) = concurrent_changes(Mutation::None);
    assert_eq!(second, Err(ConfChangeError::Pending));
    assert!(applied.values().all(|v| v.len() == 1), "State Machine Safety: {applied:?}");
}

#[test]
fn mutation_concurrent_conf_changes_breaks_state_machine_safety() {
    let (applied, second) = concurrent_changes(Mutation::ConcurrentConfChanges);
    assert!(second.is_ok());
    assert!(applied.values().any(|v| v.len() == 2), "two different entries applied at one index: {applied:?}");
}

/// \[T\] 4.2.1: a learner receives the log but neither counts towards a commit nor
/// campaigns.
#[test]
fn a_learner_neither_commits_nor_campaigns() {
    let mut net = Net::with_spares(3, 1, |_| {});
    net.elect(1);
    net.deliver();
    let i = net.conf(1, ConfChange::AddLearner(4)).unwrap();
    net.deliver();
    assert!(net.node(1).commit() >= i && net.node(4).membership().learners.contains(&4));
    net.cut(1, 2);
    net.cut(1, 3);
    let j = net.propose(1, put(0, 1));
    net.deliver();
    assert_eq!(net.node(4).last_index(), j, "the learner stores the entry");
    assert!(net.node(1).commit() < j, "a leader and a learner are no quorum");
    net.isolate(4);
    for _ in 0..100 {
        net.nodes.get_mut(&4).unwrap().tick();
        net.drain(4);
    }
    assert_eq!(net.node(4).role(), Role::Follower);
    assert!(net.inbox.iter().all(|m| m.from != 4), "it asked nobody for a vote");
    // Promoted, it is a voter: with S2 cut off, S1, S3 and S4 commit the next entry.
    net.join(4);
    net.join(3);
    net.cut(1, 2);
    let k = net.conf(1, ConfChange::AddVoter(4)).unwrap();
    net.deliver();
    assert!(net.node(1).commit() >= k && net.node(4).membership().voters.contains(&4));
}

/// \[T\] 4.2.2: a leader removed from the configuration keeps leading until the change
/// commits, without counting itself, then steps down; the others elect a leader.
#[test]
fn a_removed_leader_steps_down() {
    let mut net = Net::new(4, |_| {});
    net.elect(1);
    net.deliver();
    let i = net.conf(1, ConfChange::Remove(1)).unwrap();
    net.deliver();
    assert!(net.node(2).commit() >= i);
    assert_eq!(net.node(1).role(), Role::Follower);
    let mut ticks = 0;
    while ![2, 3, 4].iter().any(|&n| net.node(n).role() == Role::Leader) {
        net.tick();
        ticks += 1;
        assert!(ticks < 100, "no new leader");
    }
    assert_ne!(net.node(1).role(), Role::Leader);
    assert_eq!(net.node(2).membership().voters.len(), 3);
}

/// \[R\] 7, Figure 13: a follower behind the leader's snapshot gets the snapshot, then the
/// entries after it.
#[test]
fn a_lagging_follower_catches_up_from_a_snapshot() {
    let mut net = Net::new(3, |_| {});
    net.elect(1);
    net.deliver();
    net.isolate(3);
    for v in 0..20 {
        net.propose(1, put(v, v));
        net.deliver();
    }
    let applied = net.node(1).commit();
    let meta = net.nodes.get_mut(&1).unwrap().compact(applied, b"state".to_vec()).unwrap();
    assert_eq!(net.node(1).first_index(), applied + 1);
    net.propose(1, put(99, 99));
    net.join(3);
    for _ in 0..6 {
        net.tick();
    }
    assert_eq!(net.node(3).snapshot().meta, meta);
    assert_eq!(net.node(3).snapshot().data, b"state");
    assert_eq!(net.node(3).commit(), net.node(1).commit());
    assert_eq!(net.applied[&3].last().unwrap().data, put(99, 99), "and applies what follows");
    // Compacting again where nothing new was applied is refused.
    assert!(net.nodes.get_mut(&1).unwrap().compact(applied, Vec::new()).is_err());
}
