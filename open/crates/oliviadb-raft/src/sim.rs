// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The deterministic simulator of one Raft group.
//!
//! A seed fixes everything: message delays (so their order), losses and duplicates,
//! partitions, crashes (with the stored log and hard state kept, everything else lost),
//! disk faults (a crash part way through persisting a `Ready`: the hard state and a prefix
//! of its entries reach the disk, nothing is sent or applied) and the clients' operations
//! on a key-value machine. Every step is checked against the safety properties of \[R\]
//! Figure 3 (D. Ongaro and J. Ousterhout, "In Search of an Understandable Consensus
//! Algorithm", 2014; Ongaro's thesis, 2014, section 3.6):
//!
//! * Election Safety: at most one leader in a term;
//! * Log Matching: logs holding an entry of the same index and term are identical up to
//!   it (checked on what each node persisted, through a hash of each prefix);
//! * Leader Completeness: an entry a leader committed is in the log of every leader of a
//!   higher term (checked when a node becomes leader);
//! * State Machine Safety: no two nodes apply different entries at one index;
//!
//! then, after the faults end, liveness (a leader, every node applied the same index, the
//! clients' last operations answered) within a bounded time, and the clients' history is
//! checked for linearizability ([`crate::lin`]). A failing seed replays exactly:
//! `oliviadb-raft-sim --seed N`.

use crate::lin::{self, Event, Op};
use crate::rng::Rng;
use crate::{Body, ConfChange, Config, Entry, HardState, Membership, Message, Mutation, NodeId, ProposeError, Raft, ReadMode, Role, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

/// Simulated time units per tick.
const TICK: u64 = 10;

#[derive(Debug, Clone, Copy)]
pub struct SimConfig {
    pub nodes: usize,
    pub clients: usize,
    pub keys: u64,
    /// Ticks with faults before the network heals.
    pub ticks: u64,
    pub faults: bool,
    pub pre_vote: bool,
    pub check_quorum: bool,
    pub read_mode: ReadMode,
    pub mutation: Mutation,
    /// Print the run's events on stderr (`oliviadb-raft-sim --trace`).
    pub trace: bool,
    /// Membership changes during the faults (\[T\] 4.1): servers added as learners or
    /// voters, learners promoted, members removed; two spare servers can join.
    pub membership: bool,
    /// Snapshots and log compaction (\[R\] 7): each node compacts its log as it applies,
    /// and followers that fall behind are sent snapshots.
    pub compaction: bool,
}

impl Default for SimConfig {
    fn default() -> SimConfig {
        SimConfig {
            nodes: 3,
            clients: 4,
            keys: 3,
            ticks: 1500,
            faults: true,
            pre_vote: true,
            check_quorum: true,
            read_mode: ReadMode::Safe,
            mutation: Mutation::None,
            trace: false,
            membership: true,
            compaction: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    ElectionSafety,
    LogMatching,
    LeaderCompleteness,
    StateMachineSafety,
    Linearizability,
    Liveness,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub seed: u64,
    pub property: Property,
    pub detail: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "seed {}: {:?}: {}", self.seed, self.property, self.detail)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Report {
    pub elections: u64,
    pub max_term: u64,
    pub applied: u64,
    pub writes_ok: u64,
    pub writes_unknown: u64,
    pub reads_ok: u64,
    pub crashes: u64,
    pub disk_faults: u64,
    pub partitions: u64,
    pub messages: u64,
    pub dropped: u64,
    pub conf_changes: u64,
    pub compactions: u64,
    pub snapshots_installed: u64,
    /// Fingerprint of the whole run; equal seeds give equal fingerprints.
    pub trace: u64,
}

#[derive(Debug, Clone)]
enum Req {
    Put { key: u64, value: u64 },
    Get { key: u64 },
}

#[derive(Debug, Clone)]
enum Resp {
    Put,
    Get(Option<u64>),
    Redirect(Option<NodeId>),
}

#[derive(Debug, Clone)]
enum Ev {
    Tick,
    Deliver(Message),
    Request { client: usize, op: u64, node: NodeId, req: Req },
    Response { client: usize, op: u64, resp: Resp },
    Restart(NodeId),
    Heal,
}

struct Node {
    /// Added to the group at some point (the spare servers start absent).
    started: bool,
    raft: Option<Raft>,
    restarts: u64,
    disk_hs: HardState,
    disk_snap: Option<Snapshot>,
    /// Prefix hash of the log up to the stored snapshot's index.
    snap_prefix: u64,
    /// The stored entries after the snapshot.
    disk_log: Vec<Entry>,
    /// `prefix[i]`: hash of the log up to `disk_log[i]`.
    prefix: Vec<u64>,
    kv: BTreeMap<u64, u64>,
    applied: u64,
    /// Hash chain of every entry applied, in order (carried in snapshots).
    chain: u64,
    writes: BTreeMap<u64, (u64, usize, u64)>,
    reads: Vec<(u64, u64)>,
    was_leader_in: Option<u64>,
}

/// Fault rates of a seed (per message, per persisted `Ready`, per tick).
#[derive(Debug, Default, Clone, Copy)]
struct Profile {
    drop: f64,
    duplicate: f64,
    long_delay: f64,
    torn: f64,
    crash: f64,
    partition: f64,
    /// Share of puts among client operations.
    writes: f64,
    /// Ticks a client waits for an answer before it gives up and tries another node.
    patience: u64,
    /// Membership changes per tick.
    conf: f64,
    /// Entries applied between two compactions of a node.
    compact_every: u64,
}

impl Profile {
    /// Each seed gets its own intensity, from calm to a storm: some bugs need many faults,
    /// others need the quiet between them.
    fn draw(rng: &mut Rng) -> Profile {
        let pick = |rng: &mut Rng, opts: &[f64]| opts[rng.below(opts.len() as u64) as usize];
        Profile {
            drop: pick(rng, &[0.0, 0.01, 0.05, 0.2]),
            duplicate: pick(rng, &[0.0, 0.02, 0.1]),
            long_delay: pick(rng, &[0.0, 0.05, 0.2]),
            torn: pick(rng, &[0.0, 0.003, 0.02]),
            crash: pick(rng, &[0.001, 0.004, 0.02]),
            partition: pick(rng, &[0.0, 0.01, 0.03]),
            writes: pick(rng, &[0.1, 0.5, 0.9]),
            patience: pick(rng, &[3.0, 8.0, 30.0]) as u64,
            conf: pick(rng, &[0.0, 0.005, 0.02]),
            compact_every: pick(rng, &[5.0, 20.0, 100.0]) as u64,
        }
    }
}

struct Client {
    target: NodeId,
    /// (op id, history index, deadline)
    busy: Option<(u64, usize, u64)>,
    next_at: u64,
}

struct ReadCtx {
    client: usize,
    op: u64,
    key: u64,
}

struct Sim {
    seed: u64,
    cfg: SimConfig,
    rng: Rng,
    now: u64,
    seq: u64,
    queue: BTreeMap<(u64, u64), Ev>,
    nodes: BTreeMap<NodeId, Node>,
    clients: Vec<Client>,
    history: Vec<Option<Event>>,
    read_ctx: BTreeMap<u64, ReadCtx>,
    next_ctx: u64,
    next_value: u64,
    next_op: u64,
    /// Blocked links (from, to); empty: the network is whole.
    blocked: BTreeSet<(NodeId, NodeId)>,
    faults: bool,
    profile: Profile,
    /// No new client operations (the end of the run).
    quiesce: bool,
    leaders: BTreeMap<u64, NodeId>,
    /// (index, term) -> prefix hash, over every node's persisted log.
    prefixes: BTreeMap<(u64, u64), u64>,
    /// index -> (term, entry hash) of every entry any node applied.
    applied: BTreeMap<u64, (u64, u64)>,
    /// index -> hash chain of the entries applied up to it (any node, any snapshot).
    chains: BTreeMap<u64, u64>,
    /// Server ids: the initial voters, then the spares.
    pool: u64,
    /// index -> (entry term, data hash, term of the leader that committed it), for the
    /// entries leaders committed (applied while leader).
    committed: BTreeMap<u64, (u64, u64, u64)>,
    report: Report,
}

fn mix(h: u64, x: u64) -> u64 {
    let mut z = (h ^ x).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn data_hash(d: &[u8]) -> u64 {
    d.iter().fold(mix(0, d.len() as u64), |h, b| mix(h, *b as u64))
}

/// Hash of an entry's contents (data and configuration).
fn entry_hash(e: &Entry) -> u64 {
    let mut h = data_hash(&e.data);
    if let Some(m) = &e.conf {
        h = mix(h, 0xC0F);
        for v in &m.voters {
            h = mix(h, *v);
        }
        h = mix(h, 0x1EA);
        for l in &m.learners {
            h = mix(h, *l);
        }
    }
    h
}

/// The simulator's snapshot of a node's state machine: the hash chain, then the pairs.
fn snap_data(chain: u64, kv: &BTreeMap<u64, u64>) -> Vec<u8> {
    let mut v = chain.to_be_bytes().to_vec();
    for (k, x) in kv {
        v.extend_from_slice(&k.to_be_bytes());
        v.extend_from_slice(&x.to_be_bytes());
    }
    v
}

fn snap_state(d: &[u8]) -> (u64, BTreeMap<u64, u64>) {
    let w = |i: usize| u64::from_be_bytes(d[i * 8..i * 8 + 8].try_into().unwrap());
    if d.is_empty() {
        return (0, BTreeMap::new());
    }
    let kv = (0..(d.len() / 8 - 1) / 2).map(|i| (w(1 + 2 * i), w(2 + 2 * i))).collect();
    (w(0), kv)
}

fn encode(client: usize, op: u64, key: u64, value: u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(32);
    for x in [client as u64, op, key, value] {
        v.extend_from_slice(&x.to_be_bytes());
    }
    v
}

fn decode(d: &[u8]) -> Option<(usize, u64, u64, u64)> {
    if d.len() != 32 {
        return None;
    }
    let w = |i: usize| u64::from_be_bytes(d[i * 8..i * 8 + 8].try_into().unwrap());
    Some((w(0) as usize, w(1), w(2), w(3)))
}

type Check = Result<(), (Property, String)>;

impl Sim {
    fn raft_config(&self, id: NodeId, restarts: u64) -> Config {
        // The initial voters start as a group; a spare starts empty and waits to be added.
        let peers = if id <= self.cfg.nodes as u64 { (1..=self.cfg.nodes as u64).collect() } else { Vec::new() };
        let mut c = Config::new(id, peers);
        c.pre_vote = self.cfg.pre_vote;
        c.check_quorum = self.cfg.check_quorum;
        c.read_mode = self.cfg.read_mode;
        c.mutation = self.cfg.mutation;
        // Small batches split a catch-up, so a follower can hold an old term's entries
        // without the new leader's no-op ([R] Figure 8).
        c.max_entries = 1 + (mix(self.seed, 7) % 8) as usize;
        c.seed = mix(self.seed, id * 1000 + restarts);
        c
    }

    fn at(&mut self, delay: u64, ev: Ev) {
        self.seq += 1;
        let t = self.now + delay;
        self.report.trace = mix(self.report.trace, t ^ (self.seq << 20));
        self.queue.insert((t, self.seq), ev);
    }

    fn connected(&self, a: NodeId, b: NodeId) -> bool {
        !self.blocked.contains(&(a, b))
    }

    fn up(&self, id: NodeId) -> bool {
        self.nodes.get(&id).is_some_and(|n| n.raft.is_some())
    }

    fn send(&mut self, m: Message) {
        self.report.messages += 1;
        if self.faults && self.rng.chance(self.profile.drop) {
            self.report.dropped += 1;
            return;
        }
        let copies = if self.faults && self.rng.chance(self.profile.duplicate) { 2 } else { 1 };
        for _ in 0..copies {
            // Mostly short delays, sometimes a long one: messages overtake each other.
            let d = if self.faults && self.rng.chance(self.profile.long_delay) { 1 + self.rng.below(6 * TICK) } else { 1 + self.rng.below(TICK) };
            self.at(d, Ev::Deliver(m.clone()));
        }
    }

    fn respond(&mut self, client: usize, op: u64, resp: Resp) {
        let d = 1 + self.rng.below(TICK);
        self.at(d, Ev::Response { client, op, resp });
    }

    /// Takes the node's `Ready` and carries it out, checking the properties.
    fn process(&mut self, id: NodeId) -> Check {
        let Some(raft) = self.nodes.get_mut(&id).unwrap().raft.as_mut() else { return Ok(()) };
        let rd = raft.ready();
        let (role, term) = (raft.role(), raft.term());
        // Disk fault: crash part way through persisting.
        let torn = self.faults && rd.snapshot.is_none() && !rd.entries.is_empty() && self.rng.chance(self.profile.torn);
        if let Some(hs) = rd.hard_state {
            self.nodes.get_mut(&id).unwrap().disk_hs = hs;
        }
        if let Some(snap) = &rd.snapshot {
            self.install(id, snap, &rd.entries)?;
        } else if !rd.entries.is_empty() {
            let keep = if torn { self.rng.below(rd.entries.len() as u64) as usize } else { rd.entries.len() };
            self.persist(id, &rd.entries[..keep])?;
        }
        if self.cfg.trace && !rd.entries.is_empty() {
            let es: Vec<(u64, u64)> = rd.entries.iter().map(|e| (e.index, e.term)).collect();
            eprintln!("{} persist {id} hs {:?} entries {:?} torn {torn}", self.now, rd.hard_state, es);
        } else if self.cfg.trace && rd.hard_state.is_some() {
            eprintln!("{} persist {id} hs {:?}", self.now, rd.hard_state);
        }
        if torn {
            self.report.disk_faults += 1;
            self.crash(id);
            return Ok(());
        }
        for m in rd.messages {
            if self.cfg.trace && matches!(m.body, Body::Vote { .. } | Body::VoteResp { granted: true } | Body::AppendResp { .. }) {
                eprintln!("{} send {:?}", self.now, m);
            }
            self.send(m);
        }
        // Election Safety ([R] Figure 3).
        if role == Role::Leader {
            match self.leaders.get(&term) {
                Some(&l) if l != id => {
                    return Err((Property::ElectionSafety, format!("nodes {l} and {id} both leaders in term {term}")));
                }
                Some(_) => {}
                None => {
                    self.leaders.insert(term, id);
                    self.report.elections += 1;
                    self.report.max_term = self.report.max_term.max(term);
                }
            }
            if self.nodes[&id].was_leader_in != Some(term) {
                if self.cfg.trace {
                    let log: Vec<(u64, u64)> = self.nodes[&id].raft.as_ref().unwrap().log().iter().map(|e| (e.index, e.term)).collect();
                    eprintln!("{} LEADER {id} term {term} log {:?}", self.now, &log[log.len().saturating_sub(8)..]);
                }
                self.nodes.get_mut(&id).unwrap().was_leader_in = Some(term);
                self.check_leader_completeness(id)?;
            }
        }
        for e in rd.committed {
            self.apply(id, &e, (role == Role::Leader).then_some(term))?;
        }
        let node = self.nodes.get_mut(&id).unwrap();
        for r in rd.reads {
            node.reads.push((r.ctx, r.index));
        }
        let applied = node.applied;
        let ready: Vec<u64> = node.reads.iter().filter(|(_, i)| *i <= applied).map(|(c, _)| *c).collect();
        node.reads.retain(|(_, i)| *i > applied);
        for ctx in ready {
            if let Some(rc) = self.read_ctx.remove(&ctx) {
                let v = self.nodes[&id].kv.get(&rc.key).copied();
                self.respond(rc.client, rc.op, Resp::Get(v));
            }
        }
        let hint = self.nodes[&id].raft.as_ref().and_then(|r| r.leader());
        for ctx in rd.failed_reads {
            if let Some(rc) = self.read_ctx.remove(&ctx) {
                self.respond(rc.client, rc.op, Resp::Redirect(hint));
            }
        }
        self.maybe_compact(id)
    }

    /// Log Matching ([R] Figure 3), on persisted logs: an (index, term) pair names one
    /// prefix, whichever node holds it.
    fn persist(&mut self, id: NodeId, entries: &[Entry]) -> Check {
        let Some(first) = entries.first() else { return Ok(()) };
        let node = self.nodes.get_mut(&id).unwrap();
        let off = node.disk_snap.as_ref().map_or(0, |s| s.meta.index);
        if first.index <= off || first.index - off - 1 > node.disk_log.len() as u64 {
            return Err((
                Property::LogMatching,
                format!("node {id} persists index {} outside its log ({off}, {})", first.index, off + node.disk_log.len() as u64),
            ));
        }
        let from = (first.index - off - 1) as usize;
        node.disk_log.truncate(from);
        node.prefix.truncate(from);
        for e in entries {
            let h = mix(node.prefix.last().copied().unwrap_or(node.snap_prefix), mix(mix(e.term, e.index), entry_hash(e)));
            node.disk_log.push(e.clone());
            node.prefix.push(h);
            match self.prefixes.get(&(e.index, e.term)) {
                Some(&other) if other != h => {
                    return Err((
                        Property::LogMatching,
                        format!("node {id}: entry at index {} term {} follows a prefix another node holds differently", e.index, e.term),
                    ));
                }
                Some(_) => {}
                None => {
                    self.prefixes.insert((e.index, e.term), h);
                }
            }
        }
        Ok(())
    }

    /// A snapshot from the leader ([R] Figure 13): stored, the log replaced by what Raft
    /// kept after it, the state machine restored. State Machine Safety: its hash chain is
    /// the one every node applied up to its index. Log Matching: the kept entries follow
    /// the snapshot's prefix.
    fn install(&mut self, id: NodeId, snap: &Snapshot, entries: &[Entry]) -> Check {
        let (index, term) = (snap.meta.index, snap.meta.term);
        let (chain, kv) = snap_state(&snap.data);
        self.check_chain(id, index, chain)?;
        let base = self.prefixes.get(&(index, term)).copied().unwrap_or(0);
        let node = self.nodes.get_mut(&id).unwrap();
        node.disk_snap = Some(snap.clone());
        node.snap_prefix = base;
        node.disk_log.clear();
        node.prefix.clear();
        node.kv = kv;
        node.chain = chain;
        node.applied = index;
        node.writes.retain(|&i, _| i > index);
        self.report.snapshots_installed += 1;
        if let Some(first) = entries.first()
            && first.index != index + 1
        {
            return Err((Property::LogMatching, format!("node {id} keeps entries from {} after a snapshot at {index}", first.index)));
        }
        self.persist(id, entries)
    }

    fn check_chain(&mut self, id: NodeId, index: u64, chain: u64) -> Check {
        if index == 0 {
            return Ok(());
        }
        match self.chains.get(&index) {
            Some(&c) if c != chain => {
                Err((Property::StateMachineSafety, format!("node {id} holds a state at index {index} that differs from what was applied there")))
            }
            Some(_) => Ok(()),
            None => {
                self.chains.insert(index, chain);
                Ok(())
            }
        }
    }

    /// Compacts a node's log once it applied `compact_every` entries past its snapshot.
    fn maybe_compact(&mut self, id: NodeId) -> Check {
        if !self.cfg.compaction {
            return Ok(());
        }
        let every = self.profile.compact_every;
        let node = self.nodes.get_mut(&id).unwrap();
        let Some(raft) = node.raft.as_mut() else { return Ok(()) };
        let off = raft.snapshot().meta.index;
        if node.applied < off + every {
            return Ok(());
        }
        let data = snap_data(node.chain, &node.kv);
        let Ok(meta) = raft.compact(node.applied, data.clone()) else { return Ok(()) };
        let disk_off = node.disk_snap.as_ref().map_or(0, |s| s.meta.index);
        let pos = (meta.index - disk_off - 1) as usize;
        if meta.index <= disk_off || pos >= node.disk_log.len() {
            return Err((Property::LogMatching, format!("node {id} applied index {} it has not stored", meta.index)));
        }
        node.snap_prefix = node.prefix[pos];
        node.disk_log.drain(..=pos);
        node.prefix.drain(..=pos);
        node.disk_snap = Some(Snapshot { meta, data });
        self.report.compactions += 1;
        Ok(())
    }

    /// Leader Completeness ([R] Figure 3, 5.4): every entry a leader committed is in the
    /// new leader's log, or in its snapshot.
    fn check_leader_completeness(&self, id: NodeId) -> Check {
        let raft = self.nodes[&id].raft.as_ref().unwrap();
        let snap = &raft.snapshot().meta;
        if snap.index > 0 {
            let (chain, _) = snap_state(&raft.snapshot().data);
            if self.chains.get(&snap.index).is_some_and(|&c| c != chain) {
                return Err((Property::LeaderCompleteness, format!("node {id} leads term {} from a snapshot that lacks committed entries", raft.term())));
            }
        }
        // Only entries committed in earlier terms: a leader of an older term can still be
        // elected late (its voters had not heard of the newer one); the property is about
        // "leaders for all higher-numbered terms" ([R] Figure 3).
        for (&i, &(t, h, _)) in self.committed.iter().filter(|(i, c)| c.2 < raft.term() && **i > snap.index) {
            let ok = raft.entry(i).is_some_and(|e| e.term == t && entry_hash(e) == h);
            if !ok {
                return Err((
                    Property::LeaderCompleteness,
                    format!("node {id} leads term {} without the entry committed at index {i} (term {t})", raft.term()),
                ));
            }
        }
        Ok(())
    }

    /// State Machine Safety ([R] Figure 3, 5.4.3), then the key-value machine.
    fn apply(&mut self, id: NodeId, e: &Entry, leader_term: Option<u64>) -> Check {
        let h = entry_hash(e);
        let node = self.nodes.get_mut(&id).unwrap();
        if e.index != node.applied + 1 {
            return Err((Property::StateMachineSafety, format!("node {id} applies index {} after {}", e.index, node.applied)));
        }
        node.applied = e.index;
        node.chain = mix(node.chain, mix(e.term, h));
        let chain = node.chain;
        self.check_chain(id, e.index, chain)?;
        let node = self.nodes.get_mut(&id).unwrap();
        match self.applied.get(&e.index) {
            Some(&(t, ah)) if (t, ah) != (e.term, h) => {
                return Err((
                    Property::StateMachineSafety,
                    format!("node {id} applies term {} at index {} where another node applied term {t}", e.term, e.index),
                ));
            }
            Some(_) => {}
            None => {
                self.applied.insert(e.index, (e.term, h));
                self.report.applied += 1;
            }
        }
        if let Some(lt) = leader_term {
            if self.cfg.trace {
                eprintln!("{} COMMIT by leader {id}: index {} term {}", self.now, e.index, e.term);
            }
            // The earliest term that committed it (a later leader applies it again after a
            // restart).
            let c = self.committed.entry(e.index).or_insert((e.term, h, lt));
            c.2 = c.2.min(lt);
        }
        self.report.trace = mix(self.report.trace, mix(e.index, h));
        if let Some((client, op, key, value)) = decode(&e.data) {
            node.kv.insert(key, value);
            if let Some((term, c, o)) = node.writes.remove(&e.index)
                && (term, c, o) == (e.term, client, op)
            {
                self.respond(client, op, Resp::Put);
            }
        }
        Ok(())
    }

    fn crash(&mut self, id: NodeId) {
        let node = self.nodes.get_mut(&id).unwrap();
        node.raft = None;
        node.kv.clear();
        node.applied = 0;
        node.chain = 0;
        node.writes.clear();
        node.reads.clear();
        node.was_leader_in = None;
        if self.cfg.trace {
            eprintln!("{} CRASH {id}", self.now);
        }
        self.report.crashes += 1;
        let d = (5 + self.rng.below(60)) * TICK;
        self.at(d, Ev::Restart(id));
    }

    fn restart(&mut self, id: NodeId) -> Check {
        if self.up(id) || !self.nodes[&id].started {
            return Ok(());
        }
        let restarts = self.nodes[&id].restarts + 1;
        let cfg = self.raft_config(id, restarts);
        let node = self.nodes.get_mut(&id).unwrap();
        node.restarts = restarts;
        node.raft = Some(Raft::new(cfg, node.disk_hs, node.disk_snap.clone(), node.disk_log.clone()));
        // The state machine starts from the stored snapshot ([T] 5.1).
        if let Some(snap) = &node.disk_snap {
            let (chain, kv) = snap_state(&snap.data);
            node.chain = chain;
            node.kv = kv;
            node.applied = snap.meta.index;
        }
        self.process(id)
    }

    fn tick(&mut self) -> Check {
        if self.faults {
            self.inject_faults();
            if self.cfg.membership && self.rng.chance(self.profile.conf) {
                self.change_membership()?;
            }
        }
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        for id in ids {
            if let Some(r) = self.nodes.get_mut(&id).unwrap().raft.as_mut() {
                r.tick();
                self.process(id)?;
            }
        }
        self.clients_tick();
        self.at(TICK, Ev::Tick);
        Ok(())
    }

    fn inject_faults(&mut self) {
        let n = self.pool;
        if self.rng.chance(self.profile.crash) {
            let id = 1 + self.rng.below(n);
            if self.up(id) {
                self.crash(id);
            }
        }
        if self.blocked.is_empty() && self.rng.chance(self.profile.partition) {
            self.report.partitions += 1;
            // Four shapes: one node cut off, two random sides, one link cut both ways (the
            // connectivity is then not transitive: A hears B and C, B and C do not hear
            // each other), one link cut in one direction.
            let (a, b) = (1 + self.rng.below(n), 1 + self.rng.below(n));
            match self.rng.below(4) {
                0 => {
                    for x in (1..=n).filter(|&x| x != a) {
                        self.blocked.insert((a, x));
                        self.blocked.insert((x, a));
                    }
                }
                1 => {
                    let side: Vec<bool> = (0..n).map(|_| self.rng.chance(0.5)).collect();
                    for x in 1..=n {
                        for y in 1..=n {
                            if side[x as usize - 1] != side[y as usize - 1] {
                                self.blocked.insert((x, y));
                            }
                        }
                    }
                }
                2 if a != b => {
                    self.blocked.insert((a, b));
                    self.blocked.insert((b, a));
                }
                _ if a != b => {
                    self.blocked.insert((a, b));
                }
                _ => {}
            }
            let d = (10 + self.rng.below(100)) * TICK;
            self.at(d, Ev::Heal);
        }
    }

    /// One membership change through the current leader ([T] 4.1, 4.2.1, 4.2.2): add a
    /// server (as a learner or a voter), promote a learner, or remove a member (the leader
    /// too), keeping at least three voters. A spare added for the first time starts empty.
    fn change_membership(&mut self) -> Check {
        let leader = self.nodes.iter().filter_map(|(id, n)| n.raft.as_ref().filter(|r| r.role() == Role::Leader).map(|r| (r.term(), *id))).max();
        let Some((_, lid)) = leader else { return Ok(()) };
        let m: Membership = self.nodes[&lid].raft.as_ref().unwrap().membership().clone();
        let target = 1 + self.rng.below(self.pool);
        let cc = if !m.contains(target) {
            if self.rng.chance(0.5) { ConfChange::AddLearner(target) } else { ConfChange::AddVoter(target) }
        } else if m.learners.contains(&target) {
            if self.rng.chance(0.7) { ConfChange::AddVoter(target) } else { ConfChange::Remove(target) }
        } else if m.voters.len() > 3 {
            ConfChange::Remove(target)
        } else {
            return Ok(());
        };
        let r = self.nodes.get_mut(&lid).unwrap().raft.as_mut().unwrap().propose_conf_change(cc);
        if self.cfg.trace {
            eprintln!("{} CONF {lid} {cc:?} -> {r:?}", self.now);
        }
        if r.is_ok() {
            self.report.conf_changes += 1;
            if !self.nodes[&target].started {
                self.nodes.get_mut(&target).unwrap().started = true;
                self.restart(target)?;
            }
        }
        self.process(lid)
    }

    fn clients_tick(&mut self) {
        let n = self.cfg.nodes as u64;
        for c in 0..self.clients.len() {
            if let Some((_, h, deadline)) = self.clients[c].busy
                && self.now >= deadline
            {
                // Give up: a put's outcome stays unknown, a get says nothing.
                if let Some(Some(Event { op: Op::Get { .. }, .. })) = self.history.get(h) {
                    self.history[h] = None;
                } else {
                    self.report.writes_unknown += 1;
                }
                self.clients[c].busy = None;
                self.clients[c].target = 1 + self.rng.below(n);
            }
            if self.quiesce || self.clients[c].busy.is_some() || self.now < self.clients[c].next_at {
                continue;
            }
            self.next_op += 1;
            let op = self.next_op;
            let key = self.rng.below(self.cfg.keys);
            let (req, ev) = if self.rng.chance(self.profile.writes) {
                self.next_value += 1;
                let value = self.next_value;
                (Req::Put { key, value }, Op::Put { key, value })
            } else {
                (Req::Get { key }, Op::Get { key, value: None })
            };
            self.history.push(Some(Event { client: c as u64, call: self.now, ret: None, op: ev }));
            let h = self.history.len() - 1;
            self.clients[c].busy = Some((op, h, self.now + self.profile.patience * TICK));
            let node = self.clients[c].target;
            let d = 1 + self.rng.below(TICK);
            self.at(d, Ev::Request { client: c, op, node, req });
        }
    }

    fn request(&mut self, client: usize, op: u64, id: NodeId, req: Req) -> Check {
        let Some(raft) = self.nodes.get_mut(&id).unwrap().raft.as_mut() else { return Ok(()) };
        match req {
            Req::Put { key, value } => match raft.propose(encode(client, op, key, value)) {
                Ok(index) => {
                    let term = raft.term();
                    self.nodes.get_mut(&id).unwrap().writes.insert(index, (term, client, op));
                }
                Err(ProposeError::NotLeader { leader }) => self.respond(client, op, Resp::Redirect(leader)),
            },
            Req::Get { key } => {
                self.next_ctx += 1;
                let ctx = self.next_ctx;
                self.read_ctx.insert(ctx, ReadCtx { client, op, key });
                raft.read(ctx);
            }
        }
        self.process(id)
    }

    fn response(&mut self, client: usize, op: u64, resp: Resp) {
        let Some((busy_op, h, _)) = self.clients[client].busy else { return };
        if busy_op != op {
            return;
        }
        let c = &mut self.clients[client];
        c.busy = None;
        // Think time, sometimes long: quiet spells let elections happen with no write in
        // flight.
        c.next_at = self.now + 1 + if self.rng.chance(0.1) { self.rng.below(20 * TICK) } else { 0 };
        let ev = self.history[h].as_mut().expect("a pending operation is in the history");
        match resp {
            Resp::Put => {
                ev.ret = Some(self.now);
                self.report.writes_ok += 1;
            }
            Resp::Get(v) => {
                let Op::Get { key, .. } = ev.op else { unreachable!() };
                ev.op = Op::Get { key, value: v };
                ev.ret = Some(self.now);
                self.report.reads_ok += 1;
            }
            Resp::Redirect(hint) => {
                // Not executed: the operation never took effect.
                self.history[h] = None;
                let n = self.cfg.nodes as u64;
                self.clients[client].target = match hint {
                    Some(l) => l,
                    None => 1 + self.rng.below(n),
                };
                self.clients[client].next_at = self.now + TICK;
            }
        }
    }

    fn event(&mut self, ev: Ev) -> Check {
        match ev {
            Ev::Tick => self.tick(),
            Ev::Deliver(m) => {
                if !self.connected(m.from, m.to) || !self.up(m.to) {
                    self.report.dropped += 1;
                    return Ok(());
                }
                self.report.trace = mix(self.report.trace, mix(m.from * 31 + m.to, m.term + body_tag(&m.body)));
                let to = m.to;
                self.nodes.get_mut(&to).unwrap().raft.as_mut().unwrap().step(m);
                self.process(to)
            }
            Ev::Request { client, op, node, req } => self.request(client, op, node, req),
            Ev::Response { client, op, resp } => {
                self.response(client, op, resp);
                Ok(())
            }
            Ev::Restart(id) => self.restart(id),
            Ev::Heal => {
                self.blocked.clear();
                Ok(())
            }
        }
    }

    fn run_until(&mut self, end: u64, mut stop: impl FnMut(&Sim) -> bool) -> Result<bool, (Property, String)> {
        while let Some((&(t, s), _)) = self.queue.first_key_value() {
            if t > end {
                return Ok(false);
            }
            let ev = self.queue.remove(&(t, s)).unwrap();
            self.now = t;
            self.event(ev)?;
            if stop(self) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// After the faults: one leader, all nodes applied the leader's commit index, and no
    /// client waiting.
    fn settled(&self) -> bool {
        let leaders: Vec<&Raft> = self.nodes.values().filter_map(|n| n.raft.as_ref()).filter(|r| r.role() == Role::Leader).collect();
        let [l] = leaders.as_slice() else { return false };
        let c = l.commit();
        c > 0
            && l.conf_committed()
            && l.term_at(c) == Some(l.term())
            && l.membership().members().all(|id| {
                let n = &self.nodes[&id];
                n.raft.as_ref().is_some_and(|r| r.term() == l.term()) && n.applied == c
            })
            && self.clients.iter().all(|c| c.busy.is_none())
    }
}

fn body_tag(b: &Body) -> u64 {
    match b {
        Body::PreVote { .. } => 1,
        Body::PreVoteResp { granted } => 2 + *granted as u64,
        Body::Vote { .. } => 4,
        Body::VoteResp { granted } => 5 + *granted as u64,
        Body::Append { entries, commit, .. } => 7 + ((entries.len() as u64) << 8) + (commit << 16),
        Body::AppendResp { success, index, .. } => 8 + *success as u64 + (index << 8),
        Body::Snapshot { snapshot, .. } => 10 + (snapshot.meta.index << 8),
    }
}

/// Runs one seed.
pub fn run(seed: u64, cfg: SimConfig) -> Result<Report, Failure> {
    let fail = |(property, detail): (Property, String)| Failure { seed, property, detail };
    let mut sim = Sim {
        seed,
        cfg,
        rng: Rng::new(seed),
        now: 0,
        seq: 0,
        queue: BTreeMap::new(),
        nodes: BTreeMap::new(),
        clients: Vec::new(),
        history: Vec::new(),
        read_ctx: BTreeMap::new(),
        next_ctx: 0,
        next_value: 0,
        next_op: 0,
        blocked: BTreeSet::new(),
        faults: cfg.faults,
        profile: Profile::default(),
        quiesce: false,
        leaders: BTreeMap::new(),
        prefixes: BTreeMap::new(),
        applied: BTreeMap::new(),
        committed: BTreeMap::new(),
        chains: BTreeMap::new(),
        pool: cfg.nodes as u64 + if cfg.membership { 2 } else { 0 },
        report: Report::default(),
    };
    for id in 1..=sim.pool {
        let started = id <= cfg.nodes as u64;
        let c = sim.raft_config(id, 0);
        sim.nodes.insert(
            id,
            Node {
                started,
                raft: started.then(|| Raft::new(c, HardState::default(), None, Vec::new())),
                restarts: 0,
                disk_hs: HardState::default(),
                disk_snap: None,
                snap_prefix: 0,
                disk_log: Vec::new(),
                prefix: Vec::new(),
                kv: BTreeMap::new(),
                applied: 0,
                chain: 0,
                writes: BTreeMap::new(),
                reads: Vec::new(),
                was_leader_in: None,
            },
        );
    }
    sim.profile = Profile::draw(&mut sim.rng);
    // Between one client and `cfg.clients`: with few, the group is often quiet.
    let clients = 1 + sim.rng.below(cfg.clients.max(1) as u64) as usize;
    for c in 0..clients {
        let target = 1 + sim.rng.below(cfg.nodes as u64);
        sim.clients.push(Client { target, busy: None, next_at: (c as u64 + 1) * TICK });
    }
    sim.at(TICK, Ev::Tick);
    let chaos_end = cfg.ticks * TICK;
    sim.run_until(chaos_end, |_| false).map_err(fail)?;

    // Heal: no more faults, every node back. Clients keep going for a while, then stop.
    sim.faults = false;
    sim.blocked.clear();
    for id in 1..=sim.pool {
        sim.restart(id).map_err(fail)?;
    }
    sim.run_until(chaos_end + 100 * TICK, |_| false).map_err(fail)?;
    sim.quiesce = true;
    let limit = chaos_end + 600 * TICK;
    if !sim.run_until(limit, Sim::settled).map_err(fail)? {
        let state: Vec<String> = sim
            .nodes
            .iter()
            .map(|(id, n)| match &n.raft {
                Some(r) => format!("{id}:{:?} t{} c{} a{} {:?}", r.role(), r.term(), r.commit(), n.applied, r.membership().voters),
                None if n.started => format!("{id}:down"),
                None => format!("{id}:absent"),
            })
            .collect();
        let busy = sim.clients.iter().filter(|c| c.busy.is_some()).count();
        return Err(fail((Property::Liveness, format!("not settled 600 ticks after healing: {}; {busy} clients waiting", state.join(", ")))));
    }

    let history: Vec<Event> = sim.history.iter().flatten().copied().filter(|e| e.ret.is_some() || matches!(e.op, Op::Put { .. })).collect();
    match lin::check(&history, 5_000_000) {
        lin::Outcome::Linearizable => {}
        lin::Outcome::Violation { key, ops } => {
            let mut ops = ops;
            ops.sort_by_key(|e| e.call);
            let lines: Vec<String> = ops.iter().rev().take(12).rev().map(|e| format!("{e:?}")).collect();
            return Err(fail((Property::Linearizability, format!("key {key} has no linearization; last operations:\n  {}", lines.join("\n  ")))));
        }
        lin::Outcome::Inconclusive { key } => {
            return Err(fail((Property::Linearizability, format!("search over budget on key {key}"))));
        }
    }
    Ok(sim.report)
}
