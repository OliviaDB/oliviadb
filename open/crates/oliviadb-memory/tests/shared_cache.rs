// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `Config::cache_bytes`: the durable, session and agent-state trees on one block cache
//! hold and give back what was written, across a reopen, as with a cache per tree.

use oliviadb_memory::state::Put;
use oliviadb_memory::*;
use serde_json::json;

#[test]
fn one_cache_for_every_tree() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-sharedcache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let open = || {
        let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
        c.cache_bytes = Some(8 << 20);
        Memory::open(c).unwrap()
    };
    let ns = vec!["prefs".to_string()];
    let viewer = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    {
        let m = open();
        for (i, d) in [Durability::Durable, Durability::Session].into_iter().enumerate() {
            m.remember(&Remember {
                tenant: "acme".into(),
                principal: "agent-a".into(),
                thread: "t1".into(),
                step_id: format!("s{i}"),
                text: format!("Ann{i} works at Acme{i}."),
                at_ms: None,
                entities: vec![format!("Ann{i}")],
                claims: vec![ClaimIn { entity: format!("Ann{i}"), attr: "employer".into(), value: format!("Acme{i}"), valid_from: None, inferred: false }],
                durability: d,
                visibility: Visibility::Tenant,
            })
            .unwrap();
        }
        m.state.put("acme", "agent-a", &ns, "lang", json!({"lang": "de"}), &Put::default()).unwrap();
    }
    let m = open();
    for i in 0..2 {
        let f = m.entity_facts(&viewer, &format!("Ann{i}"), None, false).unwrap();
        assert_eq!(f.iter().map(|f| f.value.as_str()).collect::<Vec<_>>(), vec![format!("Acme{i}")], "{i}");
    }
    assert_eq!(m.state.get("acme", "agent-a", &ns, "lang").unwrap().unwrap().value["lang"], "de");
    let _ = std::fs::remove_dir_all(&d);
}
