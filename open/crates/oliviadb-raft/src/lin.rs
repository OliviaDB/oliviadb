// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! A linearizability checker for histories of a key-value store with puts and gets.
//!
//! A history is linearizable when every operation can be given a point between its call
//! and its return such that the operations, in that order, are a correct sequential run
//! (M. Herlihy and J. Wing, "Linearizability: A Correctness Condition for Concurrent
//! Objects", ACM TOPLAS 12(3), 1990, section 2). Linearizability is local (section 3.1,
//! Theorem 1): a history is linearizable exactly when its restriction to each object is,
//! so each key is checked alone as a register.
//!
//! The search is Wing and Gong's ("Testing and Verifying Concurrent Objects", JPDC 17,
//! 1993) with the memoisation of linearized sets and states that G. Lowe added ("Testing
//! for Linearizability", Concurrency and Computation 29(4), 2017), the algorithm the
//! Porcupine checker uses.
//!
//! An operation whose outcome is unknown (the client gave up waiting) has no return; it
//! may take effect at any point after its call or not at all, so it is placed as returning
//! after everything else. A get without a result says nothing and is left out by the
//! caller.

use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Put {
        key: u64,
        value: u64,
    },
    /// `value`: what the get returned (`None`: the key was absent).
    Get {
        key: u64,
        value: Option<u64>,
    },
}

impl Op {
    pub fn key(&self) -> u64 {
        match *self {
            Op::Put { key, .. } | Op::Get { key, .. } => key,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub client: u64,
    pub call: u64,
    /// `None`: unknown outcome (a put whose client timed out).
    pub ret: Option<u64>,
    pub op: Op,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Linearizable,
    /// No order exists for the operations on `key`.
    Violation {
        key: u64,
        ops: Vec<Event>,
    },
    /// The search went over its budget on `key`.
    Inconclusive {
        key: u64,
    },
}

/// Checks the history, giving each key at most `budget` search steps.
pub fn check(history: &[Event], budget: u64) -> Outcome {
    let mut by_key: BTreeMap<u64, Vec<Event>> = BTreeMap::new();
    for e in reduce(history) {
        by_key.entry(e.op.key()).or_default().push(e);
    }
    for (key, ops) in by_key {
        match check_register(&ops, budget) {
            Some(true) => {}
            Some(false) => return Outcome::Violation { key, ops },
            None => return Outcome::Inconclusive { key },
        }
    }
    Outcome::Linearizable
}

/// Bounds the puts of unknown outcome when every put on a key writes a distinct value (so a
/// get names the put it saw). Both steps keep the verdict:
///
/// * a put nobody saw is dropped: in a linearization, the gets between it and the next put
///   would have to return its value, so there are none, and removing it leaves a valid
///   order; conversely it can always be added back as the last operation;
/// * a put that was seen takes effect before the earliest return of a get that saw it, so
///   it may be given that return.
///
/// Without this every unknown put stays concurrent with all later operations and the
/// search grows with 2^(unknown puts).
fn reduce(history: &[Event]) -> Vec<Event> {
    let mut writes: BTreeMap<(u64, u64), usize> = BTreeMap::new();
    let mut seen: BTreeMap<(u64, u64), u64> = BTreeMap::new();
    for e in history {
        match e.op {
            Op::Put { key, value } => *writes.entry((key, value)).or_default() += 1,
            Op::Get { key, value: Some(v) } => {
                let r = e.ret.unwrap_or(u64::MAX);
                let s = seen.entry((key, v)).or_insert(r);
                *s = (*s).min(r);
            }
            Op::Get { value: None, .. } => {}
        }
    }
    let mut unique: BTreeMap<u64, bool> = BTreeMap::new();
    for (&(key, _), &n) in &writes {
        *unique.entry(key).or_insert(true) &= n == 1;
    }
    history
        .iter()
        .filter_map(|e| match (e.op, e.ret) {
            (Op::Put { key, value }, None) if unique[&key] => seen.get(&(key, value)).map(|&r| Event { ret: Some(r.max(e.call)), ..*e }),
            _ => Some(*e),
        })
        .collect()
}

/// The sequential specification of one register: a put always succeeds and sets it, a get
/// must return what is there.
fn step(state: Option<u64>, op: &Op) -> Option<Option<u64>> {
    match *op {
        Op::Put { value, .. } => Some(Some(value)),
        Op::Get { value, .. } => (value == state).then_some(state),
    }
}

const HEAD: usize = 0;
const NIL: usize = usize::MAX;

/// `Some(linearizable)`, or `None` when over budget.
fn check_register(ops: &[Event], budget: u64) -> Option<bool> {
    // Entries 1..: one call and one return per operation, sorted by time; at equal times a
    // call comes first, so operations that touch at an instant count as concurrent (real-time
    // order needs a return strictly before a call).
    let mut ev: Vec<(u64, u8, usize)> = Vec::with_capacity(ops.len() * 2);
    for (i, o) in ops.iter().enumerate() {
        ev.push((o.call, 0, i));
        ev.push((o.ret.unwrap_or(u64::MAX), 1, i));
    }
    ev.sort();
    let n = ev.len() + 1;
    let mut is_call = vec![false; n];
    let mut op_of = vec![0usize; n];
    let mut ret_of_op = vec![0usize; ops.len()];
    for (k, &(_, kind, i)) in ev.iter().enumerate() {
        let id = k + 1;
        is_call[id] = kind == 0;
        op_of[id] = i;
        if kind == 1 {
            ret_of_op[i] = id;
        }
    }
    let mut next: Vec<usize> = (0..n).map(|i| if i + 1 < n { i + 1 } else { NIL }).collect();
    let mut prev: Vec<usize> = (0..n).map(|i| if i == 0 { NIL } else { i - 1 }).collect();

    let words = ops.len().div_ceil(64);
    let mut linearized = vec![0u64; words];
    let mut cache: HashSet<(Vec<u64>, Option<u64>)> = HashSet::new();
    let mut stack: Vec<(usize, Option<u64>)> = Vec::new();
    let mut state: Option<u64> = None;
    let mut entry = next[HEAD];
    let mut steps = 0u64;

    let lift = |next: &mut Vec<usize>, prev: &mut Vec<usize>, e: usize, r: usize| {
        for x in [e, r] {
            let (p, nx) = (prev[x], next[x]);
            next[p] = nx;
            if nx != NIL {
                prev[nx] = p;
            }
        }
    };
    let unlift = |next: &mut Vec<usize>, prev: &mut Vec<usize>, e: usize, r: usize| {
        for x in [r, e] {
            let (p, nx) = (prev[x], next[x]);
            next[p] = x;
            if nx != NIL {
                prev[nx] = x;
            }
        }
    };

    loop {
        if next[HEAD] == NIL {
            return Some(true);
        }
        steps += 1;
        if steps > budget {
            return None;
        }
        debug_assert!(entry != NIL, "a return always follows the calls still in the list");
        let i = op_of[entry];
        if is_call[entry] {
            if let Some(ns) = step(state, &ops[i].op) {
                linearized[i / 64] |= 1 << (i % 64);
                if cache.insert((linearized.clone(), ns)) {
                    stack.push((entry, state));
                    state = ns;
                    lift(&mut next, &mut prev, entry, ret_of_op[i]);
                    entry = next[HEAD];
                    continue;
                }
                linearized[i / 64] &= !(1 << (i % 64));
            }
            entry = next[entry];
        } else {
            // The return of an operation not yet linearized: undo the last choice.
            let Some((e, s)) = stack.pop() else { return Some(false) };
            let j = op_of[e];
            linearized[j / 64] &= !(1 << (j % 64));
            state = s;
            unlift(&mut next, &mut prev, e, ret_of_op[j]);
            entry = next[e];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(client: u64, call: u64, ret: Option<u64>, value: u64) -> Event {
        Event { client, call, ret, op: Op::Put { key: 1, value } }
    }
    fn get(client: u64, call: u64, ret: u64, value: Option<u64>) -> Event {
        Event { client, call, ret: Some(ret), op: Op::Get { key: 1, value } }
    }

    // The expected verdicts follow from the definition (Herlihy and Wing, section 2): each
    // case states why.

    #[test]
    fn sequential_run_is_linearizable() {
        let h = [get(1, 0, 1, None), put(1, 2, Some(3), 7), get(1, 4, 5, Some(7))];
        assert_eq!(check(&h, 1 << 20), Outcome::Linearizable);
    }

    #[test]
    fn stale_read_after_a_completed_put_is_not() {
        // The put returned before the get was called, so the get must see 7.
        let h = [put(1, 0, Some(1), 7), get(2, 2, 3, None)];
        assert!(matches!(check(&h, 1 << 20), Outcome::Violation { key: 1, .. }));
    }

    #[test]
    fn read_concurrent_with_a_put_may_see_either_value() {
        for seen in [None, Some(7)] {
            let h = [put(1, 0, Some(10), 7), get(2, 2, 3, seen)];
            assert_eq!(check(&h, 1 << 20), Outcome::Linearizable, "{seen:?}");
        }
    }

    #[test]
    fn new_then_old_inversion_is_not() {
        // Both gets overlap the put, but the first returns before the second is called:
        // once 7 was seen, a later get cannot see the old value.
        let h = [put(1, 0, Some(10), 7), get(2, 1, 2, Some(7)), get(3, 3, 4, None)];
        assert!(matches!(check(&h, 1 << 20), Outcome::Violation { .. }));
    }

    #[test]
    fn readers_must_agree_on_the_order_of_concurrent_puts() {
        // Puts of 1 and 2 overlap; afterwards one reader sees 1 then another sees 2 then a
        // third sees 1 again: no single order of the two puts explains that.
        let h = [put(1, 0, Some(5), 1), put(2, 0, Some(5), 2), get(3, 6, 7, Some(1)), get(3, 8, 9, Some(2)), get(3, 10, 11, Some(1))];
        assert!(matches!(check(&h, 1 << 20), Outcome::Violation { .. }));
        let ok = [put(1, 0, Some(5), 1), put(2, 0, Some(5), 2), get(3, 6, 7, Some(2)), get(3, 8, 9, Some(2))];
        assert_eq!(check(&ok, 1 << 20), Outcome::Linearizable);
    }

    #[test]
    fn unknown_put_may_or_may_not_take_effect() {
        let seen = [put(1, 0, None, 7), get(2, 5, 6, Some(7))];
        assert_eq!(check(&seen, 1 << 20), Outcome::Linearizable);
        let unseen = [put(1, 0, None, 7), get(2, 5, 6, None)];
        assert_eq!(check(&unseen, 1 << 20), Outcome::Linearizable);
        // But it cannot take effect before its call.
        let early = [get(2, 0, 1, Some(7)), put(1, 2, None, 7)];
        assert!(matches!(check(&early, 1 << 20), Outcome::Violation { .. }));
    }

    #[test]
    fn unknown_puts_seen_late_still_order() {
        // An unknown put of 7, a completed put of 8 after it, then a get of 7: the unknown
        // put must have taken effect after 8, which its open end allows.
        let ok = [put(1, 0, None, 7), put(2, 1, Some(2), 8), get(3, 3, 4, Some(7))];
        assert_eq!(check(&ok, 1 << 20), Outcome::Linearizable);
        // A get of 7 then a get of 8 with no put of 8 after: 8 was overwritten by 7 for
        // good, the second get is stale.
        let bad = [put(1, 0, None, 7), put(2, 1, Some(2), 8), get(3, 3, 4, Some(7)), get(3, 5, 6, Some(8))];
        assert!(matches!(check(&bad, 1 << 20), Outcome::Violation { .. }));
    }

    #[test]
    fn many_unknown_puts_stay_cheap() {
        // Sixty unknown puts nobody saw and a stale read among them: decided, not over budget.
        let mut h: Vec<Event> = (0..60).map(|i| put(10 + i, i * 2, None, 100 + i)).collect();
        h.push(put(1, 200, Some(201), 5));
        h.push(get(2, 202, 203, None));
        assert!(matches!(check(&h, 100_000), Outcome::Violation { .. }));
        h.pop();
        h.push(get(2, 202, 203, Some(5)));
        assert_eq!(check(&h, 100_000), Outcome::Linearizable);
    }

    #[test]
    fn keys_are_checked_independently() {
        let h = [
            Event { client: 1, call: 0, ret: Some(1), op: Op::Put { key: 1, value: 5 } },
            Event { client: 2, call: 2, ret: Some(3), op: Op::Get { key: 2, value: None } },
            Event { client: 2, call: 4, ret: Some(5), op: Op::Get { key: 1, value: Some(5) } },
        ];
        assert_eq!(check(&h, 1 << 20), Outcome::Linearizable);
    }

    #[test]
    fn budget_gives_inconclusive() {
        let h: Vec<Event> = (0..20).map(|i| put(i, 0, Some(100), i)).chain([get(99, 101, 102, Some(1000))]).collect();
        assert!(matches!(check(&h, 50), Outcome::Inconclusive { .. }));
    }
}
