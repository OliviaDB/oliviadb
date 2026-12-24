// SPDX-License-Identifier: Apache-2.0
//! Call patterns of a program (spec/dli-programs.md 3.6, "Patterns"): the shape of the
//! retrieval calls a program makes on one database PCB, learned by its client and sent to the
//! server with the first call of a repetition so the server can run the calls that follow it
//! ahead of the program, in one answer.
//!
//! A pattern is a list of steps, each a call (function, I/O area length, SSAs) that is run once
//! or, when it is a run of identical calls (`repeat`), as many times as it succeeds. The
//! first step is the call the program made to begin the occurrence. A pattern that is
//! `cycle` goes on with the first step again after the last. The pattern is only a
//! prediction: the client gives a result to the program only when the program's real call
//! is the predicted call with the same mask and I/O area length, so the program sees what
//! its own calls would have given (the server puts the program back where it was for
//! the results not given).
//!
//! The same rules for the next step run on both sides ([`Pattern::advance`]): the client
//! needs them to know which call each result belongs to, the server to run the calls.

/// A retrieval call as a pattern remembers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub func: [u8; 4],
    /// The length of the program's I/O area for the call.
    pub io_len: u32,
    pub ssas: Vec<Vec<u8>>,
}

impl Call {
    /// The same function, I/O area length and number and kind of SSAs: the first eight bytes
    /// (the segment name) and the length of each SSA, so that calls that differ in a key
    /// value only have the same shape.
    pub fn shape_eq(&self, o: &Call) -> bool {
        self.func == o.func
            && self.io_len == o.io_len
            && self.ssas.len() == o.ssas.len()
            && self.ssas.iter().zip(&o.ssas).all(|(a, b)| a.len() == b.len() && a[..a.len().min(8)] == b[..b.len().min(8)])
    }
}

/// One step of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub call: Call,
    /// A run of identical calls: made again while it succeeds.
    pub repeat: bool,
    /// The most calls of a run: as many as the program made in the longest run seen (0: no
    /// bound, for a run that is not bounded by what the program was seen to do). A run ends
    /// there, or earlier at GE (Messages and Codes, Volume 4, GC19-4243-03), so a pattern is not run past the shape the program showed.
    pub times: u32,
}

/// Where a pattern's walk is: a step and how many calls of it, this one included, have been
/// made in the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub step: usize,
    pub run: u32,
}

/// What a call's status means for the walk through a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Blank, GA or GK: the call returned a segment (Messages and Codes, Volume 4, GC19-4243-03).
    Found,
    /// GE: not found (Messages and Codes, Volume 4, GC19-4243-03); the next step goes on from where the program is.
    NotFound,
    /// GB (Messages and Codes, Volume 4, GC19-4243-03) and every other status: nothing more is run ahead.
    Stop,
}

impl Outcome {
    /// The outcome of a call that ended with `status` (two characters, GA, GE, GK and GB are
    /// the same in every character set the program may use: statuses are ASCII here; Messages and Codes, Volume 4, GC19-4243-03).
    pub fn of(status: [u8; 2]) -> Outcome {
        match &status {
            b"  " | b"GA" | b"GK" => Outcome::Found,
            b"GE" => Outcome::NotFound,
            _ => Outcome::Stop,
        }
    }
}

/// The most steps of a pattern, and the most bytes of its SSAs.
pub const MAX_STEPS: usize = 64;
pub const MAX_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub steps: Vec<Step>,
    pub cycle: bool,
}

impl Pattern {
    /// The position of the call that begins an occurrence: step 0, once.
    pub fn first(&self) -> Pos {
        Pos { step: 0, run: 1 }
    }

    /// The call to run after the one made at `at` ended with `outcome`, or none when nothing
    /// more is run ahead (GB and the like, Messages and Codes, Volume 4, GC19-4243-03; the end of a pattern that does not cycle). A run goes
    /// on while it succeeds, up to its `times` calls.
    pub fn advance(&self, at: Pos, outcome: Outcome) -> Option<Pos> {
        let st = self.steps.get(at.step)?;
        match outcome {
            Outcome::Stop => None,
            Outcome::Found if st.repeat && (st.times == 0 || at.run < st.times) => Some(Pos { step: at.step, run: at.run + 1 }),
            Outcome::Found | Outcome::NotFound => {
                let next = at.step + 1;
                if next < self.steps.len() {
                    Some(Pos { step: next, run: 1 })
                } else if self.cycle {
                    Some(Pos { step: 0, run: 1 })
                } else {
                    None
                }
            }
        }
    }

    /// How many calls one occurrence makes when no run repeats.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// The encoding sent with a call (after the PCB's other fields): `cycle` (1 byte), the
    /// number of steps (varint), then for each step `repeat` (1 byte, and for 1 the most calls of the
    /// run as a varint, 0 for no bound), the function (4 bytes),
    /// the I/O area length (varint), the number of SSAs (varint) and each SSA (varint length,
    /// bytes).
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![u8::from(self.cycle)];
        varint(&mut b, self.steps.len() as u64);
        for s in &self.steps {
            b.push(u8::from(s.repeat));
            if s.repeat {
                varint(&mut b, u64::from(s.times));
            }
            b.extend_from_slice(&s.call.func);
            varint(&mut b, u64::from(s.call.io_len));
            varint(&mut b, s.call.ssas.len() as u64);
            for a in &s.call.ssas {
                varint(&mut b, a.len() as u64);
                b.extend_from_slice(a);
            }
        }
        b
    }

    /// The pattern `b` encodes ([`Pattern::encode`]); an error text when it is malformed or
    /// over the limits.
    pub fn decode(b: &[u8]) -> Result<Pattern, String> {
        let mut r = Reader { b, p: 0 };
        let cycle = match r.byte()? {
            0 => false,
            1 => true,
            x => return Err(format!("a pattern's cycle flag is 0 or 1, not {x}")),
        };
        let n = r.varint()? as usize;
        if n == 0 || n > MAX_STEPS {
            return Err(format!("a pattern has 1 to {MAX_STEPS} steps, not {n}"));
        }
        let mut steps = Vec::with_capacity(n);
        let mut bytes = 0usize;
        for _ in 0..n {
            let repeat = match r.byte()? {
                0 => false,
                1 => true,
                x => return Err(format!("a step's repeat flag is 0 or 1, not {x}")),
            };
            let times = if repeat { u32::try_from(r.varint()?).map_err(|_| "a run's length out of range".to_string())? } else { 0 };
            let func: [u8; 4] = r.take(4)?.try_into().expect("4 bytes");
            let io_len = u32::try_from(r.varint()?).map_err(|_| "an I/O area length out of range".to_string())?;
            let k = r.varint()? as usize;
            if k > 15 {
                return Err(format!("a step has {k} SSAs: at most 15"));
            }
            let mut ssas = Vec::with_capacity(k);
            for _ in 0..k {
                let l = r.varint()? as usize;
                bytes = bytes.saturating_add(l);
                if bytes > MAX_BYTES {
                    return Err(format!("a pattern's SSAs are over {MAX_BYTES} bytes"));
                }
                ssas.push(r.take(l)?.to_vec());
            }
            steps.push(Step { call: Call { func, io_len, ssas }, repeat, times });
        }
        if r.p != b.len() {
            return Err("bytes after a pattern".to_string());
        }
        Ok(Pattern { steps, cycle })
    }
}

fn varint(b: &mut Vec<u8>, mut v: u64) {
    loop {
        let x = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            b.push(x);
            return;
        }
        b.push(x | 0x80);
    }
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let e = self.p.checked_add(n).filter(|e| *e <= self.b.len()).ok_or("a pattern shorter than its fields")?;
        let s = &self.b[self.p..e];
        self.p = e;
        Ok(s)
    }
    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = self.byte()?;
            v |= u64::from(x & 0x7F) << (7 * i);
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("a varint longer than 10 bytes".to_string())
    }
}

/// Learns a pattern from the retrieval calls of one PCB, as the program makes them.
///
/// The calls are kept as runs of identical calls. A call that begins a run with the shape of
/// the first run's call ends an occurrence (when it has two runs at least): the occurrence is a
/// pattern, a cycle when that call is the first call again, byte for byte.
#[derive(Debug, Default)]
pub struct Learner {
    /// Each run: its call, its length, and whether its last call ended with GE (the data bounded it; Messages and Codes, Volume 4, GC19-4243-03).
    runs: Vec<(Call, u32, bool)>,
}

impl Learner {
    /// Forget the occurrence in progress (the program made a call that is not a retrieval,
    /// or one on another PCB).
    pub fn reset(&mut self) {
        self.runs.clear();
    }

    /// The program made `call`, which ended with `status`. A completed occurrence's pattern,
    /// and the calls it made. A run that ended with GE (Messages and Codes, Volume 4, GC19-4243-03) is not bounded by its length (the data
    /// bounds it); one that ended otherwise is, so it is not run past what the program did.
    pub fn observe(&mut self, call: Call, status: [u8; 2]) -> Option<(Pattern, u32)> {
        let ge = &status == b"GE";
        if let Some((last, n, g)) = self.runs.last_mut()
            && *last == call
        {
            *n += 1;
            *g = ge;
            return None;
        }
        let mut done = None;
        if self.runs.len() >= 2 && self.runs[0].0.shape_eq(&call) {
            let cycle = self.runs[0].0 == call;
            let calls: u32 = self.runs.iter().map(|(_, n, _)| *n).sum();
            let steps: Vec<Step> = self.runs.drain(..).map(|(call, n, ge)| Step { call, repeat: n > 1, times: if n > 1 && !ge { n } else { 0 } }).collect();
            let bytes: usize = steps.iter().flat_map(|s| s.call.ssas.iter()).map(Vec::len).sum();
            if steps.len() <= MAX_STEPS && bytes <= MAX_BYTES {
                done = Some((Pattern { steps, cycle }, calls));
            }
        } else if self.runs.len() == 1 && self.runs[0].0.shape_eq(&call) {
            // The same call again with another key: not an occurrence of several calls.
            self.runs.clear();
        } else if self.runs.len() >= MAX_STEPS {
            self.runs.clear();
        }
        self.runs.push((call, 1, ge));
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A length from the wire near 2^64 is refused as over the limit: the sum does not wrap.
    #[test]
    fn a_length_near_the_largest_number_is_refused() {
        // Not a cycle, one step, no repeat, "GU  ", I/O area 0, two SSAs: "A", then one of 2^64 - 1 bytes.
        let mut b = vec![0, 1, 0, b'G', b'U', b' ', b' ', 0, 2, 1, b'A'];
        varint(&mut b, u64::MAX);
        assert!(Pattern::decode(&b).unwrap_err().contains("over"));
    }

    fn c(f: &[u8; 4], io: u32, ssas: &[&[u8]]) -> Call {
        Call { func: *f, io_len: io, ssas: ssas.iter().map(|s| s.to_vec()).collect() }
    }

    /// Calls have the same shape when they differ in a key value only: each of the function, the
    /// I/O area length, the number of SSAs, an SSA's length and its first eight bytes decides.
    #[test]
    fn shape_equality_is_each_of_its_parts() {
        let base = c(b"GU  ", 100, &[b"ROOT    (K =0001)", b"KID     "]);
        assert!(base.shape_eq(&c(b"GU  ", 100, &[b"ROOT    (K =0002)", b"KID     "])));
        assert!(!base.shape_eq(&c(b"GN  ", 100, &[b"ROOT    (K =0001)", b"KID     "])));
        assert!(!base.shape_eq(&c(b"GU  ", 101, &[b"ROOT    (K =0001)", b"KID     "])));
        assert!(!base.shape_eq(&c(b"GU  ", 100, &[b"ROOT    (K =0001)"])));
        assert!(!base.shape_eq(&c(b"GU  ", 100, &[b"ROOT    (K =0001)", b"KID     ", b"X       "])));
        assert!(!base.shape_eq(&c(b"GU  ", 100, &[b"ROOT    (K =001)", b"KID     "])));
        assert!(!base.shape_eq(&c(b"GU  ", 100, &[b"ROOT    (K =0001)", b"ELSE    "])));
    }

    #[test]
    fn a_dossier_loop_is_learned_after_its_second_start() {
        let mut l = Learner::default();
        let gu1 = c(b"GU  ", 100, &[b"ROOT    (K =0001)"]);
        let gu2 = c(b"GU  ", 100, &[b"ROOT    (K =0002)"]);
        let a = c(b"GNP ", 50, &[b"KID     "]);
        let b = c(b"GNP ", 60, &[b"OTHER   "]);
        assert!(l.observe(gu1, *b"  ").is_none());
        let (ok, ge) = (*b"  ", *b"GE");
        assert!(l.observe(a.clone(), ok).is_none());
        assert!(l.observe(a.clone(), ge).is_none());
        assert!(l.observe(b.clone(), ok).is_none());
        let (p, calls) = l.observe(gu2, ok).expect("an occurrence ended");
        assert_eq!(calls, 4);
        assert!(!p.cycle);
        assert_eq!(p.steps.len(), 3);
        assert!(!p.steps[0].repeat && p.steps[1].repeat && !p.steps[2].repeat);
        // The walk through it: the repeated step goes on while it succeeds, GE moves on (Messages and Codes, Volume 4, GC19-4243-03).
        // A run that ended at GE is bounded by the data.
        assert_eq!(p.steps[1].times, 0);
        let mut p = p;
        p.steps[1].times = 2;
        // A run of 2 calls: not run past that.
        let at = |step, run| Pos { step, run };
        assert_eq!(p.first(), at(0, 1));
        assert_eq!(p.advance(at(0, 1), Outcome::Found), Some(at(1, 1)));
        assert_eq!(p.advance(at(1, 1), Outcome::Found), Some(at(1, 2)));
        assert_eq!(p.advance(at(1, 2), Outcome::Found), Some(at(2, 1)));
        assert_eq!(p.advance(at(1, 1), Outcome::NotFound), Some(at(2, 1)));
        assert_eq!(p.advance(at(2, 1), Outcome::NotFound), None);
        assert_eq!(p.advance(at(1, 1), Outcome::Stop), None);
    }

    #[test]
    fn a_run_that_the_program_ended_is_bounded_by_its_length() {
        let mut l = Learner::default();
        let (gu1, gu2) = (c(b"GU  ", 100, &[b"ROOT    (K =0001)"]), c(b"GU  ", 100, &[b"ROOT    (K =0002)"]));
        let gn = c(b"GN  ", 50, &[b"KID     "]);
        l.observe(gu1, *b"  ");
        for _ in 0..9 {
            l.observe(gn.clone(), *b"  ");
        }
        let (p, calls) = l.observe(gu2, *b"  ").unwrap();
        assert_eq!(calls, 10);
        assert_eq!((p.steps[1].repeat, p.steps[1].times), (true, 9));
    }

    #[test]
    fn identical_first_calls_make_a_cycle() {
        let mut l = Learner::default();
        let gn = c(b"GN  ", 100, &[b"ROOT    "]);
        let k = c(b"GNP ", 50, &[b"KID     "]);
        l.observe(gn.clone(), *b"  ");
        l.observe(k.clone(), *b"GE");
        let (p, _) = l.observe(gn, *b"  ").unwrap();
        assert!(p.cycle);
        assert_eq!(p.advance(Pos { step: 1, run: 1 }, Outcome::NotFound), Some(Pos { step: 0, run: 1 }));
    }

    #[test]
    fn the_same_call_with_other_keys_is_no_pattern() {
        let mut l = Learner::default();
        for k in 0..5u8 {
            assert!(l.observe(c(b"GU  ", 10, &[&[b'R', b'O', b'O', b'T', 32, 32, 32, 32, b'(', k]]), *b"  ").is_none());
        }
    }

    #[test]
    fn encoding_round_trips_and_refuses_garbage() {
        let p = Pattern {
            steps: vec![
                Step { call: c(b"GU  ", 100, &[b"ROOT    (K =0001)"]), repeat: false, times: 0 },
                Step { call: c(b"GNP ", 300, &[b"KID     ", b"X"]), repeat: true, times: 9 },
            ],
            cycle: true,
        };
        assert_eq!(Pattern::decode(&p.encode()).unwrap(), p);
        assert!(Pattern::decode(&[]).is_err());
        assert!(Pattern::decode(&[2, 1]).is_err());
        let mut e = p.encode();
        e.push(0);
        assert!(Pattern::decode(&e).is_err());
        e.truncate(e.len() - 3);
        assert!(Pattern::decode(&e).is_err());
    }

    /// Blank, GA and GK return a segment; GE is not found; GB and every other status stop the
    /// run ahead (Messages and Codes, Volume 4, GC19-4243-03).
    #[test]
    fn every_status_has_its_outcome() {
        for s in [b"  ", b"GA", b"GK"] {
            assert_eq!(Outcome::of(*s), Outcome::Found, "{s:?}");
        }
        assert_eq!(Outcome::of(*b"GE"), Outcome::NotFound);
        for s in [b"GB", b"AB", b"II", b"GG", b"Ga"] {
            assert_eq!(Outcome::of(*s), Outcome::Stop, "{s:?}");
        }
    }

    /// The SSAs of a pattern may total 16 KiB, not a byte more; at most 64 steps.
    #[test]
    fn a_pattern_holds_up_to_16_kib_of_ssas_and_64_steps() {
        let step = |n: usize| Step { call: c(b"GU  ", 10, &[&vec![b'S'; n]]), repeat: false, times: 0 };
        // 16 steps of 1,024 bytes: exactly the limit, and far over a limit of 1,040.
        let at = Pattern { steps: (0..16).map(|_| step(1024)).collect(), cycle: false };
        assert_eq!(Pattern::decode(&at.encode()).unwrap(), at);
        let over = Pattern { steps: (0..16).map(|_| step(1024)).chain([step(1)]).collect(), cycle: false };
        assert!(Pattern::decode(&over.encode()).unwrap_err().contains("over 16384 bytes"));
        let many = Pattern { steps: (0..MAX_STEPS).map(|_| step(1)).collect(), cycle: false };
        assert_eq!(Pattern::decode(&many.encode()).unwrap(), many);
        let too_many = Pattern { steps: (0..=MAX_STEPS).map(|_| step(1)).collect(), cycle: false };
        assert!(Pattern::decode(&too_many.encode()).unwrap_err().contains("1 to 64 steps"));
    }

    /// Counts, run lengths and I/O area lengths of any size survive the encoding (a count of 300
    /// takes two bytes), a step of 15 SSAs is accepted and one of 16 refused, an empty pattern
    /// is refused.
    #[test]
    fn large_numbers_and_ssa_counts_round_trip_or_are_refused() {
        let p = Pattern { steps: vec![Step { call: c(b"GNP ", 70_000, &[&b"A       "[..]; 15]), repeat: true, times: 300 }], cycle: false };
        assert_eq!((p.len(), p.is_empty()), (1, false));
        assert_eq!(Pattern::decode(&p.encode()).unwrap(), p);
        let sixteen = Pattern { steps: vec![Step { call: c(b"GNP ", 1, &[&b"A       "[..]; 16]), repeat: false, times: 0 }], cycle: false };
        assert!(Pattern::decode(&sixteen.encode()).unwrap_err().contains("at most 15"));
        let none = Pattern { steps: vec![], cycle: false };
        assert_eq!((none.len(), none.is_empty()), (0, true));
        assert!(Pattern::decode(&none.encode()).unwrap_err().contains("1 to 64 steps"));
    }

    #[test]
    fn the_learner_forgets_on_reset_keeps_single_calls_unrepeated_and_drops_oversized_patterns() {
        let ok = *b"  ";
        let (a, b) = (c(b"GU  ", 10, &[b"ROOT    "]), c(b"GN  ", 10, &[b"KID     "]));
        let mut l = Learner::default();
        assert!(l.observe(a.clone(), ok).is_none());
        assert!(l.observe(b.clone(), ok).is_none());
        l.reset();
        // Nothing is left of the first two calls: the same call again begins afresh.
        assert!(l.observe(a.clone(), ok).is_none());
        assert!(l.observe(b.clone(), ok).is_none());
        let (p, calls) = l.observe(a.clone(), ok).expect("an occurrence ended");
        assert_eq!(calls, 2);
        // A call made once is not a run: it has no repeat and no length.
        assert!(p.steps.iter().all(|s| !s.repeat && s.times == 0), "{p:?}");
        // SSAs over the limit make no pattern.
        let (big_a, big_b) = (c(b"GU  ", 10, &[&vec![b'A'; 9000]]), c(b"GN  ", 10, &[&vec![b'B'; 9000]]));
        let mut l = Learner::default();
        assert!(l.observe(big_a.clone(), ok).is_none());
        assert!(l.observe(big_b, ok).is_none());
        assert!(l.observe(big_a, ok).is_none());
    }
}
