// SPDX-License-Identifier: Apache-2.0
//! Reads answered in row form (spec/native-protocol.md sections 5-7): each node as its stored
//! key component and value bytes, described by type descriptors that a connection receives
//! once. The fast path is one copy of key and value per node; a grant that hides or masks
//! fields gets a copy of the value with those fields zeroed (the masked text beside it), so
//! a hidden or masked field's stored bytes never leave the server.

use super::seen::unnamed_type;
use super::*;
use crate::wire::{self, F_MORE, op, put_lp, put_varint};
use oliviadb_core::sync::MutexExt;
use oliviadb_schema::codec::{FieldAt, Placed, type_name};
use std::sync::Mutex;

/// The layout number of a plan for a node that goes out in the deployed layout (no stored node
/// has it: numbers start at 1).
const DEPLOYED: u32 = 0;

/// What makes a descriptor: the writer's layout, the node type, the grant's field rules,
/// and the masks of the caller's profile on the type (a connection is one caller, but the
/// grant varies with the listing).
#[derive(Clone, PartialEq, Eq, Hash)]
struct DKey {
    agg: String,
    ty: usize,
    layout: u32,
    history: bool,
    fields: Option<Vec<String>>,
    except: Vec<String>,
    unnamed: Vec<u32>,
    unnamed_children: Vec<usize>,
}

/// The descriptors a connection holds (spec section 5): ids never reused, at most `cap`,
/// the least recently used one evicted (with UNDESCRIBE) when no result in flight uses it.
pub struct Descs {
    next: u64,
    clock: u64,
    cap: usize,
    by_key: HashMap<DKey, Desc>,
}

struct Desc {
    id: u64,
    last: u64,
    pins: usize,
}

impl Descs {
    pub fn new(cap: usize) -> Descs {
        Descs { next: 1, clock: 0, cap: cap.max(1), by_key: HashMap::new() }
    }
    /// The number of descriptors held (tests).
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.by_key.len()
    }
    /// The number of descriptors sent so far (tests).
    #[cfg(test)]
    pub fn issued(&self) -> u64 {
        self.next - 1
    }
}

/// How one node type is written under one grant: its descriptor and what to do with the
/// value.
struct RowPlan {
    key: DKey,
    id: u64,
    codec: Arc<Codec>,
    /// Fields whose bytes are zeroed (hidden or masked), and the masked ones with their mask.
    zero: Vec<FieldAt>,
    masks: Vec<(u32, FieldAt, oliviadb_memory::policy::MaskHow)>,
    /// The `string(n)` fields of the descriptor's fixed fields, by offset: (offset, n,
    /// shown). They travel trimmed (spec section 6.3).
    strs: Vec<(usize, usize, bool)>,
}

/// A result being written in row form: frames go to `emit` as they fill (`false` from it:
/// the stream was cancelled, the result stops at that frame boundary).
pub struct RowsOut<'a> {
    pub stream: u32,
    descs: &'a Mutex<Descs>,
    emit: &'a mut dyn FnMut(Vec<u8>) -> bool,
    max_body: usize,
    /// The nodes written are versions of history: described under the names they were written
    /// with.
    pub(crate) history: bool,
    body: Vec<u8>,
    plans: Vec<RowPlan>,
    pinned: Vec<DKey>,
    pub cancelled: bool,
    pub nodes: usize,
    /// The path text of the depth-0 nodes' parent, sent in the first frame.
    base: Option<String>,
    /// What the next node carries besides its data (spec section 6.1).
    pub(crate) extra: Extra,
    /// An asynchronous index's state, sent in the last frame.
    async_state: Option<(u64, bool)>,
    /// A search's tokens used, sent in the last frame.
    tokens: Option<u64>,
    /// The listings a tree read cut with `each`: the listing's path and the `next` that
    /// continues it, sent in the last frame (spec section 6, `cuts`).
    cuts: BTreeMap<String, String>,
}

/// The parent path, search score and lookup hit of the next node written.
#[derive(Default)]
pub(crate) struct Extra {
    pub parent: Option<String>,
    pub score: Option<f32>,
    pub hit: Option<String>,
}

impl<'a> RowsOut<'a> {
    pub fn new(stream: u32, descs: &'a Mutex<Descs>, max_frame: u32, emit: &'a mut dyn FnMut(Vec<u8>) -> bool) -> RowsOut<'a> {
        RowsOut {
            stream,
            descs,
            emit,
            max_body: max_frame as usize - wire::HEADER - 64,
            history: false,
            body: Vec::with_capacity(16 << 10),
            plans: vec![],
            pinned: vec![],
            cancelled: false,
            nodes: 0,
            base: None,
            extra: Extra::default(),
            async_state: None,
            tokens: None,
            cuts: BTreeMap::new(),
        }
    }

    /// The canonical path text of the depth-0 nodes' parent (empty for roots): the client
    /// builds paths from it and the nodes' own components (spec section 6, `base`).
    pub fn base(&mut self, b: String) {
        self.base = Some(b);
    }

    /// The bytes of nodes the next frame holds: `max_body`, less the base text, which the
    /// result's first frame carries in its head.
    fn room(&self) -> usize {
        self.max_body.saturating_sub(self.base.as_ref().map_or(0, |b| b.len() + 5))
    }

    /// Sends the nodes gathered as a frame: with the more bit and flags 0, or as the
    /// result's last frame with its version and next page (spec section 6).
    fn flush(&mut self, last: Option<(Option<u64>, Option<&str>)>) {
        if self.cancelled {
            return;
        }
        let mut head = vec![];
        let base = self.base.take();
        let (version, next) = last.unwrap_or((None, None));
        head.push(u8::from(version.is_some()) | (u8::from(next.is_some()) << 1) | (u8::from(base.is_some()) << 2));
        if let Some(v) = version {
            head.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(n) = next {
            put_lp(&mut head, n.as_bytes());
        }
        if let Some(b) = &base {
            put_lp(&mut head, b.as_bytes());
        }
        if let (Some(_), Some((applied, pending))) = (last, self.async_state) {
            head[0] |= 8;
            head.extend_from_slice(&applied.to_be_bytes());
            head.push(u8::from(pending));
        }
        if let (Some(_), Some(t)) = (last, self.tokens) {
            head[0] |= 16;
            head.extend_from_slice(&t.to_be_bytes());
        }
        if last.is_some() && !self.cuts.is_empty() {
            head[0] |= 32;
            wire::put_map(&mut head, &self.cuts);
        }
        let mut f = Vec::with_capacity(wire::HEADER + head.len() + self.body.len());
        f.extend_from_slice(&((wire::HEADER - 4 + head.len() + self.body.len()) as u32).to_be_bytes());
        f.push(op::ROWS);
        f.push(if last.is_some() { 0 } else { F_MORE });
        f.extend_from_slice(&self.stream.to_be_bytes());
        f.extend_from_slice(&head);
        f.extend_from_slice(&self.body);
        self.body.clear();
        if !(self.emit)(f) {
            self.cancelled = true;
        }
    }

    /// Ends the result with its last frame: the read's version and the next page's `after`.
    pub fn finish(&mut self, version: Option<u64>, next: Option<&str>) -> bool {
        // The last frame's head must fit beside the nodes gathered: flags, version, next, base,
        // the async state (9), the tokens (8) and the cut listings. Cut listings that alone are
        // longer than a frame still go in one: the protocol has them in the last frame only, and
        // a client accepts that frame longer (spec native-protocol.md 2).
        let cuts: usize = self.cuts.iter().map(|(a, b)| a.len() + b.len() + 10).sum();
        let base = self.base.as_ref().map_or(0, |b| b.len() + 5);
        let head = 1 + 8 + next.map_or(0, |n| n.len() + 5) + base + 9 + 8 + 5 + cuts;
        if (!self.body.is_empty() || base > 0) && self.body.len() + head > self.max_body + 64 {
            self.flush(None);
        }
        self.flush(Some((version, next)));
        !self.cancelled
    }

    /// A LOOKUP entry without a node (the profile does not show the record's root): the
    /// record's path and the indexed node's (spec section 6.1).
    pub(crate) fn path_entry(&mut self, record: &str, hit: &str) {
        let at = self.body.len();
        self.body.push(0);
        put_lp(&mut self.body, record.as_bytes());
        put_lp(&mut self.body, hit.as_bytes());
        if self.body.len() > self.room() && (at > 0 || self.base.is_some()) {
            let rest = self.body.split_off(at);
            self.flush(None);
            self.body = rest;
        }
    }

    /// A listing of a tree read that `each` cut, and the `next` that continues it, for the
    /// last frame.
    pub(crate) fn cut(&mut self, listing: String, next: String) {
        self.cuts.insert(listing, next);
    }

    /// An asynchronous index's state for the last frame.
    pub(crate) fn async_state(&mut self, applied: u64, pending: bool) {
        self.async_state = Some((applied, pending));
    }

    /// A search's tokens used, for the last frame.
    pub(crate) fn tokens(&mut self, t: u64) {
        self.tokens = Some(t);
    }

    /// The nodes written so far, taken out (a CHANGE body's nodes).
    pub(crate) fn take_nodes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.body)
    }

    /// Lets the descriptors this result used be evicted again (call once it ended, however).
    pub fn release(&mut self) {
        let mut d = self.descs.lock_ok();
        for k in self.pinned.drain(..) {
            if let Some(x) = d.by_key.get_mut(&k) {
                x.pins -= 1;
            }
        }
    }

    /// The plan of nodes of type `ty` written with `layout` under `d`, its descriptor sent
    /// on this stream when the connection does not hold it yet.
    #[allow(clippy::too_many_arguments)]
    fn plan(&mut self, n: &Native, v: &View, src: &mut dyn Src, agg: &Agg, ty: usize, layout: u32, d: &Decision) -> Result<usize, Problem> {
        if let Some(i) = self
            .plans
            .iter()
            .position(|p| p.key.layout == layout && p.key.ty == ty && p.key.history == self.history && p.key.fields == d.fields && p.key.except == d.except)
        {
            return Ok(i);
        }
        let t = &agg.types[ty];
        let codec = if layout == DEPLOYED { t.codec.clone() } else { n.read_codec(src, layout, &t.codec)? };
        let history = self.history;
        // The fields and child types the descriptor does not name: the profile shows them
        // under no grant.
        let seen_by = Native::seen(v, agg, ty);
        let unnamed: Vec<u32> = {
            let (f, c) = codec.placed_ref();
            let (cf, cc) = t.codec.placed_ref();
            f.iter()
                .chain(c.iter().flat_map(|k| k.fields.iter()))
                .chain(cf.iter())
                .chain(cc.iter().flat_map(|k| k.fields.iter()))
                .filter(|f| !seen_by.field(&f.name))
                .map(|f| f.number)
                .collect()
        };
        let unnamed_children: Vec<usize> = t.children.iter().copied().filter(|&c| !Native::seen(v, agg, c).any()).collect();
        let key = DKey {
            agg: agg.name.clone(),
            ty,
            layout,
            history,
            fields: d.fields.clone(),
            except: d.except.clone(),
            unnamed: unnamed.clone(),
            unnamed_children: unnamed_children.clone(),
        };
        let shown = |k: &str| !(d.fields.as_ref().is_some_and(|f| !f.iter().any(|x| x == k)) || d.except.iter().any(|x| x == k));
        let (fields, cases) = codec.placed_ref();
        // A field the deployed layout no longer has is not described, and its bytes do not
        // go out.
        let mut zero = codec.gone_at();
        let mut masks = vec![];
        let mut vis: HashMap<u32, u8> = HashMap::new();
        for f in fields.iter().chain(cases.iter().flat_map(|c| c.fields.iter())) {
            let presence = f.presence.map(|(i, b)| (i, 1u8 << b));
            let at = if f.tail {
                FieldAt::Tail(f.offset, presence)
            } else {
                FieldAt::Fixed { offset: f.offset, length: f.length, scale: f.scale, ty: f.ty.clone(), presence }
            };
            if !shown(&f.name) {
                zero.push(at);
                vis.insert(f.number, 0);
            } else if let Some(h) = Native::mask_of(v, agg, t, &f.name) {
                zero.push(at.clone());
                masks.push((f.number, at, h));
                vis.insert(f.number, 2);
            } else {
                vis.insert(f.number, 1);
            }
        }
        // The descriptor, sent before any frame that uses it.
        let id = self.issue(&key, |id| {
            // Fields the type's current layout adds: shown, masked or hidden as the grant says.
            let had: Vec<u32> = codec.fields().iter().map(|f| f.number).collect();
            let (cf, cc) = t.codec.placed_ref();
            let defaults: Vec<(Placed, u8, Vec<u8>)> = cf
                .iter()
                .chain(cc.iter().flat_map(|k| k.fields.iter()))
                .filter(|f| !had.contains(&f.number))
                .map(|f| {
                    if !shown(&f.name) {
                        (f.clone(), 0, vec![])
                    } else if let Some(h) = Native::mask_of(v, agg, t, &f.name) {
                        let x = t.codec.default_of(f.number).unwrap_or(Json::Null);
                        (f.clone(), 2, oliviadb_memory::policy::mask_value(&h, &text_of(&x), &v.tkey).into_bytes())
                    } else {
                        (f.clone(), 1, t.codec.default_bytes(f.number).unwrap_or_default())
                    }
                })
                .collect();
            if history {
                let was = |f: &Placed| Placed { name: codec.written_name(&f.name).to_string(), ..f.clone() };
                let fields: Vec<Placed> = fields.iter().map(was).collect();
                let cases: Vec<_> =
                    cases.iter().map(|c| oliviadb_schema::codec::PlacedCase { fields: c.fields.iter().map(was).collect(), ..c.clone() }).collect();
                describe(id, agg, ty, &codec.id, &codec, &fields, &cases, &vis, &defaults, &unnamed, &unnamed_children)
            } else {
                describe(id, agg, ty, codec.shown_id(), &codec, fields, cases, &vis, &defaults, &unnamed, &unnamed_children)
            }
        });
        let mut strs: Vec<(usize, usize, bool)> =
            fields.iter().filter(|f| !f.tail && matches!(f.ty, Type::String { .. })).map(|f| (f.offset, f.length, vis.get(&f.number) == Some(&1))).collect();
        strs.sort_unstable();
        self.plans.push(RowPlan { key, id, codec, zero, masks, strs });
        Ok(self.plans.len() - 1)
    }

    /// The id of descriptor `key` on this connection, its DESCRIBE (`body` of its new id) sent
    /// first when the connection does not hold it: under the lock, so that another stream that
    /// finds it registered cannot overtake its DESCRIBE. Down to the cap (one below it when a
    /// descriptor is added): the least recently used ones no result in flight uses, each with
    /// UNDESCRIBE.
    fn issue(&mut self, key: &DKey, body: impl FnOnce(u64) -> Vec<u8>) -> u64 {
        let mut ds = self.descs.lock_ok();
        ds.clock += 1;
        let now = ds.clock;
        let room = usize::from(!ds.by_key.contains_key(key));
        while ds.by_key.len() + room > ds.cap {
            let Some(old) = ds.by_key.iter().filter(|(k, x)| x.pins == 0 && *k != key).min_by_key(|(_, x)| x.last).map(|(k, _)| k.clone()) else { break };
            let gone = ds.by_key.remove(&old).unwrap();
            let mut b = vec![];
            put_varint(&mut b, gone.id);
            if !(self.emit)(wire::frame(op::UNDESCRIBE, self.stream, &b)) {
                self.cancelled = true;
            }
        }
        let id = if let Some(x) = ds.by_key.get_mut(key) {
            x.last = now;
            x.pins += 1;
            x.id
        } else {
            let id = ds.next;
            ds.next += 1;
            ds.by_key.insert(key.clone(), Desc { id, last: now, pins: 1 });
            if !(self.emit)(wire::frame(op::DESCRIBE, self.stream, &body(id))) {
                // The client never got it: it is not held (the id is not reused), and
                // no stream may find it registered and send rows that use it.
                self.cancelled = true;
                ds.by_key.remove(key);
                return id;
            }
            id
        };
        drop(ds);
        self.pinned.push(key.clone());
        id
    }

    /// The descriptor of a node type served outside the native aggregates (DL/I segments),
    /// named `name` on the connection (a name no aggregate has), described by `body`.
    pub(crate) fn foreign_descriptor(&mut self, name: String, body: impl FnOnce(u64) -> Vec<u8>) -> u64 {
        self.issue(
            &DKey { agg: name, ty: usize::MAX, layout: 0, history: false, fields: None, except: vec![], unnamed: vec![], unnamed_children: vec![] },
            body,
        )
    }

    /// Writes one node of a foreign descriptor (section 6): `value` the node's data in the
    /// descriptor's layout, hidden and masked fields already zeroed, its fixed strings
    /// `strs` (offset, length, shown) trimmed on the wire; `lists` the granted child
    /// listings, `masks` the masked fields' texts.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn foreign_node(
        &mut self,
        id: u64,
        depth: usize,
        component: &[u8],
        value: &[u8],
        strs: &[(usize, usize, bool)],
        lists: Option<&[u16]>,
        masks: &[(u32, String)],
    ) -> Result<(), Problem> {
        let at = self.body.len();
        put_varint(&mut self.body, id);
        put_varint(&mut self.body, depth as u64);
        put_lp(&mut self.body, component);
        put_trimmed(&mut self.body, value, strs)?;
        self.body.push(u8::from(lists.is_some()) | (u8::from(!masks.is_empty()) << 1));
        if let Some(l) = lists {
            put_varint(&mut self.body, l.len() as u64);
            for c in l {
                self.body.extend_from_slice(&c.to_be_bytes());
            }
        }
        if !masks.is_empty() {
            put_varint(&mut self.body, masks.len() as u64);
            for (num, t) in masks {
                put_varint(&mut self.body, *num as u64);
                put_lp(&mut self.body, t.as_bytes());
            }
        }
        self.nodes += 1;
        if self.body.len() > self.room() {
            let node = self.body.split_off(at);
            if node.len() > self.max_body {
                return Err(Problem::new(413, "too-large", format!("a node of {} bytes does not fit max_frame", node.len())));
            }
            self.flush(None);
            self.body = node;
        }
        Ok(())
    }

    /// Writes one node; false: it is not [`Native::seen_node`], nothing written.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn node(
        &mut self,
        n: &Native,
        v: &View,
        src: &mut dyn Src,
        agg: &Agg,
        steps: &[Step],
        key: &[u8],
        component: &[u8],
        stored: &[u8],
        d: &Decision,
        depth: usize,
        lists: Option<&[u16]>,
    ) -> Result<bool, Problem> {
        let (m, hl) = Meta::decode(stored).ok_or_else(|| internal("a native node without a version header"))?;
        if m.layout == 0 {
            return Err(internal("a native node without a writer layout"));
        }
        let ty = steps.last().unwrap().ty;
        // The descriptor goes out only once the node is known to be shown: a hidden record
        // answers as one that is not there, with no frame before the answer.
        if (Native::has_rows(v, &agg.types[ty]) || agg.types[ty].expiry.is_some()) && n.seen_node(v, src, agg, &agg.types[ty], key, stored)?.is_none() {
            return Ok(false);
        }
        let plain;
        let data: &[u8] = if agg.subject {
            let id = Native::subject_kek(agg, v.tenant(), &steps[0]);
            let Some(k) = n.record_key(&id)? else { return Ok(false) };
            plain = oliviadb_memory::crypto::open_raw(&k, &stored[hl..], key).map_err(|e| internal(format!("sealed node: {e}")))?;
            &plain[..]
        } else {
            &stored[hl..]
        };
        let mut pi = self.plan(n, v, src, agg, ty, m.layout, d)?;
        // A version written while a field was optional, which is required now with a
        // `backfill`: the node goes out with the value in its slot and the presence bit set, or
        // in the deployed layout when the writer's slot does not hold the value (an enum that
        // was widened since).
        let cur = &agg.types[ty].codec;
        let filled;
        let written = self.plans[pi].codec.clone();
        let data = if cur.id != written.id && cur.backfills_over(&written) {
            match written.backfill_bytes(cur, data) {
                Ok(Some(d)) => {
                    filled = d;
                    &filled[..]
                }
                Ok(None) => data,
                Err(_) => {
                    let mut f = written.decode(data).map_err(internal)?;
                    cur.backfill_fields(&mut f);
                    f.extend(cur.defaults_since(&written));
                    filled = cur.encode(&f.into_iter().collect()).map_err(internal)?;
                    pi = self.plan(n, v, src, agg, ty, DEPLOYED, d)?;
                    &filled[..]
                }
            }
        } else {
            data
        };
        let p = &self.plans[pi];
        let at = self.body.len();
        put_varint(&mut self.body, p.id);
        put_varint(&mut self.body, depth as u64);
        put_lp(&mut self.body, component);
        let mut texts: Vec<(u32, String)> = vec![];
        if p.zero.is_empty() {
            put_trimmed(&mut self.body, data, &p.strs)?;
        } else {
            let value = redact(&p.codec, data, &p.zero)?;
            for (num, fa, h) in &p.masks {
                let mut tails = vec![];
                p.codec.tail_of(data, &mut tails).map_err(internal)?;
                let x = p.codec.decode_at(fa, data, &tails).map_err(internal)?;
                texts.push((*num, oliviadb_memory::policy::mask_value(h, &text_of(&x), &v.tkey)));
            }
            put_trimmed(&mut self.body, &value, &p.strs)?;
        }
        let x = std::mem::take(&mut self.extra);
        let flags = u8::from(lists.is_some())
            | (u8::from(!texts.is_empty()) << 1)
            | (u8::from(x.parent.is_some()) << 2)
            | (u8::from(x.score.is_some()) << 3)
            | (u8::from(x.hit.is_some()) << 4);
        self.body.push(flags);
        if let Some(l) = lists {
            put_varint(&mut self.body, l.len() as u64);
            for c in l {
                self.body.extend_from_slice(&c.to_be_bytes());
            }
        }
        if !texts.is_empty() {
            put_varint(&mut self.body, texts.len() as u64);
            for (num, t) in &texts {
                put_varint(&mut self.body, *num as u64);
                put_lp(&mut self.body, t.as_bytes());
            }
        }
        if let Some(p) = &x.parent {
            put_lp(&mut self.body, p.as_bytes());
        }
        if let Some(sc) = x.score {
            self.body.extend_from_slice(&sc.to_bits().to_be_bytes());
        }
        if let Some(h) = &x.hit {
            put_lp(&mut self.body, h.as_bytes());
        }
        self.nodes += 1;
        // Frames are atomic: a node that does not fit goes to the next frame.
        if self.body.len() > self.room() {
            let node = self.body.split_off(at);
            if node.len() > self.max_body {
                return Err(Problem::new(413, "too-large", format!("a node of {} bytes does not fit max_frame", node.len())));
            }
            self.flush(None);
            self.body = node;
        }
        Ok(true)
    }
}

/// A node value with its fixed strings trimmed (spec section 6.3), length-prefixed: each
/// field of `strs` as a varint length and its bytes without trailing spaces (length 0 for a
/// hidden or masked one), every other byte as it is.
pub(crate) fn put_trimmed(body: &mut Vec<u8>, value: &[u8], strs: &[(usize, usize, bool)]) -> Result<(), Problem> {
    if strs.is_empty() {
        put_lp(body, value);
        return Ok(());
    }
    let keep = |&(off, n, shown): &(usize, usize, bool)| -> Result<usize, Problem> {
        let f = value.get(off..off + n).ok_or_else(|| internal("a value shorter than its layout's fixed area"))?;
        Ok(if shown { f.len() - f.iter().rev().take_while(|&&b| b == b' ').count() } else { 0 })
    };
    let mut wire = value.len();
    for s in strs {
        let k = keep(s)?;
        wire = wire - s.1 + varint_len(k as u64) + k;
    }
    put_varint(body, wire as u64);
    let mut at = 0;
    for s in strs {
        let k = keep(s)?;
        body.extend_from_slice(&value[at..s.0]);
        put_varint(body, k as u64);
        body.extend_from_slice(&value[s.0..s.0 + k]);
        at = s.0 + s.1;
    }
    body.extend_from_slice(&value[at..]);
    Ok(())
}

fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

/// A copy of a node's data with the fields of `zero` zeroed: fixed fields filled with zero
/// bytes, tail fields given length 0 (the tail rebuilt).
pub(crate) fn redact(c: &Codec, data: &[u8], zero: &[FieldAt]) -> Result<Vec<u8>, Problem> {
    let mut tails = vec![];
    c.tail_of(data, &mut tails).map_err(internal)?;
    let mut out = data[..c.fixed_len()].to_vec();
    for z in zero {
        if let FieldAt::Fixed { offset, length, .. } = z {
            out[*offset..*offset + *length].fill(0);
        }
        // The presence bit of a hidden or masked optional field would tell whether it has a value.
        if let Some((i, m)) = z.presence() {
            out[i] &= !m;
        }
    }
    for (i, t) in tails.iter().enumerate() {
        let gone = zero.iter().any(|z| matches!(z, FieldAt::Tail(j, _) if *j == i));
        let t: &[u8] = if gone { &[] } else { t };
        oliviadb_core::codec::put_varint(&mut out, t.len() as u64);
        out.extend_from_slice(t);
    }
    Ok(out)
}

/// A DESCRIBE body (spec section 5).
#[allow(clippy::too_many_arguments)]
fn describe(
    id: u64,
    agg: &Agg,
    ty: usize,
    layout: &str,
    c: &Codec,
    fields: &[Placed],
    cases: &[oliviadb_schema::codec::PlacedCase],
    vis: &HashMap<u32, u8>,
    defaults: &[(Placed, u8, Vec<u8>)],
    unnamed: &[u32],
    unnamed_children: &[usize],
) -> Vec<u8> {
    let t = &agg.types[ty];
    let core = &agg.core.types[ty];
    let mut b = vec![];
    put_varint(&mut b, id);
    let hex = layout.strip_prefix("sha256:").unwrap_or(layout);
    b.extend((0..32).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2).unwrap_or("00"), 16).unwrap_or(0)));
    put_lp(&mut b, agg.name.as_bytes());
    put_lp(&mut b, t.tpath.as_bytes());
    b.extend_from_slice(&core.code.to_be_bytes());
    b.push(core.bucket_len);
    b.push(u8::from(core.ordinal));
    put_varint(&mut b, t.key.len() as u64);
    for k in &t.key {
        put_lp(&mut b, k.name.as_bytes());
        put_lp(&mut b, type_name(&k.ty).as_bytes());
        b.push(u8::from(k.desc));
        let coll = match &k.ty {
            Type::String { collation, .. } => collation.clone().unwrap_or_else(|| "binary".into()),
            _ => String::new(),
        };
        put_lp(&mut b, coll.as_bytes());
    }
    put_varint(&mut b, c.fixed_len() as u64);
    let field = |b: &mut Vec<u8>, f: &Placed, shown: u8| {
        put_varint(b, f.number as u64);
        if unnamed.contains(&f.number) {
            put_lp(b, b"");
            put_lp(b, unnamed_type(&f.ty).as_bytes());
        } else {
            put_lp(b, f.name.as_bytes());
            put_lp(b, type_name(&f.ty).as_bytes());
        }
        b.push(u8::from(f.tail));
        put_varint(b, f.offset as u64);
        put_varint(b, f.length as u64);
        b.push(f.scale as u8);
        b.push(shown);
    };
    let seen = |f: &Placed| vis.get(&f.number).copied().unwrap_or(0);
    put_varint(&mut b, fields.len() as u64);
    for f in fields {
        field(&mut b, f, seen(f));
    }
    put_varint(&mut b, cases.len() as u64);
    for k in cases {
        put_varint(&mut b, k.discriminator as u64);
        // A variant of a discriminator that is not named says nothing of its values.
        let values: &[String] = if unnamed.contains(&k.discriminator) { &[] } else { &k.values };
        put_varint(&mut b, values.len() as u64);
        for x in values {
            put_lp(&mut b, x.as_bytes());
        }
        put_varint(&mut b, k.fields.len() as u64);
        for f in &k.fields {
            field(&mut b, f, seen(f));
        }
    }
    // The fields the type's current layout adds to the writer's, with their defaults.
    put_varint(&mut b, defaults.len() as u64);
    for (f, shown, value) in defaults {
        field(&mut b, f, *shown);
        put_lp(&mut b, value);
    }
    put_varint(&mut b, t.children.len() as u64);
    for &ch in &t.children {
        b.extend_from_slice(&agg.core.types[ch].code.to_be_bytes());
        let name = if unnamed_children.contains(&ch) { "" } else { &agg.types[ch].name };
        put_lp(&mut b, name.as_bytes());
    }
    // The optional fields of the writer's layout (spec/native-protocol.md 5, `presence`); left
    // out when there are none, so that a descriptor of a layout without them is what it was.
    let optional: Vec<&Placed> = fields.iter().filter(|f| f.presence.is_some()).collect();
    if !optional.is_empty() {
        put_varint(&mut b, optional.len() as u64);
        for f in optional {
            let (byte, bit) = f.presence.unwrap_or_default();
            put_varint(&mut b, f.number as u64);
            put_varint(&mut b, byte as u64);
            b.push(bit);
        }
    }
    b
}

impl Native {
    /// The granted child listings of a node in a tree read: (child type, grant).
    pub(super) fn granted(v: &View, agg: &Agg, steps: &[Step]) -> Vec<(usize, Decision)> {
        let ty = steps.last().unwrap().ty;
        if agg.types[ty].children.is_empty() {
            return vec![];
        }
        let ps: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
        agg.types[ty]
            .children
            .iter()
            .filter_map(|&c| {
                let cd = v.guard.check(&agg.guard_path(&ps, Some(c)), &Access::List { limit: None });
                cd.allowed.then_some((c, cd))
            })
            .collect()
    }

    /// [`Native::tree_into`] in row form: the node at depth 0 (its whole path below the
    /// namespace as its key), then its subtree in key order, each node at its depth with its
    /// own component, the granted listings of every node that has child types. False: the
    /// node is hidden.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rows_tree(
        &self,
        out: &mut RowsOut,
        v: &View,
        src: &mut super::keys::ReadView<'_>,
        agg: &Agg,
        steps: &mut Vec<Step>,
        key: &[u8],
        stored: &[u8],
        d: &Decision,
        budget: &mut usize,
        each: Option<usize>,
        depth: Option<usize>,
    ) -> Result<bool, Problem> {
        struct Open {
            key: Vec<u8>,
            lists: Vec<(usize, Decision)>,
            /// The listing being read: its type, children read.
            cur: Option<(usize, usize)>,
            /// The key text of the last child `each` lets through: the `next` if the listing is cut.
            last: Option<String>,
        }
        let ns = agg.ns(v.tenant()).len();
        let codes = |l: &[(usize, Decision)]| -> Vec<u16> { l.iter().map(|(c, _)| agg.core.types[*c].code).collect() };
        let l = if depth == Some(0) { vec![] } else { Self::granted(v, agg, steps) };
        let has_children = !agg.types[steps.last().unwrap().ty].children.is_empty();
        let own = key.len() - super::keys::own_len(agg, v.tenant(), steps)?;
        if !out.node(self, v, src, agg, steps, key, &key[own..], stored, d, 0, has_children.then(|| codes(&l)).as_deref())? {
            return Ok(false);
        }
        if l.is_empty() {
            return Ok(true);
        }
        let depth0 = steps.len();
        let mut stack = vec![Open { key: key.to_vec(), lists: l, cur: None, last: None }];
        let mut it = src.cursor(&oliviadb_core::pathkey::key_successor(key), oliviadb_core::pathkey::prefix_successor(key))?;
        let res = (|| -> Result<(), Problem> {
            while let Some(top) = stack.last_mut() {
                if out.cancelled {
                    return Ok(());
                }
                if !it.valid() || !it.key().starts_with(&top.key) {
                    stack.pop();
                    if !stack.is_empty() {
                        steps.pop();
                    }
                    continue;
                }
                let k = it.key();
                let body = &k[ns..];
                let ptype = steps.last().unwrap().ty;
                let at = top.key.len() - ns;
                let c = oliviadb_core::pathkey::comp_at(&agg.core, body, at, Some(ptype)).map_err(internal)?;
                if c.end != body.len() {
                    it.advance()?;
                    continue;
                }
                let type_end = ns + c.start + 2;
                let Some(li) = top.lists.iter().position(|l| l.0 == c.ty) else {
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                };
                if top.cur.is_none_or(|x| x.0 != c.ty) {
                    top.cur = Some((c.ty, 0));
                    top.last = None;
                }
                // Children shown: `each` and a cut's `next` tell nothing of hidden ones.
                let read = top.cur.unwrap().1;
                if each.is_some_and(|e| read >= e) {
                    // The listing goes on past `each`: say where, as a plain listing's `next`.
                    if let Some(n) = top.last.take() {
                        out.cut(format!("{}/{}", agg.path_text(steps), agg.types[c.ty].name), n);
                    }
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                }
                if *budget == 0 {
                    // The tree has used its nodes: cut after the last child shown (an empty
                    // `next` when it showed none: list it from its start).
                    let n = top.last.take().unwrap_or_default();
                    out.cut(format!("{}/{}", agg.path_text(steps), agg.types[c.ty].name), n);
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                }
                *budget -= 1;
                let s = agg.child_step(body, at, Some(ptype))?;
                let seg = agg.seg_text(&s);
                let pi = stack.len() - 1;
                let cd = &stack[pi].lists[li].1;
                let level = steps.len() + 1 - depth0;
                steps.push(s);
                let kids = !agg.types[c.ty].children.is_empty();
                let l = if kids && depth.is_none_or(|d| level < d) { Self::granted(v, agg, steps) } else { vec![] };
                let shown = out.node(self, v, src, agg, steps, k, &body[at..], it.value(), cd, level, kids.then(|| codes(&l)).as_deref())?;
                if shown {
                    stack[pi].cur.as_mut().unwrap().1 += 1;
                    stack[pi].last = Some(seg);
                }
                if !shown || l.is_empty() {
                    steps.pop();
                    if kids {
                        let p = k.to_vec();
                        seek_past(&mut it, &p)?;
                    } else {
                        it.advance()?;
                    }
                    continue;
                }
                let o = Open { key: k.to_vec(), lists: l, cur: None, last: None };
                it.advance()?;
                stack.push(o);
            }
            Ok(())
        })();
        steps.truncate(depth0);
        res.map(|_| true)
    }
}

#[doc(hidden)]
pub mod decode {
    //! A reference decoder of the row form, written from spec/native-protocol.md alone (the
    //! descriptors, the layout table of `oliviadb_schema::codec`, path-keys.md format 2): it
    //! turns a result's frames back into the JSON answer, so that tests can compare the two
    //! front ends. Text formatting of key values is the documented one (`key_text`,
    //! percent-encoding of path segments).

    use crate::wire::{F_MORE, Rd, op, parse};
    use oliviadb_core::json::Json;
    use oliviadb_schema::codec::{decode_value, key_json, key_text};
    use oliviadb_schema::ir::Type;
    use serde_json::{Map, Value, json};
    use std::collections::HashMap;

    #[derive(Clone)]
    pub struct F {
        pub number: u32,
        pub name: String,
        pub ty: Type,
        pub tail: bool,
        pub offset: usize,
        pub length: usize,
        pub scale: u32,
        pub shown: u8,
        /// An optional field: the byte of the presence bytes and the bit in it (section 5).
        pub presence: Option<(usize, u8)>,
    }

    #[derive(Clone)]
    pub struct D {
        pub layout: String,
        pub tpath: String,
        pub bucket: usize,
        pub ordinal: bool,
        pub key: Vec<(String, Type, bool)>,
        pub fixed: usize,
        pub fields: Vec<F>,
        pub cases: Vec<(u32, Vec<String>, Vec<F>)>,
        pub defaults: Vec<(F, Vec<u8>)>,
        pub children: HashMap<u16, String>,
    }

    fn ty(name: &str) -> Type {
        oliviadb_schema::canon::parse_type_text(name)
            .or_else(|| Json::parse(name).ok().and_then(|j| oliviadb_schema::canon::parse_type_json(&j).ok()))
            .unwrap_or_else(|| panic!("type {name}"))
    }

    fn field(r: &mut Rd) -> F {
        F {
            number: r.varint().unwrap() as u32,
            name: r.str().unwrap().to_string(),
            ty: ty(r.str().unwrap()),
            tail: r.u8().unwrap() == 1,
            offset: r.varint().unwrap() as usize,
            length: r.varint().unwrap() as usize,
            scale: r.u8().unwrap() as u32,
            shown: r.u8().unwrap(),
            presence: None,
        }
    }

    pub fn describe(body: &[u8]) -> (u64, D) {
        let mut r = Rd::new(body);
        let id = r.varint().unwrap();
        let mut h = String::new();
        for _ in 0..32 {
            h.push_str(&format!("{:02x}", r.u8().unwrap()));
        }
        let _agg = r.str().unwrap();
        let tpath = r.str().unwrap().to_string();
        let _code = r.u16().unwrap();
        let (bucket, ordinal) = (r.u8().unwrap() as usize, r.u8().unwrap() == 1);
        let key = (0..r.varint().unwrap())
            .map(|_| {
                let n = r.str().unwrap().to_string();
                let t = ty(r.str().unwrap());
                let desc = r.u8().unwrap() == 1;
                let _coll = r.str().unwrap();
                (n, t, desc)
            })
            .collect();
        let fixed = r.varint().unwrap() as usize;
        let mut fields: Vec<F> = (0..r.varint().unwrap()).map(|_| field(&mut r)).collect();
        let cases = (0..r.varint().unwrap())
            .map(|_| {
                let d = r.varint().unwrap() as u32;
                let vals = (0..r.varint().unwrap()).map(|_| r.str().unwrap().to_string()).collect();
                let fs = (0..r.varint().unwrap()).map(|_| field(&mut r)).collect();
                (d, vals, fs)
            })
            .collect();
        let defaults = (0..r.varint().unwrap()).map(|_| (field(&mut r), r.lp().unwrap().to_vec())).collect();
        let children = (0..r.varint().unwrap()).map(|_| (r.u16().unwrap(), r.str().unwrap().to_string())).collect();
        // The optional trailing `presence` section.
        if !r.at_end() {
            for _ in 0..r.varint().unwrap() {
                let (number, byte, bit) = (r.varint().unwrap() as u32, r.varint().unwrap() as usize, r.u8().unwrap());
                fields.iter_mut().find(|f| f.number == number).expect("a presence entry of a field").presence = Some((byte, bit));
            }
        }
        r.end().unwrap();
        (id, D { layout: format!("sha256:{h}"), tpath, bucket, ordinal, key, fixed, fields, cases, defaults, children })
    }

    fn sv(j: Json) -> Value {
        crate::native::sv(&j)
    }

    /// A node value as stored from its wire form (spec section 6.3): each `string(n)` field of
    /// the descriptor's fixed fields comes as a varint length and its bytes, and gets its
    /// n bytes back with spaces (shown) or zeros (hidden, masked) after them.
    pub fn restore(d: &D, wire: &[u8]) -> Result<Vec<u8>, String> {
        let mut strs: Vec<&F> = d.fields.iter().filter(|f| !f.tail && matches!(f.ty, Type::String { .. })).collect();
        strs.sort_by_key(|f| f.offset);
        let mut out = Vec::with_capacity(wire.len() + strs.iter().map(|f| f.length).sum::<usize>());
        let mut r = Rd::new(wire);
        for f in strs {
            let gap = f.offset - out.len();
            out.extend_from_slice(r.take(gap).map_err(|_| "a value that ends before a fixed string")?);
            let k = r.varint().map_err(|_| "a value that ends inside a fixed string")? as usize;
            if k > f.length {
                return Err(format!("a trimmed length {k} above the field's {}", f.length));
            }
            out.extend_from_slice(r.take(k).map_err(|_| "a value that ends inside a fixed string")?);
            out.resize(f.offset + f.length, if f.shown == 1 { b' ' } else { 0 });
        }
        out.extend_from_slice(r.rest());
        if out.len() < d.fixed {
            return Err("a value that ends inside the fixed area".into());
        }
        Ok(out)
    }

    /// The JSON value of a field from a node's data.
    fn value(f: &F, data: &[u8], tails: &[&[u8]]) -> Value {
        if f.presence.is_some_and(|(i, b)| data[i] >> b & 1 == 0) {
            return Value::Null;
        }
        if f.tail {
            return json!(std::str::from_utf8(tails[f.offset]).unwrap());
        }
        sv(decode_value(&f.ty, f.scale, &data[f.offset..f.offset + f.length]).unwrap())
    }

    pub struct Node {
        depth: usize,
        parent: Option<String>,
        score: Option<f32>,
        hit: Option<String>,
        v: Map<String, Value>,
        ty_name: String,
        root_name: String,
        lists: Option<Vec<String>>,
    }

    /// One result's frames (DESCRIBE, ROWS, UNDESCRIBE, in order) to the JSON answer of the
    /// HTTP route: a node (with `tree`, its subtree) or a listing page.
    /// What a result answers: a GET, a LOOKUP of an index, a SEARCH.
    pub enum Kind {
        Get,
        Lookup(String),
        Search,
    }

    pub fn answer(frames: &[u8], descs: &mut HashMap<u64, D>, listing: bool) -> Value {
        answer_as(frames, descs, listing, Kind::Get)
    }

    pub enum Item {
        Node(Node),
        Entry(String, String),
    }

    /// One node (or a LOOKUP entry without one) of a ROWS frame or a CHANGE body.
    pub fn read_item(r: &mut Rd, descs: &HashMap<u64, D>, defaults: bool) -> Item {
        let id = r.varint().unwrap();
        if id == 0 {
            return Item::Entry(r.str().unwrap().to_string(), r.str().unwrap().to_string());
        }
        let d = descs.get(&id).expect("P10: a descriptor the client holds").clone();
        let depth = r.varint().unwrap() as usize;
        let comp = r.lp().unwrap().to_vec();
        let data = restore(&d, r.lp().unwrap()).expect("P13: a value that restores");
        // Section 7's copy: a hidden or masked fixed field's bytes are zeros in the restored
        // value (fixed strings travel trimmed, section 6.3).
        for f in d.fields.iter().filter(|f| !f.tail && f.shown != 1) {
            assert!(data[f.offset..f.offset + f.length].iter().all(|&b| b == 0), "field {} restored with its bytes", f.name);
        }
        // And so is its presence bit (section 7): it would tell whether the field has a value.
        for f in d.fields.iter().filter(|f| f.shown != 1) {
            if let Some((i, b)) = f.presence {
                assert_eq!(data[i] >> b & 1, 0, "field {}: the presence bit of a hidden or masked field is clear", f.name);
            }
        }
        let nf = r.u8().unwrap();
        let lists = (nf & 1 != 0).then(|| (0..r.varint().unwrap()).map(|_| d.children[&r.u16().unwrap()].clone()).collect::<Vec<_>>());
        let masks: HashMap<u32, String> =
            if nf & 2 != 0 { (0..r.varint().unwrap()).map(|_| (r.varint().unwrap() as u32, r.str().unwrap().to_string())).collect() } else { HashMap::new() };
        let mut n = node(&d, depth, &comp, &data, &masks, lists, defaults);
        if nf & 4 != 0 {
            n.parent = Some(r.str().unwrap().to_string());
        }
        if nf & 8 != 0 {
            n.score = Some(f32::from_bits(r.u32().unwrap()));
        }
        if nf & 16 != 0 {
            n.hit = Some(r.str().unwrap().to_string());
        }
        Item::Node(n)
    }

    /// A CHANGE body to the HTTP stream's JSON record.
    pub fn change(body: &[u8], descs: &HashMap<u64, D>) -> Value {
        let mut r = Rd::new(body);
        let cflags = r.u8().unwrap();
        let position = r.str().unwrap().to_string();
        let version = u64::from_be_bytes(r.take8());
        let op = ["", "insert", "replace", "delete"][r.u8().unwrap() as usize];
        let mut id = String::new();
        for _ in 0..16 {
            id.push_str(&format!("{:02x}", r.u8().unwrap()));
        }
        let parent = r.str().unwrap().to_string();
        let mut sides = vec![];
        for bit in [1u8, 2] {
            if cflags & bit != 0 {
                match read_item(&mut r, descs, false) {
                    Item::Node(n) => sides.push((bit, n)),
                    Item::Entry(..) => panic!("an entry in a change"),
                }
            }
        }
        if cflags & 4 != 0 {
            // Erased: the node's identity follows the parent (spec native-protocol.md 6.2).
            let path = r.str().unwrap().to_string();
            let ty = r.str().unwrap().to_string();
            let node_key: Value = serde_json::from_str(r.str().unwrap()).unwrap();
            r.end().unwrap();
            let collection = path.split('/').next().unwrap_or("").to_string();
            return json!({"key": id, "position": position, "collection": collection, "path": path, "type": ty,
                "node_key": node_key, "op": op, "version": crate::native::big(version), "layout": null, "erased": true});
        }
        r.end().unwrap();
        let n = &sides.last().expect("a side, or erased").1;
        let seg = n.v["path"].as_str().unwrap();
        let path = if parent.is_empty() { format!("{}/{seg}", n.root_name) } else { format!("{parent}/{}/{seg}", n.ty_name) };
        let mut rec = json!({"key": id, "position": position, "collection": n.root_name, "path": path, "type": n.ty_name,
            "node_key": n.v["key"], "op": op, "version": crate::native::big(version), "layout": n.v["layout"]});
        for (bit, s) in &sides {
            rec[if *bit == 1 { "before" } else { "after" }] = s.v["fields"].clone();
        }
        rec
    }

    /// The descriptors of a result that ends in an error: they went out before it, and a
    /// client keeps them.
    pub fn absorb(mut buf: &[u8], descs: &mut HashMap<u64, D>) {
        while let Some((f, used)) = parse(buf, 1 << 26).unwrap() {
            buf = &buf[used..];
            match f.op {
                op::DESCRIBE => {
                    let (id, d) = describe(&f.body);
                    descs.insert(id, d);
                }
                op::UNDESCRIBE => {
                    descs.remove(&Rd::new(&f.body).varint().unwrap());
                }
                _ => {}
            }
        }
    }

    pub fn answer_as(frames: &[u8], descs: &mut HashMap<u64, D>, listing: bool, kind: Kind) -> Value {
        let mut buf = frames;
        let (mut version, mut next, mut base) = (None, None, String::new());
        let mut nodes: Vec<Node> = vec![];
        let mut entries: Vec<(String, String)> = vec![];
        let mut order: Vec<Option<usize>> = vec![];
        let (mut asynchronous, mut tokens) = (None, None);
        let mut cuts: Map<String, Value> = Map::new();
        let mut done = false;
        while let Some((f, used)) = parse(buf, 1 << 26).unwrap() {
            buf = &buf[used..];
            match f.op {
                op::DESCRIBE => {
                    let (id, d) = describe(&f.body);
                    descs.insert(id, d);
                }
                op::UNDESCRIBE => {
                    let mut r = Rd::new(&f.body);
                    descs.remove(&r.varint().unwrap());
                }
                op::ROWS => {
                    let mut r = Rd::new(&f.body);
                    let flags = r.u8().unwrap();
                    if flags & 1 != 0 {
                        version = Some(u64::from_be_bytes(r.take8()));
                    }
                    if flags & 2 != 0 {
                        next = Some(r.str().unwrap().to_string());
                    }
                    if flags & 4 != 0 {
                        base = r.str().unwrap().to_string();
                    }
                    if flags & 8 != 0 {
                        let a = u64::from_be_bytes(r.take8());
                        asynchronous = Some((a, r.u8().unwrap() == 1));
                    }
                    if flags & 16 != 0 {
                        tokens = Some(u64::from_be_bytes(r.take8()));
                    }
                    if flags & 32 != 0 {
                        cuts.extend(r.map().unwrap().into_iter().map(|(a, b)| (a, Value::String(b))));
                    }
                    while !r.at_end() {
                        match read_item(&mut r, descs, true) {
                            Item::Node(n) => {
                                order.push(Some(nodes.len()));
                                nodes.push(n);
                            }
                            Item::Entry(record, hit) => {
                                order.push(None);
                                entries.push((record, hit));
                            }
                        }
                    }
                    done = f.flags & F_MORE == 0;
                }
                o => panic!("opcode {o:#04x} in a result"),
            }
        }
        assert!(done, "the result ended with a frame without the more bit");
        // Full paths: a depth-0 node under `base` (a root: its type path is the aggregate's
        // name), a deeper one under the nearest earlier node one level up (pre-order).
        let mut paths: Vec<String> = vec![];
        for n in &mut nodes {
            let seg = n.v["path"].as_str().unwrap().to_string();
            let p = if n.depth == 0 {
                let b = n.parent.clone().unwrap_or_else(|| base.clone());
                if b.is_empty() { format!("{}/{seg}", n.root_name) } else { format!("{b}/{}/{seg}", n.ty_name) }
            } else {
                format!("{}/{}/{seg}", paths[n.depth - 1], n.ty_name)
            };
            paths.truncate(n.depth);
            paths.push(p.clone());
            n.v.insert("path".into(), json!(p));
        }
        // The tree: each node into its parent's listing of its type; granted listings without
        // children as empty arrays.
        let attach = |parent: &mut (Map<String, Value>, Option<Vec<String>>), child: (Map<String, Value>, String)| {
            let kids = parent.0.entry("children").or_insert_with(|| Value::Object(Map::new()));
            kids.as_object_mut().unwrap().entry(child.1).or_insert_with(|| json!([])).as_array_mut().unwrap().push(Value::Object(child.0));
        };
        let open = |n: &Node| -> (Map<String, Value>, Option<Vec<String>>) {
            let mut v = n.v.clone();
            if let Some(l) = &n.lists
                && !l.is_empty()
            {
                v.insert("children".into(), Value::Object(l.iter().map(|t| (t.clone(), json!([]))).collect()));
            }
            (v, n.lists.clone())
        };
        let mut tops: Vec<Map<String, Value>> = vec![];
        type Open = ((Map<String, Value>, Option<Vec<String>>), String);
        let mut stack: Vec<Open> = vec![];
        for n in &nodes {
            while stack.len() > n.depth {
                let (done, tn) = stack.pop().unwrap();
                match stack.last_mut() {
                    Some(p) => attach(&mut p.0, (done.0, tn)),
                    None => tops.push(done.0),
                }
            }
            stack.push((open(n), n.ty_name.clone()));
        }
        while let Some((done, tn)) = stack.pop() {
            match stack.last_mut() {
                Some(p) => attach(&mut p.0, (done.0, tn)),
                None => tops.push(done.0),
            }
        }
        let version = version.map(crate::native::big);
        match &kind {
            Kind::Lookup(index) => {
                let mut tops = tops.into_iter();
                let mut entries = entries.into_iter();
                let results: Vec<Value> = order
                    .iter()
                    .map(|o| match o {
                        Some(i) => {
                            let root = Value::Object(tops.next().unwrap());
                            let rp = root["path"].clone();
                            json!({"path": nodes[*i].hit.clone().map(Value::from).unwrap_or(rp.clone()), "record": rp, "root": root})
                        }
                        None => {
                            let (record, hit) = entries.next().unwrap();
                            json!({"path": hit, "record": record})
                        }
                    })
                    .collect();
                let mut out = json!({"index": index, "results": results, "version": version});
                if let Some((a, pending)) = asynchronous {
                    out["async"] = json!(true);
                    out["applied_through"] = crate::native::big(a);
                    out["pending"] = json!(pending);
                }
                return out;
            }
            Kind::Search => {
                let results: Vec<Value> = tops
                    .into_iter()
                    .zip(&nodes)
                    .map(|(mut m, n)| {
                        m.insert("score".into(), json!(n.score.unwrap()));
                        Value::Object(m)
                    })
                    .collect();
                return json!({"results": results, "tokens": tokens.unwrap(), "version": version});
            }
            Kind::Get => {}
        }
        if listing {
            json!({"next": next, "nodes": tops, "version": version})
        } else {
            assert_eq!(tops.len(), 1, "a node read has one node at depth 0");
            let mut v = tops.pop().unwrap();
            if !cuts.is_empty() {
                v.insert("next".into(), Value::Object(cuts));
            }
            v.insert("version".into(), version.unwrap());
            Value::Object(v)
        }
    }

    fn node(d: &D, depth: usize, comp: &[u8], data: &[u8], masks: &HashMap<u32, String>, lists: Option<Vec<String>>, defaults: bool) -> Node {
        // The component: type code, bucket, key parts, ordinal (path-keys.md).
        let mut p = 2 + d.bucket;
        let mut key = Map::new();
        let mut seg_parts = vec![];
        for (name, t, desc) in &d.key {
            let part = oliviadb_core::typedkey::KeyPart { ty: oliviadb_schema::core::part_type(t).unwrap(), desc: *desc };
            let kv = oliviadb_core::typedkey::decode(comp, &mut p, &part).unwrap();
            key.insert(name.clone(), sv(key_json(t, &kv)));
            seg_parts.push(crate::native::keys::pct_encode(&key_text(t, &kv)));
        }
        let mut seg = seg_parts.join(",");
        if d.ordinal {
            let ord = &comp[p..comp.len() - 1];
            let h = crate::native::keys::hex(ord);
            seg.push('~');
            seg.push_str(&h);
            key.insert("~".into(), json!(h));
        } else {
            assert_eq!(p, comp.len(), "the component ends after its key parts");
        }
        // Tail fields: after the fixed area, each a varint length and its bytes.
        let mut tails: Vec<&[u8]> = vec![];
        let mut q = d.fixed;
        while q < data.len() {
            let n = oliviadb_core::codec::get_varint(data, &mut q).unwrap() as usize;
            tails.push(&data[q..q + n]);
            q += n;
        }
        let mut fields = Map::new();
        // Hidden and masked fields' bytes are zeros: only shown ones are decoded.
        let mut put = |f: &F| match f.shown {
            1 => {
                fields.insert(f.name.clone(), value(f, data, &tails));
            }
            2 => {
                fields.insert(f.name.clone(), json!(masks[&f.number]));
            }
            _ => {}
        };
        for f in &d.fields {
            put(f);
        }
        for (disc, vals, fs) in &d.cases {
            let df = d.fields.iter().find(|f| f.number == *disc).unwrap();
            let stored = std::str::from_utf8(&data[df.offset..df.offset + df.length]).unwrap().trim_end_matches(' ').to_string();
            if vals.contains(&stored) {
                for f in fs {
                    put(f);
                }
            }
        }
        for (f, bytes) in d.defaults.iter().filter(|_| defaults) {
            match f.shown {
                1 => {
                    // An empty default of a shown field: it is optional and absent (section 5).
                    let v = if bytes.is_empty() {
                        Value::Null
                    } else if f.tail {
                        json!("")
                    } else {
                        sv(decode_value(&f.ty, f.scale, bytes).unwrap())
                    };
                    fields.insert(f.name.clone(), v);
                }
                2 => {
                    fields.insert(f.name.clone(), json!(std::str::from_utf8(bytes).unwrap()));
                }
                _ => {}
            }
        }
        let ty_name = d.tpath.rsplit('/').next().unwrap().to_string();
        let mut v = Map::new();
        v.insert("fields".into(), Value::Object(fields));
        v.insert("key".into(), Value::Object(key));
        v.insert("layout".into(), json!(d.layout));
        v.insert("path".into(), json!(seg));
        v.insert("type".into(), json!(ty_name));
        let root_name = d.tpath.split('/').next().unwrap().to_string();
        Node { depth, v, ty_name, root_name, lists, parent: None, score: None, hit: None }
    }
}

#[cfg(test)]
mod tests {
    //! The row form against the JSON form (spec/native-protocol.md section 10): every read
    //! below, under every profile, decoded by the reference decoder (`decode`, written from
    //! the spec) equals the HTTP route's JSON answer; with a small frame size the results span
    //! frames, and with a small descriptor cap descriptors are evicted (UNDESCRIBE) and sent
    //! again. Never leak: no hidden or masked field's stored bytes occur in any answer.

    use super::*;
    use crate::auth::{AuthConfig, Caller};
    use crate::{AccessProfiles, App, MemoryOnly};
    use oliviadb_mcp::{Core, Identity, Profile};
    use oliviadb_memory::{Config, Memory};

    const V1: &str = r#"schema r version 1
aggregate Doc {
  key id: string(8)
  history 1h
  1 s: string(40) pii(name)
  2 b: bytes(4)
  3 n: int64
  4 dec: decimal(9,3)
  5 ts: timestamp
  6 e: enum { red = "R", green = "GR" }
  7 t: text
  8 secret: string(24)
  child Line [posted: timestamp desc, seq: int32] duplicate { 1 qty: int16 2 memo: string(20) }
  child Note ordered { 1 text: text }
  child Sub [k: string(6)] unique {
    1 v: int16
    child Leaf [l: int16] unique { 1 w: int16 }
  }
  child Var [k: int32] unique {
    1 kind: enum { a = "A", b = "B" }
    variant on kind {
      a { 2 x: int16 }
      b { 3 y: string(3) }
    }
  }
}
index line_by_memo on Doc/Line(memo)
index doc_by_secret on Doc(secret) unique async
profile all for service "all" {
  lookup line_by_memo -> Doc
  lookup doc_by_secret -> Doc
  search Doc by text budget 4000 tokens
  watch Doc/**
  get Doc/{id}/**
  list Doc limit 100
  list Doc/{id}/Line
  list Doc/{id}/Note
  list Doc/{id}/Sub
  list Doc/{id}/Sub/{k}/Leaf
  list Doc/{id}/Var
  insert Doc
  insert Doc/{id}/Line
  insert Doc/{id}/Note
  insert Doc/{id}/Sub
  insert Doc/{id}/Sub/{k}/Leaf
  insert Doc/{id}/Var
}
profile masked for service "masked" {
  lookup line_by_memo -> Doc
  search Doc by text budget 300 tokens
  watch Doc/**
  pii masked
  mask Doc.b partial(2)
  mask Doc.t redact
  mask Doc.e token
  get Doc/{id}/** except Doc.secret
  list Doc limit 100
  list Doc/{id}/Line
  list Doc/{id}/Sub
  list Doc/{id}/Sub/{k}/Leaf
}
profile some for service "some" {
  lookup line_by_memo -> Doc
  search Doc by text budget 4000 tokens
  watch Doc/** fields(s, dec, ts)
  rows Doc/Var where kind = "a"
  get Doc/{id}/** fields(s, dec, ts)
  list Doc limit 100 fields(s, dec, ts)
  list Doc/{id}/Var
  list Doc/{id}/Line
}
"#;

    const PATHS: &str = r#"
profile paths for service "paths" {
  lookup line_by_memo -> Doc
}
"#;

    fn caller(p: &str) -> Caller {
        Caller {
            key_id: None,
            identity: Identity { tenant: "t1".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        }
    }

    fn app(mem: &Arc<Memory>, schema: &str) -> App {
        let schema = format!("{schema}{PATHS}");
        App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(&schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap()
    }

    /// Every read of the list under every profile: rows decoded equal JSON. Returns the bytes
    /// of every row-form answer.
    fn compare(app: &App, max_frame: u32, cap: usize) -> HashMap<&'static str, Vec<u8>> {
        let reads: &[(&str, &[(&str, &str)])] = &[
            ("Doc/D0", &[]),
            ("Doc/D1", &[]),
            ("Doc/D0", &[("tree", "true")]),
            ("Doc/D0", &[("tree", "true"), ("each", "1")]),
            ("Doc/D0", &[("tree", "true"), ("each", "2")]),
            ("Doc/D0", &[("tree", "true"), ("depth", "0")]),
            ("Doc/D0", &[("tree", "true"), ("depth", "1")]),
            ("Doc/D0", &[("tree", "true"), ("depth", "1"), ("each", "2")]),
            ("Doc/D2", &[("tree", "true")]),
            ("Doc/D0/Sub/s1", &[("tree", "true")]),
            ("Doc/D0/Line", &[]),
            ("Doc/D0/Line", &[("limit", "2")]),
            ("Doc/D0/Note", &[]),
            ("Doc/D0/Var", &[]),
            ("Doc/D0/Sub", &[]),
            ("Doc", &[("limit", "2")]),
            ("Doc", &[("limit", "2"), ("after", "D1")]),
            ("Doc", &[]),
        ];
        let mut by: HashMap<&'static str, Vec<u8>> = HashMap::new();
        for p in ["all", "masked", "some", "paths"] {
            let mut all = vec![];
            let c = caller(p);
            // One connection per profile: its descriptors and the client's.
            let descs = Mutex::new(Descs::new(cap));
            let mut held: HashMap<u64, decode::D> = HashMap::new();
            // LOOKUP and SEARCH (spec section 6.1), and the change stream (6.2).
            let lookups: &[(&str, &str)] = &[("line_by_memo", "m0"), ("line_by_memo", "m1"), ("line_by_memo", "zz"), ("doc_by_secret", "HIDDEN-SECRET-1")];
            for (ix, key) in lookups {
                let q: BTreeMap<String, String> = [("key".to_string(), key.to_string())].into_iter().collect();
                let json = crate::native::handle_reply(app, &c, "GET", &format!("/v1/lookup/{ix}"), &q, b"").unwrap();
                let mut frames = vec![];
                let mut emit = |f: Vec<u8>| {
                    frames.extend_from_slice(&f);
                    true
                };
                let mut out = RowsOut::new(9, &descs, max_frame, &mut emit);
                let r = crate::native::lookup_rows(app, &c, ix, &q, &mut out);
                out.release();
                drop(out);
                match (json, r) {
                    (Ok((_, rep)), Ok(())) => assert_eq!(
                        decode::answer_as(&frames, &mut held, false, decode::Kind::Lookup(ix.to_string())),
                        rep.into_value(),
                        "{p} lookup {ix} {key}"
                    ),
                    (Err(a), Err(b)) => assert_eq!((a.status, a.detail), (b.status, b.detail), "{p} lookup {ix}"),
                    (a, b) => panic!("{p} lookup {ix}: JSON {:?}, rows {:?}", a.map(|x| x.0), b),
                }
                all.extend_from_slice(&frames);
            }
            for query in ["payment secret", "first", "Name-PII-1 TEXT-SECRET-2"] {
                let body = json!({"query": query}).to_string();
                let json = crate::native::handle_reply(app, &c, "POST", "/v1/search/Doc", &BTreeMap::new(), body.as_bytes()).unwrap();
                let mut frames = vec![];
                let mut emit = |f: Vec<u8>| {
                    frames.extend_from_slice(&f);
                    true
                };
                let mut out = RowsOut::new(9, &descs, max_frame, &mut emit);
                let r = crate::native::search_rows(app, &c, "Doc", body.as_bytes(), &mut out);
                out.release();
                drop(out);
                match (json, r) {
                    (Ok((_, rep)), Ok(())) => {
                        assert_eq!(decode::answer_as(&frames, &mut held, false, decode::Kind::Search), rep.into_value(), "{p} search {query}")
                    }
                    (Err(a), Err(b)) => assert_eq!((a.status, a.detail), (b.status, b.detail), "{p} search {query}"),
                    (a, b) => panic!("{p} search {query}: JSON {:?}, rows {:?}", a.map(|x| x.0), b),
                }
                all.extend_from_slice(&frames);
            }
            let native = app.native.clone().unwrap();
            let paths = vec!["Doc".to_string()];
            match native.changes(app, &c, &paths, "start", 1000) {
                Ok((recs, _)) => {
                    let mut frames = vec![];
                    let mut emit = |f: Vec<u8>| {
                        frames.extend_from_slice(&f);
                        true
                    };
                    let mut out = RowsOut::new(9, &descs, max_frame, &mut emit);
                    let (bodies, _) = native.changes_rows(app, &c, &paths, "start", 1000, &mut out).unwrap();
                    out.release();
                    drop(out);
                    // The descriptors first, then the records.
                    let mut buf = &frames[..];
                    while let Some((f, used)) = crate::wire::parse(buf, 1 << 26).unwrap() {
                        buf = &buf[used..];
                        match f.op {
                            op::DESCRIBE => {
                                let (id, d) = decode::describe(&f.body);
                                held.insert(id, d);
                            }
                            op::UNDESCRIBE => {
                                held.remove(&wire::Rd::new(&f.body).varint().unwrap());
                            }
                            o => panic!("{o:#04x} before the changes"),
                        }
                    }
                    let got: Vec<Value> = bodies.iter().map(|b| decode::change(b, &held)).collect();
                    assert_eq!(got, recs, "{p} changes");
                    assert!(!recs.is_empty() || p == "paths");
                    all.extend_from_slice(&frames);
                    for b in &bodies {
                        all.extend_from_slice(b);
                    }
                }
                Err(e) => {
                    assert!(native.changes_rows(app, &c, &paths, "start", 1000, &mut RowsOut::new(9, &descs, max_frame, &mut |_| true)).is_err(), "{p}: {e:?}")
                }
            }
            if p == "paths" {
                by.insert(p, std::mem::take(&mut all));
                continue;
            }
            for (path, q) in reads {
                let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
                let json = crate::native::handle_reply(app, &c, "GET", &format!("/v1/aggregates/{path}"), &q, b"").unwrap();
                let mut frames = vec![];
                let mut emit = |f: Vec<u8>| {
                    frames.extend_from_slice(&f);
                    true
                };
                let mut out = RowsOut::new(9, &descs, max_frame, &mut emit);
                let r = crate::native::get_rows(app, &c, path, &q, &mut out);
                out.release();
                drop(out);
                match (json, r) {
                    (Ok((_, rep)), Ok(())) => {
                        let want = rep.into_value();
                        let got = decode::answer(&frames, &mut held, !path.split('/').count().is_multiple_of(2));
                        assert_eq!(got, want, "{p} {path} {q:?}");
                    }
                    (Err(a), Err(b)) => assert_eq!((a.status, a.detail), (b.status, b.detail), "{p} {path} {q:?}"),
                    (a, b) => panic!("{p} {path} {q:?}: JSON {:?}, rows {:?}", a.map(|x| x.0), b),
                }
                all.extend_from_slice(&frames);
            }
            by.insert(p, std::mem::take(&mut all));
            // A result that needs more descriptors than the cap holds them all while it runs;
            // the excess goes when the next one is needed. With a small cap, descriptors were
            // evicted and sent again.
            let ds = descs.lock().unwrap();
            if cap < 6 {
                assert!(ds.issued() > ds.held() as u64, "{p}: evicted and sent again");
            } else {
                assert_eq!(ds.issued(), ds.held() as u64, "{p}: each sent once");
            }
        }
        by
    }

    const EXPIRING: &str = r#"schema x version 1
aggregate Tok {
  key id: string(4)
  1 until: timestamp optional
  2 code: string(16)
  expires at until
  child Ev [id: string(4)] unique { 1 until: timestamp optional 2 code: string(16) expires at until }
  child Sub [id: string(4)] unique { 1 code: string(16) }
}
index tok_by_code on Tok(code) unique
aggregate Hold { key id: string(4) 1 sub: ref Tok/Sub on delete restrict }
profile all for service "all" {
  lookup tok_by_code -> Tok
  search Tok by text budget 4000 tokens
  watch Tok/**
  get Tok/{id}/**
  list Tok limit 100
  list Tok/{id}/Ev
  list Tok/{id}/Sub
  insert Tok
  insert Tok/{id}/Ev
  insert Tok/{id}/Sub
  insert Hold
}
"#;

    /// spec/schema.md 4.12: an expired node is not there for a read, removed or not, and
    /// neither is what is under it. So both forms answer the same, and no answer holds the
    /// code of an expired node (each contains `GONE`).
    #[test]
    fn expired_nodes_are_in_neither_form() {
        let d = std::env::temp_dir().join(format!("oliviadb-rows-expired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-11"))).unwrap());
        let app = App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(EXPIRING).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap();
        let native = app.native.clone().unwrap();
        let c = caller("all");
        let at = |s: &str| oliviadb_schema::codec::parse_timestamp(s).unwrap();
        native.set_expiry_clock_us(at("2030-01-01T00:00:00.000000Z"));
        let soon = "2030-01-01T00:00:01.000000Z";
        let insert = |path: &str, fields: Value| {
            let body = json!({"fields": fields}).to_string();
            let r = crate::native::handle_reply(&app, &c, "POST", &format!("/v1/aggregates/{path}"), &BTreeMap::new(), body.as_bytes());
            let (st, rep) = r.unwrap().unwrap_or_else(|e| panic!("{path}: {}", e.detail));
            assert_eq!(st, 201, "{path}: {}", rep.into_value());
        };
        // T1 and T2 expire; a delete rule blocks the removal of T1. T3 is live with an expired child.
        insert("Tok/T1", json!({"until": soon, "code": "GONE-T1 word"}));
        insert("Tok/T1/Sub/s1", json!({"code": "GONE-T1-SUB word"}));
        insert("Hold/H1", json!({"sub": "T1/s1"}));
        insert("Tok/T2", json!({"until": soon, "code": "GONE-T2 word"}));
        insert("Tok/T3", json!({"code": "live-T3 word"}));
        insert("Tok/T3/Ev/e1", json!({"until": soon, "code": "GONE-E1 word"}));
        insert("Tok/T3/Ev/e2", json!({"code": "live-E2 word"}));
        insert("Tok/T3/Sub/s3", json!({"code": "live-S3 word"}));
        native.set_expiry_clock_us(at("2030-01-01T00:00:10.000000Z"));
        let same = || {
            let descs = Mutex::new(Descs::new(64));
            let mut held: HashMap<u64, decode::D> = HashMap::new();
            let tree: &[(&str, &str)] = &[("tree", "true")];
            let reads: &[(&str, &[(&str, &str)])] = &[
                ("Tok/T1", &[]),
                ("Tok/T1", tree),
                ("Tok/T1/Sub", &[]),
                ("Tok/T1/Sub/s1", &[]),
                ("Tok/T2", &[]),
                ("Tok", &[]),
                ("Tok", &[("limit", "1")]),
                ("Tok/T3", tree),
                ("Tok/T3", &[("tree", "true"), ("each", "1")]),
                ("Tok/T3/Ev", &[]),
                ("Tok/T3/Ev/e1", &[]),
            ];
            for (path, q) in reads {
                let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
                let json = crate::native::handle_reply(&app, &c, "GET", &format!("/v1/aggregates/{path}"), &q, b"").unwrap();
                let mut frames = vec![];
                let mut emit = |f: Vec<u8>| {
                    frames.extend_from_slice(&f);
                    true
                };
                let mut out = RowsOut::new(9, &descs, 1 << 20, &mut emit);
                let r = crate::native::get_rows(&app, &c, path, &q, &mut out);
                out.release();
                drop(out);
                assert!(!frames.windows(4).any(|w| w == b"GONE"), "{path} {q:?}: rows hold an expired node");
                match (json, r) {
                    (Ok((_, rep)), Ok(())) => {
                        let want = rep.into_value();
                        assert!(!want.to_string().contains("GONE"), "{path}: {want}");
                        assert_eq!(decode::answer(&frames, &mut held, !path.split('/').count().is_multiple_of(2)), want, "{path} {q:?}");
                    }
                    (Err(a), Err(b)) => {
                        decode::absorb(&frames, &mut held);
                        assert_eq!((a.status, a.detail), (b.status, b.detail), "{path} {q:?}");
                    }
                    (a, b) => panic!("{path} {q:?}: JSON {:?}, rows {:?}", a.map(|x| x.1.into_value()), b),
                }
            }
            for key in ["GONE-T1 word", "GONE-T2 word", "live-T3 word"] {
                let q: BTreeMap<String, String> = [("key".to_string(), key.to_string())].into_iter().collect();
                let json = crate::native::handle_reply(&app, &c, "GET", "/v1/lookup/tok_by_code", &q, b"").unwrap();
                let mut frames = vec![];
                let mut emit = |f: Vec<u8>| {
                    frames.extend_from_slice(&f);
                    true
                };
                let mut out = RowsOut::new(9, &descs, 1 << 20, &mut emit);
                let r = crate::native::lookup_rows(&app, &c, "tok_by_code", &q, &mut out);
                out.release();
                drop(out);
                assert!(key.starts_with("live") || !frames.windows(4).any(|w| w == b"GONE"), "lookup {key}");
                match (json, r) {
                    (Ok((_, rep)), Ok(())) => {
                        assert_eq!(decode::answer_as(&frames, &mut held, false, decode::Kind::Lookup("tok_by_code".into())), rep.into_value(), "lookup {key}")
                    }
                    (Err(a), Err(b)) => {
                        decode::absorb(&frames, &mut held);
                        assert_eq!((a.status, a.detail), (b.status, b.detail), "lookup {key}");
                    }
                    (a, b) => panic!("lookup {key}: JSON {:?}, rows {:?}", a.map(|x| x.1.into_value()), b),
                }
            }
            let body = json!({"query": "word"}).to_string();
            let json = crate::native::handle_reply(&app, &c, "POST", "/v1/search/Tok", &BTreeMap::new(), body.as_bytes()).unwrap().unwrap().1.into_value();
            assert!(!json.to_string().contains("GONE"), "{json}");
            let mut frames = vec![];
            let mut emit = |f: Vec<u8>| {
                frames.extend_from_slice(&f);
                true
            };
            let mut out = RowsOut::new(9, &descs, 1 << 20, &mut emit);
            crate::native::search_rows(&app, &c, "Tok", body.as_bytes(), &mut out).unwrap();
            out.release();
            drop(out);
            assert_eq!(decode::answer_as(&frames, &mut held, false, decode::Kind::Search), json);
        };
        same();
        // The sweep removes what it may: T1 stays, held by its delete rule.
        native.maintain().unwrap();
        same();
    }

    /// Spec section 6.3: the trimmed form restores the stored value byte for byte, shown
    /// strings with their spaces and hidden or masked ones as zeros; a length above n or a
    /// value cut short does not restore.
    #[test]
    fn trimmed_strings_restore_exactly() {
        use crate::wire::Rd;
        use decode::{D, F, restore};
        use oliviadb_schema::ir::Type;
        let f = |number: u32, offset: usize, length: usize, string: bool, shown: u8| F {
            number,
            name: format!("f{number}"),
            ty: if string { Type::String { len: length as u32, collation: None, chars: false } } else { Type::Bytes(length as u32) },
            tail: false,
            offset,
            length,
            scale: 0,
            shown,
            presence: None,
        };
        let d = D {
            layout: String::new(),
            tpath: String::new(),
            bucket: 0,
            ordinal: false,
            key: vec![],
            fixed: 16,
            fields: vec![f(2, 6, 4, false, 1), f(1, 0, 6, true, 1), f(3, 10, 6, true, 0)],
            cases: vec![],
            defaults: vec![],
            children: HashMap::new(),
        };
        // "ab" padded to 6, 4 bytes, a hidden string (zeros), then a tail entry.
        let stored = [b"ab    ".as_slice(), &[1, 2, 0x20, 0x20], &[0; 6], &[3, b'x', b'y', b'z']].concat();
        let strs = vec![(0, 6, true), (10, 6, false)];
        let mut wire = vec![];
        put_trimmed(&mut wire, &stored, &strs).unwrap();
        let mut r = Rd::new(&wire);
        let body = r.lp().unwrap();
        assert_eq!(body, [&[2, b'a', b'b'][..], &[1, 2, 0x20, 0x20], &[0], &[3, b'x', b'y', b'z']].concat());
        assert_eq!(restore(&d, body).unwrap(), stored);
        // Only spaces are pad: a trailing zero byte of a shown string is text.
        let z = [b"ab\0   ".as_slice(), &[1, 2, 3, 4], &[0; 6]].concat();
        let mut w = vec![];
        put_trimmed(&mut w, &z, &strs).unwrap();
        assert_eq!(restore(&d, Rd::new(&w).lp().unwrap()).unwrap(), z);
        assert!(restore(&d, &[7, b'a']).is_err(), "a length above n");
        assert!(restore(&d, &[2, b'a', b'b', 1, 2]).is_err(), "cut inside the fixed area");
    }

    #[test]
    fn rows_decode_to_the_json_answer_and_leak_nothing() {
        let dir = std::env::temp_dir().join(format!("oliviadb-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-8"))).unwrap());
        let a1 = app(&mem, V1);
        let none = BTreeMap::new();
        let all = caller("all");
        let post = |a: &App, path: &str, body: Value| {
            let (st, _) = handle_reply(a, &all, "POST", path, &none, body.to_string().as_bytes()).unwrap().unwrap_or_else(|e| panic!("{path}: {e:?}"));
            assert_eq!(st, 201, "{path}");
        };
        for i in 0..3 {
            post(
                &a1,
                &format!("/v1/aggregates/Doc/D{i}"),
                json!({"fields": {
                "s": format!("Name-PII-{i}"), "b": "c0ffee01", "n": -9007199254740993i64 + i, "dec": "-12.345",
                "ts": "2026-12-02T10:11:12.5Z", "e": "green", "t": format!("TEXT-SECRET-{i} line\nbreak"), "secret": format!("HIDDEN-SECRET-{i}")}}),
            );
        }
        for (j, ts) in ["2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z", "2026-03-01T00:00:00Z"].iter().enumerate() {
            post(&a1, &format!("/v1/aggregates/Doc/D0/Line/{},{j}", keys::pct_encode(ts)), json!({"fields": {"qty": j, "memo": format!("m{j}")}}));
        }
        post(&a1, "/v1/aggregates/Doc/D0/Note", json!({"fields": {"text": "first"}}));
        post(&a1, "/v1/aggregates/Doc/D0/Note", json!({"fields": {"text": "second"}}));
        for k in ["s1", "s2"] {
            post(&a1, &format!("/v1/aggregates/Doc/D0/Sub/{k}"), json!({"fields": {"v": 1}}));
            for l in 1..=3 {
                post(&a1, &format!("/v1/aggregates/Doc/D0/Sub/{k}/Leaf/{l}"), json!({"fields": {"w": l}}));
            }
        }
        post(&a1, "/v1/aggregates/Doc/D0/Var/1", json!({"fields": {"kind": "a", "x": -3}}));
        post(&a1, "/v1/aggregates/Doc/D0/Var/2", json!({"fields": {"kind": "b", "y": "zz"}}));
        post(&a1, "/v1/aggregates/Doc/D2/Sub/s9", json!({"fields": {"v": 9}}));
        for (frame, cap) in [(1 << 20, 4096), (4096, 2)] {
            let by = compare(&a1, frame, cap);
            let bytes = by["all"].clone();
            // Never leak: the masked profile's hidden and masked fields' stored values.
            let masked = {
                let descs = Mutex::new(Descs::new(cap));
                let mut frames = vec![];
                let mut emit = |f: Vec<u8>| {
                    frames.extend_from_slice(&f);
                    true
                };
                let mut out = RowsOut::new(1, &descs, frame, &mut emit);
                let q: BTreeMap<String, String> = [("tree".to_string(), "true".to_string())].into_iter().collect();
                for d in ["Doc/D0", "Doc/D1", "Doc/D2"] {
                    crate::native::get_rows(&a1, &caller("masked"), d, &q, &mut out).unwrap();
                }
                out.release();
                drop(out);
                frames
            };
            let has = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
            // The masked profile's every answer (GET trees, listings, lookups, searches, change
            // records) and its tree reads here; the other profiles' hidden fields likewise.
            let masked = [masked, by["masked"].clone()].concat();
            for i in 0..3 {
                for marker in [format!("HIDDEN-SECRET-{i}"), format!("TEXT-SECRET-{i}"), format!("Name-PII-{i}")] {
                    assert!(!has(&masked, marker.as_bytes()), "{marker} leaked to the masked profile");
                    assert!(!has(&by["paths"], marker.as_bytes()), "{marker} leaked to the paths profile");
                }
                for marker in [format!("HIDDEN-SECRET-{i}"), format!("TEXT-SECRET-{i}")] {
                    assert!(!has(&by["some"], marker.as_bytes()), "{marker} leaked to the profile some");
                }
            }
            assert!(!has(&masked, &[0xc0, 0xff, 0xee, 0x01]), "masked bytes leaked");
            assert!(has(&bytes, b"HIDDEN-SECRET-0"), "the profile all sees the field (the check can find it)");
            // Fixed strings travel trimmed (spec section 6.3): no pad blanks after the text.
            assert!(!has(&bytes, b"Name-PII-0 ") && !has(&bytes, b"HIDDEN-SECRET-0 "), "pad blanks on the wire");
        }
        // A later version: nodes written with version 1 read with the defaults of new fields.
        let v2 = V1
            .replace("version 1", "version 2")
            .replace("  8 secret: string(24)\n", "  8 secret: string(24)\n  9 extra: int32\n  10 when: date\n  11 note2: text\n");
        let a2 = app(&mem, &v2);
        compare(&a2, 1 << 20, 4096);
        drop((a1, a2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod frame_length_tests {
    use super::*;

    const MAX_FRAME: u32 = 4096;

    /// The frames of a result of `entries` path entries under a base of `base` bytes, with
    /// `cuts` cut listings, on a connection of `max_frame` 4096.
    fn frames(entries: usize, base: usize, cuts: usize) -> Vec<Vec<u8>> {
        let descs = Mutex::new(Descs::new(16));
        let mut frames = vec![];
        let mut emit = |f: Vec<u8>| {
            frames.push(f);
            true
        };
        let mut out = RowsOut::new(9, &descs, MAX_FRAME, &mut emit);
        out.base("b".repeat(base));
        for _ in 0..entries {
            out.path_entry(&"r".repeat(100), &"h".repeat(100));
        }
        for i in 0..cuts {
            out.cut(format!("listing-{i:04}-{}", "l".repeat(40)), "n".repeat(20));
        }
        out.tokens = Some(1);
        assert!(out.finish(Some(1), Some(&"x".repeat(200))));
        frames
    }

    /// OliviaDB/oliviadb#968: no frame of a result is longer than the `max_frame` announced
    /// (spec native-protocol.md 2, "The largest frame"), whatever the last frame's head and
    /// the base of the first one hold.
    #[test]
    fn no_frame_of_a_result_is_longer_than_max_frame() {
        for entries in 0..60 {
            for (base, cuts) in [(0, 0), (500, 0), (0, 30), (500, 30)] {
                for f in frames(entries, base, cuts) {
                    assert!(f.len() <= MAX_FRAME as usize, "{entries} entries, base {base}, {cuts} cuts: a frame of {} bytes", f.len());
                }
            }
        }
    }
}
