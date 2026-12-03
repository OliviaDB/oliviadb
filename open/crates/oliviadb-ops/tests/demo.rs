// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The demo bank (`oliviadb demo`), read back through agent views of the replica. Expected
//! values come from the bank's own arithmetic, computed here from what is read: every
//! account's balance is the sum of its transactions (at the latest source time and as of
//! an earlier day, counting only the transactions of the days before), a closed account
//! holds nothing; the customer count is the one asked for; the teller sees no tax id; a
//! branch agent sees only its branch's customers; the same seed gives the same bank.

use oliviadb_dli::{Runtime, System};
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_dli_view::replica::ReplicaSource;
use oliviadb_ops::demo::{DAY_MS, DAY0_MS, DemoSpec};
use serde_json::Value;
use std::sync::{Arc, Mutex};

struct Bank {
    view: oliviadb_memory::operational::AgentView,
}

impl Bank {
    /// Every node under a list path (all pages).
    fn list(&self, path: &str, as_of: Option<u64>) -> Vec<Value> {
        let mut out = vec![];
        let mut page: Option<String> = None;
        loop {
            let r = self.view.read(path, as_of, page.as_deref(), 100).unwrap_or_else(|e| panic!("{path}: {e}"));
            out.extend(r["nodes"].as_array().cloned().unwrap_or_default());
            match r["next"].as_str() {
                Some(n) => page = Some(n.to_string()),
                None => return out,
            }
        }
    }
}

/// The demo's replica, opened once: a store has one opener at a time, so views of the same
/// replica share its system.
type Replica = (Arc<Mutex<System>>, Arc<ReplicaSource>);

fn replica(dir: &std::path::Path) -> Replica {
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), dir.join("replica").to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.load_library(&dir.join("library")).unwrap();
    let sys = Arc::new(Mutex::new(sys));
    let src = Arc::new(ReplicaSource::new(sys.clone(), &["BANKDB"], Runtime::EBCDIC).unwrap());
    (sys, src)
}

fn open((sys, src): &Replica, psb: &str, user: &[(&str, &str)]) -> Bank {
    let (sys, src) = (sys.clone(), src.clone());
    let psb = AgentPsb::parse(psb).unwrap();
    let user = user.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Bank { view: oliviadb_dli_view::agent_view(src, &sys, &psb, user, None).unwrap() }
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-demo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn num(v: &Value) -> i64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or_else(|| panic!("not a number: {v}"))
}

/// (customers, accounts, closed accounts) checked: balances equal the sums of the
/// transactions visible at `as_of` (only transactions numbered before `before` count).
fn check_balances(b: &Bank, as_of: Option<u64>, before: &str) -> (usize, usize, usize) {
    let custs = b.list("BANKDB/CUST", as_of);
    let (mut accts, mut closed) = (0, 0);
    for c in &custs {
        assert_eq!(c["fields"]["TAXID"], "[masked]", "{c}");
        let cp = c["path"].as_str().unwrap();
        for a in b.list(&format!("{cp}/ACCT"), as_of) {
            let ap = a["path"].as_str().unwrap();
            let txns = b.list(&format!("{ap}/TXN"), as_of);
            for t in &txns {
                assert!(t["fields"]["TXNNO"].as_str().unwrap() < before, "{t} is after the as-of time");
            }
            let sum: i64 = txns.iter().map(|t| num(&t["fields"]["AMTCENTS"])).sum();
            assert_eq!(num(&a["fields"]["BALCENTS"]), sum, "{ap}: balance and transactions");
            if a["fields"]["STATUS"] == "C" {
                assert_eq!(sum, 0, "{ap} closed with money in it");
                closed += 1;
            }
            accts += 1;
        }
    }
    (custs.len(), accts, closed)
}

#[test]
fn the_demo_bank_adds_up() {
    let d = tmp("bank");
    let spec = DemoSpec { customers: 60, days: 40, seed: 7 };
    let (units, changes) = oliviadb_ops::demo::generate(&d, spec).unwrap();
    assert!(units > 60 && changes > units, "{units} {changes}");
    // A second run into the same directory is refused (the store is there).
    assert!(oliviadb_ops::demo::generate(&d, spec).is_err());
    let rep = replica(&d);
    let teller = open(&rep, oliviadb_ops::demo::TELLER, &[]);
    let (c, a, closed) = check_balances(&teller, None, "99999999");
    assert_eq!(c, 60);
    assert!((60..=180).contains(&a), "{a} accounts");
    eprintln!("latest: {c} customers, {a} accounts, {closed} closed");
    // As of the start of day 20 (2026-01-21): only what happened before.
    let t = DAY0_MS + 20 * DAY_MS;
    let (c20, a20, _) = check_balances(&teller, Some(t), "20260121");
    assert_eq!((c20, a20), (c, a), "customers and accounts all exist from day 0");
    // As of before the first unit: refused (nothing was applied yet).
    let e = teller.view.read("BANKDB/CUST", Some(DAY0_MS), None, 10).unwrap_err();
    assert!(e.contains("nothing applied"), "{e}");

    // A branch agent: its branch's customers only, no tax id at all.
    let north = open(&rep, &oliviadb_ops::demo::branch_psb(), &[("branch", "NORTH")]);
    // A second opener of the same replica is refused while the first holds it.
    let again = System::open(oliviadb_core::vfs::OsVfs::arc(), d.join("replica").to_str().unwrap(), oliviadb_core::Options::default());
    assert!(matches!(again, Err(oliviadb_dli::Error::Engine(oliviadb_core::Error::InUse(_)))), "{:?}", again.err());
    let ns = north.list("BANKDB/CUST", None);
    assert!(!ns.is_empty() && ns.len() < c, "{} of {c}", ns.len());
    for n in &ns {
        assert_eq!(n["fields"]["BRANCH"], "NORTH", "{n}");
        assert!(n["fields"].get("TAXID").is_none(), "{n}");
    }
    let all_north = teller.list("BANKDB/CUST", None).iter().filter(|x| x["fields"]["BRANCH"] == "NORTH").count();
    assert_eq!(ns.len(), all_north);

    // The same seed gives the same bank; another seed another one.
    let d2 = tmp("same");
    oliviadb_ops::demo::generate(&d2, spec).unwrap();
    let names = |b: &Bank| b.list("BANKDB/CUST", None).iter().map(|x| x["fields"].clone()).collect::<Vec<_>>();
    assert_eq!(names(&open(&replica(&d2), oliviadb_ops::demo::TELLER, &[])), names(&teller));
    let d3 = tmp("other");
    oliviadb_ops::demo::generate(&d3, DemoSpec { seed: 8, ..spec }).unwrap();
    assert_ne!(names(&open(&replica(&d3), oliviadb_ops::demo::TELLER, &[])), names(&teller));
    for x in [d, d2, d3] {
        let _ = std::fs::remove_dir_all(x);
    }
}

#[test]
fn oliviadb_demo_command() {
    let d = tmp("cmd");
    let mut out = vec![];
    let code = oliviadb_ops::cli::run(
        &["demo".into(), "--out".into(), d.display().to_string(), "--customers".into(), "12".into(), "--days".into(), "5".into()],
        &mut out,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
    assert!(String::from_utf8_lossy(&out).contains("12 customers"));
    // The integrity check finds it clean.
    let mut out = vec![];
    let code = oliviadb_ops::cli::run(
        &["check".into(), "--store".into(), d.join("replica").display().to_string(), "--lib".into(), d.join("library").display().to_string()],
        &mut out,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
    let _ = std::fs::remove_dir_all(d);
}
