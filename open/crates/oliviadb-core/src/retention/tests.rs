// SPDX-License-Identifier: Apache-2.0
//! spec server-limits.md 15, on moved clocks.

use super::*;
use crate::clock::{LOGICAL_BITS, ManualClock};

/// 2026-01-01T00:00:00Z.
const T0: u64 = 1_767_225_600_000;

struct Rig {
    dir: PathBuf,
    wall: Arc<ManualClock>,
    mono: Arc<ManualClock>,
}

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("oliviadb-retention-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig { dir, wall: Arc::new(ManualClock::new(T0)), mono: Arc::new(ManualClock::new(1)) }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("history.state")
    }

    fn open(&self, history: History, had_data: bool) -> Keeper {
        Keeper::open(self.file(), history, had_data, self.wall.clone(), self.mono.clone())
    }

    /// Time passes on both clocks, the server looking every hour.
    fn run(&self, k: &Keeper, ms: u64) -> Gate {
        let mut left = ms;
        loop {
            let step = left.min(HOUR_MS);
            self.wall.advance(step);
            self.mono.advance(step);
            left -= step;
            let g = k.gate();
            if left == 0 {
                return g;
            }
        }
    }

    fn now(&self) -> u64 {
        self.wall.now_millis()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn at(ms: u64) -> u64 {
    ms << LOGICAL_BITS
}

const MONTH: Window = Window::Keep(DEFAULT_MS);

#[test]
fn a_new_directory_releases_what_is_older_than_the_window() {
    let r = Rig::new("new");
    let k = r.open(History::default(), false);
    assert_eq!(k.gate(), Gate::Open);
    r.run(&k, 40 * DAY_MS);
    assert_eq!(k.target("state", MONTH, at(r.now()), &[], 0), Some(at(r.now() - DEFAULT_MS)));
    // Never past the last version, never back, and nothing with `all`.
    assert_eq!(k.target("state", MONTH, at(T0), &[], 0), Some(at(T0)));
    assert_eq!(k.target("state", MONTH, at(r.now()), &[], at(r.now())), None);
    assert_eq!(k.target("state", Window::All, at(r.now()), &[], 0), None);
}

#[test]
fn the_first_start_on_existing_data_waits_seven_days_across_restarts() {
    let r = Rig::new("upgrade");
    let until = T0 + UPGRADE_WAIT_MS;
    let k = r.open(History::default(), true);
    assert_eq!(k.gate(), Gate::Waiting { until_ms: until, why: Reason::Upgrade });
    assert_eq!(k.target("state", MONTH, at(r.now()), &[], 0), None);
    r.run(&k, 3 * DAY_MS);
    drop(k);
    let k = r.open(History::default(), true);
    assert_eq!(k.gate(), Gate::Waiting { until_ms: until, why: Reason::Upgrade });
    assert_eq!(r.run(&k, 4 * DAY_MS), Gate::Open);
}

#[test]
fn a_shorter_window_waits_a_day_and_a_longer_one_does_not() {
    let r = Rig::new("shorter");
    let k = r.open(History::default(), false);
    r.run(&k, DAY_MS);
    drop(k);
    let longer = History::all_kinds(Window::Keep(60 * DAY_MS));
    assert_eq!(r.open(longer, true).gate(), Gate::Open);
    let shorter = History { dli: Window::Keep(DAY_MS), ..longer };
    let k = r.open(shorter, true);
    let until = r.now() + WAIT_MS;
    assert_eq!(k.gate(), Gate::Waiting { until_ms: until, why: Reason::Shortened });
    assert_eq!(r.run(&k, DAY_MS), Gate::Open);
}

#[test]
fn a_long_stop_waits_a_day() {
    let r = Rig::new("stopped");
    assert_eq!(r.open(History::default(), false).gate(), Gate::Open);
    r.wall.advance(3 * DAY_MS);
    let k = r.open(History::default(), true);
    assert_eq!(k.gate(), Gate::Waiting { until_ms: r.now() + WAIT_MS, why: Reason::Stopped });
}

#[test]
fn a_clock_that_jumps_or_goes_back_releases_nothing() {
    let r = Rig::new("jump");
    let k = r.open(History::default(), false);
    r.run(&k, DAY_MS);
    r.wall.advance(60 * DAY_MS);
    // Also before the next look at the clocks.
    assert_eq!(k.target("state", MONTH, at(r.now()), &[], 0), None);
    assert_eq!(k.gate(), Gate::ClockJumped { by_ms: 60 * DAY_MS });
    assert_eq!(k.target("state", MONTH, at(r.now()), &[], 0), None);
    // Still so an hour later: the jump is not forgotten.
    assert_eq!(r.run(&k, HOUR_MS), Gate::ClockJumped { by_ms: 60 * DAY_MS });
    r.wall.0.store(T0, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(k.gate(), Gate::ClockBackwards);
    assert_eq!(k.target("state", MONTH, at(T0), &[], 0), None);
}

#[test]
fn a_damaged_state_file_releases_nothing() {
    let r = Rig::new("damaged");
    assert_eq!(r.open(History::default(), false).gate(), Gate::Open);
    assert_eq!(check(&r.file()), Ok(()));
    assert_eq!(check(&r.dir.join("absent")), Ok(()));
    let mut bytes = std::fs::read(r.file()).unwrap();
    let n = bytes.len() / 2;
    bytes[n] ^= 1;
    std::fs::write(r.file(), &bytes).unwrap();
    assert!(check(&r.file()).unwrap_err().contains("history.state: damaged"));
    let k = r.open(History::default(), true);
    assert!(matches!(k.gate(), Gate::Damaged(_)), "{:?}", k.gate());
    r.run(&k, 40 * DAY_MS);
    assert_eq!(k.target("state", MONTH, at(r.now()), &[], 0), None);
    // The file is left as it is: removing it is the operator's decision.
    assert_eq!(std::fs::read(r.file()).unwrap(), bytes);
}

#[test]
fn readers_hold_for_the_window_writers_and_stored_positions_until_they_end() {
    let r = Rig::new("holders");
    let k = r.open(History::default(), false);
    r.run(&k, 40 * DAY_MS);
    let old = at(T0 + DAY_MS);
    let last = |r: &Rig| at(r.now());
    let reader = k.hold("state", old, Holder::Reader);
    let writer_elsewhere = k.hold("memory", at(T0), Holder::Writer);
    assert_eq!(k.target("state", MONTH, last(&r), &[], 0), Some(old));
    assert!(!reader.ended(MONTH));
    r.run(&k, DEFAULT_MS + HOUR_MS);
    assert!(reader.ended(MONTH));
    assert_eq!(k.target("state", MONTH, last(&r), &[], 0), Some(at(r.now() - DEFAULT_MS)));
    let writer = k.hold("state", old, Holder::Writer);
    r.run(&k, 2 * DEFAULT_MS);
    assert_eq!(k.target("state", MONTH, last(&r), &[], 0), Some(old));
    drop(writer);
    // A stored position (an index or a view that has not read further) holds for ever.
    assert_eq!(k.target("state", MONTH, last(&r), &[old], 0), Some(old));
    drop(writer_elsewhere);
}
