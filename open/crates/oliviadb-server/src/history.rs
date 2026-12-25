// SPDX-License-Identifier: Apache-2.0
//! History release in the server (spec `server-limits.md` 15): the keeper is asked for every
//! tree, and a thread makes a round every so often.

use crate::App;
use oliviadb_core::retention::{Gate, History, Keeper, Window};
use oliviadb_memory::state::NATIVE_JOURNAL;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The name of the state tree (agent state and aggregates) at the keeper.
pub const STATE_TREE: &str = "state";
/// The file in the server directory the keeper keeps its times in.
pub const STATE_FILE: &str = "history.state";
/// Portions of journal entries one round trims of a state tree without native maintenance.
const TRIM_PORTIONS: usize = 32;
const TRIM_KEYS: usize = 1024;
const TRIM_BYTES: usize = 256 << 10;

/// Whether `dir` already holds data: what tells an upgrade from a new server.
pub fn had_data(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

fn window_text(w: Window) -> String {
    match w {
        Window::Keep(ms) => oliviadb_schema::ir::duration_text(ms),
        Window::All => "all".into(),
    }
}

/// The window in force per kind, for the start line. `aggregates` is the longest `history` of
/// the schema served, `None` without aggregates: they are stored with agent state, and that
/// store keeps the longer of the two.
pub fn effective(h: History, aggregates: Option<Window>) -> String {
    let (state, aggs) = match aggregates {
        Some(schema) => {
            let aggs = h.aggregates.longer(schema);
            (h.state.longer(aggs), Some(aggs))
        }
        None => (h.state, None),
    };
    let because = |got: Window, set: Window, why: &str| {
        if got == set { window_text(got) } else { format!("{} (because of {why})", window_text(got)) }
    };
    // The shared store keeps what either asks for.
    let aggs = match aggs {
        Some(a) => because(state, a, "state"),
        None => window_text(h.aggregates),
    };
    format!("history kept: memory {}, state {}, aggregates {aggs}, dli {}", window_text(h.memory), because(state, h.state, "aggregates"), window_text(h.dli))
}

impl App {
    /// Release history as `keeper` allows from now on. Call it last, after the schema and
    /// the data services are attached.
    pub fn set_history(&mut self, keeper: Arc<Keeper>) {
        self.core.memory().set_keeper(keeper.clone());
        if let Some(n) = &self.native {
            n.set_keeper(keeper.clone());
        }
        self.history = Some(keeper);
    }

    /// One round: what the keeper says now, and every tree released as far as it allows.
    pub fn release_history(&self) -> Result<Gate, String> {
        let Some(k) = &self.history else { return Ok(Gate::Open) };
        let gate = k.gate();
        if gate != Gate::Open {
            return Ok(gate);
        }
        self.core.memory().release_history().map_err(|e| e.to_string())?;
        match &self.native {
            Some(n) if !n.external() => n.release_history()?,
            _ => {
                let state = &self.core.memory().state;
                let wm = state.with_tree(|db| {
                    if let Some(t) = k.target(STATE_TREE, k.history().state, db.last_ts(), &[], db.gc_watermark()) {
                        oliviadb_core::journal::mark_before_release(db, NATIVE_JOURNAL, db.gc_watermark())?;
                        db.set_gc_watermark(t)?;
                    }
                    Ok::<_, oliviadb_core::Error>(db.gc_watermark())
                });
                let wm = wm.map_err(|e| e.to_string())?;
                for _ in 0..TRIM_PORTIONS {
                    let (_, more) =
                        state.with_tree(|db| oliviadb_core::journal::trim_marked(db, NATIVE_JOURNAL, wm, TRIM_KEYS, TRIM_BYTES)).map_err(|e| e.to_string())?;
                    if !more {
                        break;
                    }
                }
            }
        }
        Ok(gate)
    }

    /// Make a round now and then every `every`, on a thread of its own, while the returned
    /// handle and the application live. A gate that is not open is logged when it changes.
    pub fn spawn_history_release(self: &Arc<App>, every: Duration) -> HistoryRelease {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let weak = Arc::downgrade(self);
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let (lock, cvar) = &*stopped;
            let mut said = None;
            let mut delay = Duration::ZERO;
            loop {
                {
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (guard, _) = cvar.wait_timeout_while(guard, delay, |s| !*s).unwrap_or_else(|e| e.into_inner());
                    delay = every;
                    if *guard {
                        return;
                    }
                }
                let Some(app) = weak.upgrade() else { return };
                let now = match app.release_history() {
                    Ok(Gate::Open) => None,
                    Ok(Gate::Waiting { until_ms, why }) => Some(format!(
                        "nothing is released before {} ({why:?}); \"history\": \"all\" keeps everything",
                        oliviadb_schema::codec::timestamp_text((until_ms as i64).saturating_mul(1000))
                    )),
                    Ok(Gate::ClockBackwards) => Some("nothing is released: the clock is behind a time already seen".into()),
                    Ok(Gate::ClockJumped { .. }) => Some("nothing is released: the wall clock jumped".into()),
                    Ok(Gate::Damaged(e)) => Some(format!("nothing is released: {e}; removing the file starts a wait of 7 days")),
                    Err(e) => Some(format!("history release: {e}")),
                };
                if now != said
                    && let Some(text) = &now
                {
                    crate::elog!("oliviadb-server history: {text}");
                }
                said = now;
            }
        });
        HistoryRelease { stop, thread: Some(thread) }
    }
}

/// The thread of [`App::spawn_history_release`]; dropping the handle stops it.
pub struct HistoryRelease {
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for HistoryRelease {
    fn drop(&mut self) {
        *self.stop.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.stop.1.notify_all();
        if let Some(t) = self.thread.take()
            && t.thread().id() != std::thread::current().id()
        {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_line_names_the_effective_window() {
        let day = Window::Keep(oliviadb_core::retention::DAY_MS);
        let month = Window::Keep(oliviadb_core::retention::DEFAULT_MS);
        let h = History { state: day, ..History::default() };
        assert_eq!(effective(h, Some(month)), "history kept: memory 30d, state 30d (because of aggregates), aggregates 30d, dli 30d");
        let h = History { aggregates: day, ..History::default() };
        assert_eq!(effective(h, Some(day)), "history kept: memory 30d, state 30d, aggregates 30d (because of state), dli 30d");
        assert_eq!(effective(History { state: day, ..h }, None), "history kept: memory 30d, state 1d, aggregates 1d, dli 30d");
    }
}
