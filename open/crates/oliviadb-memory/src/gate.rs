// SPDX-License-Identifier: Apache-2.0
//! The one way to a model. Every model of [`crate::memory::Config`] is wrapped here
//! (`Gated`): no call reaches a model while this thread holds a lock of the memory
//! ([`crate::lockorder`]), so a slow model never holds up what other requests wait for.
//!
//! A call that needs an answer under a lock runs in a session ([`Session`]): the answer is
//! taken from those already asked; a missing one is noted and stood in for (nothing is
//! committed with a stand-in, `Memory::commit_indexed`), the caller releases its locks,
//! asks the noted questions and runs again ([`Session::run`]). Without a session, a model
//! call under a lock is a bug: debug and test builds panic, a release build refuses it.
//!
//! An embedder whose vectors the index does not store (`Embedder::stored`: it costs
//! microseconds, `HashEmbedder`) is no model in this sense and is called anywhere.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::text::{Embedder, MentionFinder, ModelHealth, Reranker, TextGuard, TextMasker};

type Spans = Vec<(usize, usize, String)>;

#[derive(Default)]
struct Want {
    vectors: HashSet<String>,
    queries: HashSet<String>,
    spans: HashSet<String>,
    risks: HashSet<String>,
    persons: HashSet<String>,
    scores: HashMap<String, HashSet<String>>,
}

impl Want {
    fn is_empty(&self) -> bool {
        self.vectors.is_empty()
            && self.queries.is_empty()
            && self.spans.is_empty()
            && self.risks.is_empty()
            && self.persons.is_empty()
            && self.scores.is_empty()
    }
}

#[derive(Default)]
struct Ask {
    vectors: HashMap<String, Vec<f32>>,
    queries: HashMap<String, Vec<f32>>,
    spans: HashMap<String, Spans>,
    risks: HashMap<String, f32>,
    persons: HashMap<String, Vec<String>>,
    scores: HashMap<(String, String), f32>,
    want: Want,
    /// A read's last run: a missing answer is stood in for and not asked for any more.
    lenient: bool,
}

thread_local! {
    static ASK: RefCell<Option<Ask>> = const { RefCell::new(None) };
}

fn locked() -> bool {
    crate::lockorder::holds()
}

fn with_ask<T>(f: impl FnOnce(&mut Ask) -> T) -> Option<T> {
    ASK.with(|a| a.borrow_mut().as_mut().map(f))
}

/// For a model that is not one of [`crate::memory::Config`]'s (a vector index's): called
/// before it is asked. A test or debug build panics when this thread holds a lock.
pub fn no_lock(what: &str) {
    if locked() {
        refused(what);
    }
}

/// A model call under a lock and outside a session.
fn refused(what: &str) {
    if cfg!(debug_assertions) {
        panic!("the {what} was asked while a lock is held");
    }
    eprintln!("oliviadb-memory: the {what} was asked while a lock is held; refused");
}

/// Under a lock: note the question (unless the session is lenient) through `note`.
fn missing(what: &str, note: impl FnOnce(&mut Want)) -> bool {
    let seen = with_ask(|a| {
        if !a.lenient {
            note(&mut a.want);
        }
    });
    if seen.is_none() {
        refused(what);
    }
    seen.is_some()
}

/// The answers of one request, until dropped. A session inside another one is the outer one.
pub(crate) struct Session {
    outer: bool,
}

impl Session {
    pub(crate) fn start() -> Session {
        let outer = ASK.with(|a| {
            let mut a = a.borrow_mut();
            let new = a.is_none();
            if new {
                *a = Some(Ask::default());
            }
            new
        });
        Session { outer }
    }

    pub(crate) fn has_vector(t: &str) -> bool {
        with_ask(|a| a.vectors.contains_key(t)).unwrap_or(false)
    }

    pub(crate) fn has_spans(t: &str) -> bool {
        with_ask(|a| a.spans.contains_key(t)).unwrap_or(false)
    }

    pub(crate) fn has_risk(t: &str) -> bool {
        with_ask(|a| a.risks.contains_key(t)).unwrap_or(false)
    }

    /// Whether a stand-in was given since the last run: nothing may be committed.
    pub(crate) fn wanting() -> bool {
        with_ask(|a| !a.want.is_empty()).unwrap_or(false)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.outer {
            ASK.with(|a| *a.borrow_mut() = None);
        }
    }
}

/// The wrapped models of one memory.
pub(crate) struct Models<'a> {
    pub embedder: &'a Arc<dyn Embedder>,
    pub reranker: Option<&'a Arc<dyn Reranker>>,
    pub guard: Option<&'a Arc<dyn TextGuard>>,
    pub masker: Option<&'a Arc<dyn TextMasker>>,
    pub mentions: Option<&'a Arc<dyn MentionFinder>>,
}

/// How often a call is run again for answers it noted.
const ROUNDS: usize = 3;

/// `f`, run again with the answers to what it asked under its locks, which are released
/// when it returns. `read`: the second run is the last one (what is new since the first is
/// stood in for: the call answers as of what it asked about).
pub(crate) fn run<T, E>(models: Models<'_>, read: bool, unavailable: impl Fn(String) -> E, mut f: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let session = Session::start();
    if !session.outer {
        return f();
    }
    let mut rounds = 0;
    loop {
        let out = f();
        let want = with_ask(|a| std::mem::take(&mut a.want)).unwrap_or_default();
        if want.is_empty() {
            return out;
        }
        if rounds == ROUNDS {
            return Err(unavailable("what this call reads changed while the models were asked; send it again".into()));
        }
        rounds += 1;
        answer(&models, want).map_err(&unavailable)?;
        if read {
            with_ask(|a| a.lenient = true);
        }
    }
}

/// Ask the noted questions (no lock is held: the wrappers keep the answers).
fn answer(m: &Models<'_>, want: Want) -> Result<(), String> {
    let failed = |role: &str, id: &str, e: String| format!("the {role} {id}: {e}");
    let e = m.embedder;
    let texts: Vec<&str> = want.vectors.iter().map(String::as_str).collect();
    for chunk in texts.chunks(64) {
        e.try_embed_batch(chunk).map_err(|x| failed("embedder", e.model_id(), x))?;
    }
    for q in &want.queries {
        e.try_embed_query(q).map_err(|x| failed("embedder", e.model_id(), x))?;
    }
    if let Some(r) = m.reranker {
        for (q, passages) in &want.scores {
            let passages: Vec<&str> = passages.iter().map(String::as_str).collect();
            r.try_score(q, &passages).map_err(|x| failed("reranker", r.model_id(), x))?;
        }
    }
    if let Some(g) = m.guard {
        want.risks.iter().for_each(|t| {
            g.risk(t);
        });
    }
    if let Some(k) = m.masker {
        want.spans.iter().for_each(|t| {
            k.spans(t);
        });
    }
    if let Some(f) = m.mentions {
        want.persons.iter().for_each(|t| {
            f.persons(t);
        });
    }
    Ok(())
}

pub(crate) struct Gated<T: ?Sized>(pub Arc<T>);

impl Gated<dyn Embedder> {
    fn vectors(&self, texts: &[&str], query: bool) -> Result<Vec<Vec<f32>>, String> {
        let pick = |a: &Ask, t: &str| if query { a.queries.get(t).cloned() } else { a.vectors.get(t).cloned() };
        let mut out: Vec<Option<Vec<f32>>> = with_ask(|a| texts.iter().map(|t| pick(a, t)).collect()).unwrap_or_else(|| vec![None; texts.len()]);
        let miss: Vec<&str> = texts.iter().zip(&out).filter(|(_, v)| v.is_none()).map(|(t, _)| *t).collect();
        if !miss.is_empty() {
            let got = if locked() {
                let noted = missing("embedder", |w| {
                    let set = if query { &mut w.queries } else { &mut w.vectors };
                    set.extend(miss.iter().map(|t| t.to_string()));
                });
                if !noted {
                    return Err("asked while a lock is held".into());
                }
                vec![vec![0.0; self.0.dims()]; miss.len()]
            } else {
                let got = if query { miss.iter().map(|t| self.0.try_embed_query(t)).collect::<Result<Vec<_>, _>>()? } else { self.0.try_embed_batch(&miss)? };
                // A wrong answer is the caller's to report; it is not kept.
                if got.len() != miss.len() {
                    return Ok(got);
                }
                with_ask(|a| {
                    let map = if query { &mut a.queries } else { &mut a.vectors };
                    map.extend(miss.iter().map(|t| t.to_string()).zip(got.iter().cloned()));
                });
                got
            };
            let mut got = got.into_iter();
            for v in out.iter_mut().filter(|v| v.is_none()) {
                *v = got.next();
            }
        }
        Ok(out.into_iter().flatten().collect())
    }

    fn one(&self, s: &str, query: bool) -> Result<Vec<f32>, String> {
        Ok(self.vectors(&[s], query)?.pop().unwrap_or_default())
    }
}

impl Embedder for Gated<dyn Embedder> {
    fn health(&self) -> Option<ModelHealth> {
        self.0.health()
    }
    fn embed(&self, s: &str) -> Vec<f32> {
        if !self.0.stored() {
            return self.0.embed(s);
        }
        self.one(s, false).unwrap_or_else(|_| vec![0.0; self.0.dims()])
    }
    fn embed_query(&self, s: &str) -> Vec<f32> {
        if !self.0.stored() {
            return self.0.embed_query(s);
        }
        self.one(s, true).unwrap_or_else(|_| vec![0.0; self.0.dims()])
    }
    fn model_id(&self) -> &str {
        self.0.model_id()
    }
    fn stored(&self) -> bool {
        self.0.stored()
    }
    fn sends_masked(&self) -> bool {
        self.0.sends_masked()
    }
    fn dims(&self) -> usize {
        self.0.dims()
    }
    fn try_embed(&self, s: &str) -> Result<Vec<f32>, String> {
        if !self.0.stored() {
            return self.0.try_embed(s);
        }
        self.one(s, false)
    }
    fn try_embed_query(&self, s: &str) -> Result<Vec<f32>, String> {
        if !self.0.stored() {
            return self.0.try_embed_query(s);
        }
        self.one(s, true)
    }
    fn try_embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        if !self.0.stored() {
            return self.0.try_embed_batch(texts);
        }
        self.vectors(texts, false)
    }
}

impl Reranker for Gated<dyn Reranker> {
    fn health(&self) -> Option<ModelHealth> {
        self.0.health()
    }
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32> {
        self.try_score(query, passages).unwrap_or_else(|_| vec![0.0; passages.len()])
    }
    fn model_id(&self) -> &str {
        self.0.model_id()
    }
    fn try_score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        let key = |p: &str| (query.to_string(), p.to_string());
        let mut out: Vec<Option<f32>> =
            with_ask(|a| passages.iter().map(|p| a.scores.get(&key(p)).copied()).collect()).unwrap_or_else(|| vec![None; passages.len()]);
        let miss: Vec<&str> = passages.iter().zip(&out).filter(|(_, v)| v.is_none()).map(|(p, _)| *p).collect();
        if !miss.is_empty() {
            let got = if locked() {
                let noted = missing("reranker", |w| w.scores.entry(query.to_string()).or_default().extend(miss.iter().map(|p| p.to_string())));
                if !noted {
                    return Err("asked while a lock is held".into());
                }
                // Behind every passage that was scored.
                vec![f32::MIN; miss.len()]
            } else {
                let got = self.0.try_score(query, &miss)?;
                if got.len() != miss.len() {
                    return Ok(got);
                }
                with_ask(|a| a.scores.extend(miss.iter().map(|p| key(p)).zip(got.iter().copied())));
                got
            };
            let mut got = got.into_iter();
            for v in out.iter_mut().filter(|v| v.is_none()) {
                *v = got.next();
            }
        }
        Ok(out.into_iter().flatten().collect())
    }
}

impl TextGuard for Gated<dyn TextGuard> {
    fn risk(&self, text: &str) -> f32 {
        if let Some(r) = with_ask(|a| a.risks.get(text).copied()).flatten() {
            return r;
        }
        if locked() {
            missing("injection guard", |w| {
                w.risks.insert(text.to_string());
            });
            return 1.0;
        }
        let r = self.0.risk(text);
        with_ask(|a| a.risks.insert(text.to_string(), r));
        r
    }
    fn model_id(&self) -> &str {
        self.0.model_id()
    }
}

impl TextMasker for Gated<dyn TextMasker> {
    fn spans(&self, text: &str) -> Spans {
        if let Some(s) = with_ask(|a| a.spans.get(text).cloned()).flatten() {
            return s;
        }
        if locked() {
            missing("masker", |w| {
                w.spans.insert(text.to_string());
            });
            // Fails closed: all of it masked.
            return vec![(0, text.len(), "MASKED".into())];
        }
        let s = self.0.spans(text);
        with_ask(|a| a.spans.insert(text.to_string(), s.clone()));
        s
    }
    fn masker_id(&self) -> &str {
        self.0.masker_id()
    }
}

impl MentionFinder for Gated<dyn MentionFinder> {
    fn persons(&self, text: &str) -> Vec<String> {
        if let Some(p) = with_ask(|a| a.persons.get(text).cloned()).flatten() {
            return p;
        }
        if locked() {
            missing("mention finder", |w| {
                w.persons.insert(text.to_string());
            });
            return vec![];
        }
        let p = self.0.persons(text);
        with_ask(|a| a.persons.insert(text.to_string(), p.clone()));
        p
    }
}
