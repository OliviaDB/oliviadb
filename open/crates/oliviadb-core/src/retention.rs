// SPDX-License-Identifier: Apache-2.0
//! How long replaced versions are kept (spec `server-limits.md` 15). One [`Keeper`] per server
//! decides how far each tree's garbage collection watermark may go; nothing else in a server
//! raises it. A program that uses the library without a server releases only what it asks to
//! release itself.
//!
//! The keeper answers two questions. Whether anything may be released now: not for a while
//! after an upgrade, a shortened setting or a long stop, and not while the clocks cannot be
//! trusted ([`Keeper::gate`]). And how far for one tree: up to the window, and never past a
//! version that something still has to read ([`Keeper::target`]).

use crate::clock::{Clock, LOGICAL_BITS};
use crate::crc32c::crc32c;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub const HOUR_MS: u64 = 3_600_000;
pub const DAY_MS: u64 = 24 * HOUR_MS;
/// The window of a kind the configuration does not name.
pub const DEFAULT_MS: u64 = 30 * DAY_MS;
/// The smallest window a configuration may set.
pub const MIN_MS: u64 = DAY_MS;
/// The wait on the first start on data written without the setting.
pub const UPGRADE_WAIT_MS: u64 = 7 * DAY_MS;
/// The wait after a shorter window or a long stop.
pub const WAIT_MS: u64 = DAY_MS;
/// A stop longer than this asks for [`WAIT_MS`].
pub const STOPPED_MS: u64 = DAY_MS;
/// Wall and monotonic time may disagree by this much.
pub const JUMP_MS: u64 = HOUR_MS;

/// The window of one kind of data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Keep(u64),
    All,
}

impl Window {
    /// The window of a store that holds both.
    pub fn longer(self, other: Window) -> Window {
        match (self, other) {
            (Window::Keep(a), Window::Keep(b)) => Window::Keep(a.max(b)),
            _ => Window::All,
        }
    }
}

/// The `history` setting, per kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct History {
    pub memory: Window,
    pub state: Window,
    pub aggregates: Window,
    pub dli: Window,
}

impl History {
    pub fn all_kinds(w: Window) -> History {
        History { memory: w, state: w, aggregates: w, dli: w }
    }
}

impl Default for History {
    fn default() -> History {
        History::all_kinds(Window::Keep(DEFAULT_MS))
    }
}

/// Why nothing is released yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Upgrade,
    Shortened,
    Stopped,
}

/// Whether anything may be released now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    Open,
    /// Not before this wall time.
    Waiting {
        until_ms: u64,
        why: Reason,
    },
    /// The wall clock is behind a time the keeper has seen.
    ClockBackwards,
    /// Wall and monotonic time disagree since the last release.
    ClockJumped {
        by_ms: u64,
    },
    /// The state file is damaged: nothing is released until an operator removes it.
    Damaged(String),
}

/// What keeps a version from being released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    /// A request that only reads: it holds until it has been open for the window.
    Reader,
    /// A unit of work that writes: it holds until it ends.
    Writer,
}

/// A wall clock read a little behind the last one seen is not a clock gone backwards.
const SLACK_MS: u64 = 60_000;

struct Held {
    tree: String,
    version: u64,
    what: Holder,
    since_ms: u64,
}

#[derive(Default)]
struct Inner {
    damaged: Option<String>,
    /// The latest wall time the keeper has seen, kept in the state file.
    seen_ms: u64,
    not_before_ms: u64,
    why: Option<Reason>,
    /// Wall and monotonic time at the last look at which the clocks agreed.
    anchor: (u64, u64),
    /// What the last [`Keeper::gate`] said.
    open: bool,
    next_hold: u64,
    holds: BTreeMap<u64, Held>,
}

impl Inner {
    fn wait(&mut self, now: u64, ms: u64, why: Reason) {
        if now.saturating_add(ms) > self.not_before_ms {
            self.not_before_ms = now.saturating_add(ms);
            self.why = Some(why);
        }
    }
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A registered holder; dropping it ends the hold.
pub struct Hold {
    inner: Arc<Mutex<Inner>>,
    wall: Arc<dyn Clock>,
    id: u64,
}

impl Hold {
    /// True when this reader has been open longer than the window: it is refused.
    pub fn ended(&self, window: Window) -> bool {
        let now = self.wall.now_millis();
        lock(&self.inner).holds.get(&self.id).is_some_and(|h| h.what == Holder::Reader && past(h.since_ms, window, now))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        lock(&self.inner).holds.remove(&self.id);
    }
}

fn past(since_ms: u64, window: Window, now: u64) -> bool {
    matches!(window, Window::Keep(w) if now.saturating_sub(since_ms) > w)
}

pub struct Keeper {
    state: PathBuf,
    history: History,
    wall: Arc<dyn Clock>,
    mono: Arc<dyn Clock>,
    inner: Arc<Mutex<Inner>>,
}

impl Keeper {
    /// Read the state file. `had_data` tells a first start on existing data from a new
    /// directory. Never fails: what cannot be trusted only stops releasing.
    pub fn open(state: PathBuf, history: History, had_data: bool, wall: Arc<dyn Clock>, mono: Arc<dyn Clock>) -> Keeper {
        let now = wall.now_millis();
        let mut i = Inner { anchor: (now, mono.now_millis()), seen_ms: now, ..Inner::default() };
        match std::fs::read(&state) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if had_data {
                    i.wait(now, UPGRADE_WAIT_MS, Reason::Upgrade);
                }
            }
            Err(e) => i.damaged = Some(format!("{}: {e}", state.display())),
            Ok(bytes) => match decode(&bytes) {
                None => i.damaged = Some(format!("{}: damaged", state.display())),
                Some(s) => {
                    i.seen_ms = s.seen_ms.max(now);
                    i.not_before_ms = s.not_before_ms;
                    i.why = s.why;
                    if now.saturating_sub(s.seen_ms) > STOPPED_MS {
                        i.wait(now, WAIT_MS, Reason::Stopped);
                    }
                    if shorter(&history, &s.history) {
                        i.wait(now, WAIT_MS, Reason::Shortened);
                    }
                }
            },
        }
        let k = Keeper { state, history, wall, mono, inner: Arc::new(Mutex::new(i)) };
        {
            let mut i = lock(&k.inner);
            // A clock that is behind must not overwrite what was seen.
            if i.damaged.is_none() && now.saturating_add(SLACK_MS) >= i.seen_ms {
                k.save(&mut i);
            }
        }
        k
    }

    pub fn history(&self) -> History {
        self.history
    }

    fn save(&self, i: &mut Inner) {
        let s = State { seen_ms: i.seen_ms, not_before_ms: i.not_before_ms, why: i.why, history: self.history };
        if let Err(e) = write_atomic(&self.state, &encode(&s)) {
            i.damaged = Some(format!("{}: {e}", self.state.display()));
        }
    }

    /// Whether anything may be released now; to be called before each round, and records the
    /// time seen.
    pub fn gate(&self) -> Gate {
        let (now, mono) = (self.wall.now_millis(), self.mono.now_millis());
        let mut i = lock(&self.inner);
        i.open = false;
        if let Some(d) = &i.damaged {
            return Gate::Damaged(d.clone());
        }
        if let Some(g) = untrusted(&i, now, mono) {
            return g;
        }
        i.anchor = (now, mono);
        i.seen_ms = i.seen_ms.max(now);
        self.save(&mut i);
        if let Some(d) = &i.damaged {
            return Gate::Damaged(d.clone());
        }
        match i.why {
            Some(why) if now < i.not_before_ms => Gate::Waiting { until_ms: i.not_before_ms, why },
            _ => {
                i.open = true;
                Gate::Open
            }
        }
    }

    /// A version something reads: `version` and everything after it stays.
    pub fn hold(&self, tree: &str, version: u64, what: Holder) -> Hold {
        let mut i = lock(&self.inner);
        let id = i.next_hold;
        i.next_hold += 1;
        i.holds.insert(id, Held { tree: tree.into(), version, what, since_ms: self.wall.now_millis() });
        Hold { inner: self.inner.clone(), wall: self.wall.clone(), id }
    }

    /// The watermark `tree` may be raised to: `None` when it may not move. `stored` are
    /// positions kept in the data (indexes, views) that still have to be read from.
    pub fn target(&self, tree: &str, window: Window, last: u64, stored: &[u64], current: u64) -> Option<u64> {
        let Window::Keep(w) = window else { return None };
        let now = self.wall.now_millis();
        let i = lock(&self.inner);
        // The clocks may have moved since the gate was asked.
        if !i.open || untrusted(&i, now, self.mono.now_millis()).is_some() {
            return None;
        }
        let held = i.holds.values().filter(|h| h.tree == tree && (h.what == Holder::Writer || !past(h.since_ms, window, now)));
        let t = held.map(|h| h.version).chain(stored.iter().copied()).fold((now.saturating_sub(w) << LOGICAL_BITS).min(last), u64::min);
        (t > current).then_some(t)
    }
}

/// What is wrong with the clocks, if anything.
fn untrusted(i: &Inner, now: u64, mono: u64) -> Option<Gate> {
    if now.saturating_add(SLACK_MS) < i.seen_ms {
        return Some(Gate::ClockBackwards);
    }
    let (wall_then, mono_then) = i.anchor;
    let by = (i128::from(now) - i128::from(wall_then) - (i128::from(mono) - i128::from(mono_then))).unsigned_abs();
    let by_ms = u64::try_from(by).unwrap_or(u64::MAX);
    (by_ms > JUMP_MS).then_some(Gate::ClockJumped { by_ms })
}

/// True when some kind is kept for less than before.
fn shorter(new: &History, old: &History) -> bool {
    let less = |n: Window, o: Window| match (n, o) {
        (Window::Keep(n), Window::Keep(o)) => n < o,
        (Window::Keep(_), Window::All) => true,
        (Window::All, _) => false,
    };
    less(new.memory, old.memory) || less(new.state, old.state) || less(new.aggregates, old.aggregates) || less(new.dli, old.dli)
}

/// The windows the keeper of this state file last ran with: for a program that opens a
/// directory without a configuration of its own and must not keep less than it was told to.
/// `None` without a readable file.
pub fn recorded_history(state: &Path) -> Option<History> {
    std::fs::read(state).ok().and_then(|b| decode(&b)).map(|s| s.history)
}

/// For an offline check of a server directory: an absent file is fine, the error names one
/// that cannot be read or is damaged.
pub fn check(state: &Path) -> Result<(), String> {
    match std::fs::read(state) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", state.display())),
        Ok(bytes) => {
            decode(&bytes).map(|_| ()).ok_or_else(|| format!("{}: damaged: no history is released until it is removed (then after 7 days)", state.display()))
        }
    }
}

struct State {
    seen_ms: u64,
    not_before_ms: u64,
    why: Option<Reason>,
    history: History,
}

const HEADER: &str = "oliviadb-history 1";

fn window_text(w: Window) -> String {
    match w {
        Window::Keep(ms) => ms.to_string(),
        Window::All => "all".into(),
    }
}

/// Lines of text, the last one the CRC32C of those before it.
fn encode(s: &State) -> Vec<u8> {
    let why = match s.why {
        None => "-",
        Some(Reason::Upgrade) => "upgrade",
        Some(Reason::Shortened) => "shortened",
        Some(Reason::Stopped) => "stopped",
    };
    let h = &s.history;
    let body = format!(
        "{HEADER}\nseen {}\nwait {} {why}\nwindows {} {} {} {}\n",
        s.seen_ms,
        s.not_before_ms,
        window_text(h.memory),
        window_text(h.state),
        window_text(h.aggregates),
        window_text(h.dli),
    );
    format!("{body}crc {}\n", crc32c(body.as_bytes())).into_bytes()
}

fn decode(bytes: &[u8]) -> Option<State> {
    let text = std::str::from_utf8(bytes).ok()?;
    let (body, sum) = text.split_at(text.rfind("crc ")?);
    if sum != format!("crc {}\n", crc32c(body.as_bytes())) {
        return None;
    }
    let mut lines = body.lines();
    if lines.next()? != HEADER {
        return None;
    }
    let seen_ms = lines.next()?.strip_prefix("seen ")?.parse().ok()?;
    let (not_before, why) = lines.next()?.strip_prefix("wait ")?.split_once(' ')?;
    let why = match why {
        "-" => None,
        "upgrade" => Some(Reason::Upgrade),
        "shortened" => Some(Reason::Shortened),
        "stopped" => Some(Reason::Stopped),
        _ => return None,
    };
    let mut windows = lines.next()?.strip_prefix("windows ")?.split(' ');
    let mut next = || match windows.next()? {
        "all" => Some(Window::All),
        ms => ms.parse().ok().map(Window::Keep),
    };
    let history = History { memory: next()?, state: next()?, aggregates: next()?, dli: next()? };
    Some(State { seen_ms, not_before_ms: not_before.parse().ok()?, why, history })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("state.tmp");
    let mut f = crate::vfs::create_new_private(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
