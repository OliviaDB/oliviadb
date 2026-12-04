// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Agent memory under the write freeze: with every sync of its trees failing (injected by
//! the storage simulator), writes are refused with the retryable `Unavailable` (the
//! network API answers 503 with `retryable`), reads go on.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::*;
use std::sync::Arc;

fn rem(step: &str, text: &str) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t1".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

#[test]
fn writes_are_refused_retryably_while_frozen() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-freeze-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let node = oliviadb_core::Node::new(1 << 20, 64, usize::MAX);
    let opts = Options { node: Some(node.clone()), ..Options::default() };
    let durable = Db::open(v.clone(), "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(v, "session", opts, clock.clone()).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = clock;
    let m = Memory::open_with_trees(c, durable, session).unwrap();
    m.remember(&rem("s1", "Caroline works at Acme.")).unwrap();
    vfs.set_faults(Faults { sync_error: (1, 1), write_error: (1, 1), ..Faults::NONE });
    let first = m.remember(&rem("s2", "Caroline moved to Globex.")).unwrap_err();
    assert!(node.frozen().is_some(), "the node froze ({first})");
    let again = m.remember(&rem("s3", "Caroline likes hiking.")).unwrap_err();
    assert!(matches!(again, MemError::Unavailable(_)), "{again}");
    // Reads go on.
    vfs.set_faults(Faults::NONE);
    let r = m
        .recall(&Recall {
            tenant: "acme".into(),
            principal: "agent-a".into(),
            teams: vec![],
            thread: None,
            query: "Where does Caroline work?".into(),
            budget: 500,
            min_ts: None,
            known_at: None,
            valid_at: None,
            already: vec![],
        })
        .unwrap();
    assert!(!r.items.is_empty());
    let _ = std::fs::remove_dir_all(&d);
}
