// SPDX-License-Identifier: Apache-2.0
//! A damaged data block in a table of agent memory: a listing answers with all the records or
//! with an error, never with fewer of them or with an emptied text.
use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

fn open(d: &std::path::Path) -> Result<Memory, MemError> {
    let mut c = Config::new(d, oliviadb_testkit::key("master-7"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    Memory::open(c)
}

fn listings(m: &Memory) -> Result<(Vec<(u64, String)>, usize), MemError> {
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let p = Policy::allow_all();
    let eps = m.episodes_as(&v, "agent", Some("th"), &p, &HashMap::new())?.into_iter().map(|e| (e.id, e.text)).collect();
    let own = m.own_records(&v, &p, &HashMap::new(), &OwnFilter::default(), None, 10_000)?.0.len();
    Ok((eps, own))
}

fn tables(d: &std::path::Path) -> Vec<PathBuf> {
    let mut t: Vec<_> =
        std::fs::read_dir(d.join("durable")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "sst")).collect();
    t.sort();
    t
}

#[test]
fn a_listing_over_a_damaged_block_fails_instead_of_leaving_records_out() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-badblock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = open(&d).unwrap();
    for i in 0..300 {
        m.remember(&Remember {
            tenant: "acme".into(),
            principal: "agent".into(),
            thread: "th".into(),
            step_id: format!("s{i}"),
            text: format!("Note number {i}: the delivery of crate {i} is expected on day {}.", i % 30),
            at_ms: None,
            entities: vec![],
            claims: vec![],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        })
        .unwrap();
    }
    m.with_tree(true, |db| db.flush().unwrap());
    let all = listings(&m).unwrap();
    assert_eq!((all.0.len(), all.1), (300, 300));
    drop(m);

    let table = tables(&d).pop().unwrap();
    let good = std::fs::read(&table).unwrap();
    let mut wrong = vec![];
    for i in 1..40 {
        let at = good.len() * i / 40;
        let mut bad = good.clone();
        bad[at] ^= 0x40;
        std::fs::write(&table, &bad).unwrap();
        // An open that refuses is loud enough.
        let Ok(m) = open(&d) else { continue };
        // Twice: the second call must not be answered from what a failed one cached.
        for got in [listings(&m), listings(&m)].into_iter().flatten().filter(|got| *got != all) {
            let emptied = got.0.iter().filter(|e| e.1.is_empty()).count();
            wrong.push(format!("byte {at}: {} episodes ({emptied} without text), {} own records", got.0.len(), got.1));
        }
    }
    std::fs::write(&table, &good).unwrap();
    assert!(wrong.is_empty(), "listings that answered with less:\n{}", wrong.join("\n"));
    assert_eq!(listings(&open(&d).unwrap()).unwrap(), all);
    std::fs::remove_dir_all(&d).unwrap();
}
