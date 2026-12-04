// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! A write that replication does not confirm in time is done on this node: memory and the
//! agent-state store answer `Unconfirmed` (outcome unknown, with the version it is in),
//! never the retryable `Unavailable`, which means "not done" (docs/ha.md, "Outcome
//! unknown"). A refusal before the write (the gate does not admit) stays `Unavailable`
//! and leaves nothing behind.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::state::{Put, StateError};
use oliviadb_memory::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Admits while `open`; confirms writes only while `confirm`.
struct Silent {
    open: AtomicBool,
    confirm: AtomicBool,
}

impl ReplicationGate for Silent {
    fn admit(&self) -> Result<(), String> {
        if self.open.load(Ordering::SeqCst) { Ok(()) } else { Err("standby behind: durable writes blocked".into()) }
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        if self.confirm.load(Ordering::SeqCst) { Ok(()) } else { Err("standby did not confirm within 400 ms".into()) }
    }
    fn visible_ts(&self) -> u64 {
        u64::MAX
    }
    fn wait_state_replicated(&self, _: u64) -> Result<(), String> {
        if self.confirm.load(Ordering::SeqCst) { Ok(()) } else { Err("standby did not confirm within 400 ms".into()) }
    }
}

#[test]
fn unconfirmed_writes_are_not_retryable_and_refusals_are_not_done() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-unconfirmed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v: Arc<dyn Vfs> = SimVfs::new(5);
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let opts = Options::default();
    let durable = Db::open(v.clone(), "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(v.clone(), "session", opts.clone(), clock.clone()).unwrap();
    let state = Db::open(v, "state", opts, clock.clone()).unwrap();
    let gate = Arc::new(Silent { open: AtomicBool::new(true), confirm: AtomicBool::new(false) });
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = clock;
    c.gate = Some(gate.clone());
    let m = Memory::open_with_state(c, durable, session, Some(state)).unwrap();
    let ns = vec!["docs".to_string()];
    let put = Put { tenant_visible: false, ..Default::default() };

    // Done here, not confirmed: the outcome is unknown, and the document is there.
    let e = m.state.put("t", "p", &ns, "d1", serde_json::json!({"v": 1}), &put).unwrap_err();
    let StateError::Unconfirmed { version, .. } = &e else { panic!("{e}") };
    assert!(*version > 0);
    assert!(e.to_string().starts_with(OUTCOME_UNKNOWN), "{e}");
    assert_eq!(m.state.get("t", "p", &ns, "d1").unwrap().map(|i| i.value), Some(serde_json::json!({"v": 1})));
    let e = m.set_core("t", "p", "core text").unwrap_err();
    assert!(matches!(e, MemError::Unconfirmed { .. }), "{e}");
    assert!(e.to_string().starts_with(OUTCOME_UNKNOWN), "{e}");

    // Refused before the write: retryable, and nothing is written.
    gate.open.store(false, Ordering::SeqCst);
    let e = m.state.put("t", "p", &ns, "d2", serde_json::json!({"v": 2}), &put).unwrap_err();
    assert!(matches!(e, StateError::Unavailable(_)), "{e}");
    gate.open.store(true, Ordering::SeqCst);
    assert_eq!(m.state.get("t", "p", &ns, "d2").unwrap(), None);

    // REMEMBER is idempotent per step id across an unconfirmed attempt: sent again it
    // replays the first result (not a second episode), acknowledged once confirmed.
    let rem = Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "th".into(),
        step_id: "s1".into(),
        text: "Ann works at Acme.".into(),
        at_ms: None,
        entities: vec!["Ann".into()],
        claims: vec![ClaimIn { entity: "Ann".into(), attr: "employer".into(), value: "Acme".into(), valid_from: None, inferred: false }],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    };
    let e = m.remember(&rem).unwrap_err();
    assert!(matches!(e, MemError::Unconfirmed { .. }), "{e}");
    let e = m.remember(&rem).unwrap_err();
    assert!(matches!(e, MemError::Unconfirmed { .. }), "the replay waits for the confirmation too: {e}");
    gate.confirm.store(true, Ordering::SeqCst);
    let again = m.remember(&rem).unwrap();
    assert!(again.replayed);
    let fresh = m.remember(&Remember { step_id: "s2".into(), ..rem.clone() }).unwrap();
    assert!(!fresh.replayed && fresh.episode != again.episode);
    let _ = std::fs::remove_dir_all(&d);
}
