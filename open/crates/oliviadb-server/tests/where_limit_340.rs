// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#340, `spec/native-protocol.md` 4.6: with `where`, `limit` is the most matches
//! a page holds; a page examines at most 1000 nodes; only a null `next` is the end; a `next` names
//! no node the caller may not see. Expected answers are worked out from that text and the data
//! written here, and nodes examined are told by the `next` (a count, not a time).

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema w version 1
aggregate Box {
  key id: string(4)
  1 name: string(8)
  child Item [n: string(6)] unique {
    1 colour: string(8)
    2 branch: string(4)
  }
}
profile clerk for service "svc" {
  consistency follower max_lag 1s, as_of allowed
  rows Box/Item where branch = $user.branch
  get Box/{id}
  get Box/{id}/Item/{n}
  list Box/{id}/Item limit 100
  insert Box
  insert Box/{id}/Item
  update Box/{id}/Item/{n}
}
profile other for service "other" {
  consistency follower max_lag 1s, as_of allowed
  rows Box/Item where branch = $user.branch
  get Box/{id}
  get Box/{id}/Item/{n}
  list Box/{id}/Item limit 100
  insert Box
  insert Box/{id}/Item
  update Box/{id}/Item/{n}
}
"#;

fn key(i: usize) -> String {
    format!("i{i:05}")
}

/// Box `id` with `n` items; item i has the colour and the branch `of` gives.
fn fill(t: &mut T, id: &str, n: usize, of: impl Fn(usize) -> (&'static str, &'static str)) {
    t.ok("POST", &format!("/v1/aggregates/Box/{id}"), json!({"fields": {"name": "b"}}));
    for i in 0..n {
        let (colour, branch) = of(i);
        as_branch(t, branch);
        t.ok("POST", &format!("/v1/aggregates/Box/{id}/Item/{}", key(i)), json!({"fields": {"colour": colour, "branch": branch}}));
    }
}

/// The caller's branch: the rows it reads and writes.
fn as_branch(t: &mut T, branch: &str) {
    t.caller.attrs.insert("branch".into(), branch.into());
}

fn page(t: &T, id: &str, q: &str) -> Value {
    t.run("GET", &format!("/v1/aggregates/Box/{id}/Item?{q}"), Value::Null).unwrap_or_else(|e| panic!("{q}: {} {}", e.status, e.detail))
}

const RED: &str = r#"where={"colour":"red"}"#;

fn keys(v: &Value) -> Vec<String> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["key"]["n"].as_str().unwrap().to_string()).collect()
}

/// Every page from the start: the keys of each and the `next` of each.
fn walk(t: &T, id: &str, q: &str) -> (Vec<Vec<String>>, Vec<Option<String>>) {
    let (mut pages, mut nexts, mut after) = (vec![], vec![], None::<String>);
    loop {
        let q = match &after {
            Some(a) => format!("{q}&after={a}"),
            None => q.to_string(),
        };
        let v = page(t, id, &q);
        after = v["next"].as_str().map(String::from);
        pages.push(keys(&v));
        nexts.push(after.clone());
        if after.is_none() {
            return (pages, nexts);
        }
    }
}

#[test]
fn a_page_holds_up_to_limit_matches() {
    let mut t = T::with_schema("wl-matches", SCHEMA);
    // Every tenth item is red: i00009, i00019, ... i00099.
    fill(&mut t, "B", 100, |i| (if i % 10 == 9 { "red" } else { "blue" }, "B1"));
    as_branch(&mut t, "B1");
    let (pages, nexts) = walk(&t, "B", &format!("{RED}&limit=3"));
    let all: Vec<String> = (0..10).map(|k| key(10 * k + 9)).collect();
    assert_eq!(pages, [all[0..3].to_vec(), all[3..6].to_vec(), all[6..9].to_vec(), all[9..].to_vec()]);
    // The server stopped at the third match of each page; the last page reached the end.
    assert_eq!(nexts, [Some(key(29)), Some(key(59)), Some(key(89)), None]);
    let desc = page(&t, "B", &format!("{RED}&limit=2&order=desc"));
    assert_eq!((keys(&desc), desc["next"].as_str()), (vec![key(99), key(89)], Some(key(89).as_str())));
}

#[test]
fn a_page_examines_at_most_1000_nodes_and_an_empty_one_is_not_the_end() {
    let mut t = T::with_schema("wl-budget", SCHEMA);
    fill(&mut t, "B", 1500, |i| (if i == 1200 { "red" } else { "blue" }, "B1"));
    as_branch(&mut t, "B1");
    let (pages, nexts) = walk(&t, "B", &format!("{RED}&limit=5"));
    assert_eq!(pages, [vec![], vec![key(1200)]]);
    // The 1000th node examined is i00999.
    assert_eq!(nexts, [Some(key(999)), None]);
    // A count examines `limit` nodes a page, as before.
    let v = page(&t, "B", &format!("{RED}&limit=100&count=true"));
    assert_eq!((v["count"].as_u64(), v["scanned"].as_u64(), v["next"].as_str()), (Some(0), Some(100), Some(key(99).as_str())));
}

#[test]
fn a_next_after_a_hidden_node_is_sealed() {
    let mut t = T::with_schema("wl-hidden", SCHEMA);
    // 1000 items of the caller's branch, none red; then hidden ones; then one red of the branch.
    fill(&mut t, "B", 2600, |i| match i {
        0..=899 => ("blue", "B1"),
        2500 => ("red", "B1"),
        _ => ("red", "B2"),
    });
    fill(&mut t, "C", 3, |_| ("red", "B1"));
    as_branch(&mut t, "B1");
    let (pages, nexts) = walk(&t, "B", &format!("{RED}&limit=5"));
    assert_eq!(pages, [vec![], vec![], vec![key(2500)]]);
    // Both stops are on hidden nodes (i00999 and i01999): neither key is told.
    for n in &nexts[..2] {
        let n = n.as_deref().unwrap();
        assert!(n.starts_with('!') && !n.contains("i00999") && !n.contains("i01999"), "{n}");
    }
    // A count passes over hidden nodes: its page holds nodes the rules admit, and neither
    // counts nor names the others (spec/native-protocol.md 4.6).
    let v = page(&t, "B", &format!("{RED}&limit=100&count=true&after={}", nexts[0].as_deref().unwrap()));
    assert_eq!((v["count"].as_u64(), v["scanned"].as_u64(), v["next"].as_str()), (Some(1), Some(1), None), "{v}");
    let sealed = nexts[0].clone().unwrap();
    // Another listing, and another principal, cannot use it.
    let e = t.run("GET", &format!("/v1/aggregates/Box/C/Item?{RED}&after={sealed}"), Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    t.caller.identity.principal = "other".into();
    let e = t.run("GET", &format!("/v1/aggregates/Box/B/Item?{RED}&after={sealed}"), Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}

#[test]
fn the_pages_at_one_version_are_the_unpaged_result_while_writes_go_on() {
    let mut t = T::with_schema("wl-asof", SCHEMA);
    fill(&mut t, "B", 60, |i| (if i % 4 == 0 { "red" } else { "blue" }, "B1"));
    as_branch(&mut t, "B1");
    let first = page(&t, "B", &format!("{RED}&limit=4"));
    let version = first["version"].as_str().map(String::from).unwrap_or_else(|| first["version"].to_string());
    let (mut got, mut after) = (keys(&first), first["next"].as_str().map(String::from));
    let mut round = 100;
    while let Some(a) = after {
        // Between two pages: a red one turns blue, a blue one red, a red one is added.
        t.ok("PATCH", &format!("/v1/aggregates/Box/B/Item/{}", key(round - 60)), json!({"fields": {"colour": "blue"}}));
        t.ok("PATCH", &format!("/v1/aggregates/Box/B/Item/{}", key(round - 59)), json!({"fields": {"colour": "red"}}));
        t.ok("POST", &format!("/v1/aggregates/Box/B/Item/{}", key(round)), json!({"fields": {"colour": "red", "branch": "B1"}}));
        round += 4;
        let v = page(&t, "B", &format!("{RED}&limit=4&as_of={version}&after={a}"));
        got.extend(keys(&v));
        after = v["next"].as_str().map(String::from);
    }
    assert_eq!(got, (0..60).step_by(4).map(key).collect::<Vec<_>>());
}

/// Run in a process of its own by the test below: fill a store and take the first page.
#[test]
fn first_page_in_another_process() {
    let Ok(dir) = std::env::var("WL_STORE") else { return };
    let mut t = T::open(std::path::Path::new(&dir), SCHEMA, "master-9");
    fill(&mut t, "B", 1200, |i| if i == 1100 { ("red", "B1") } else { ("red", "B2") });
    as_branch(&mut t, "B1");
    let v = page(&t, "B", &format!("{RED}&limit=5"));
    println!("\nNEXT={}", v["next"].as_str().unwrap());
}

/// A `next` is a position in the listing (4.6): a server process with the store's master key
/// goes on from it, so a paging loop survives a restart or another node of the pair.
#[test]
fn a_sealed_next_outlives_the_process_that_made_it() {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-sealed-next-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "first_page_in_another_process", "--nocapture"])
        .env("WL_STORE", &dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let next = text.lines().find_map(|l| l.strip_prefix("NEXT=")).unwrap_or_else(|| panic!("{text}")).to_string();
    assert!(next.starts_with('!'), "{next}");
    let mut t = T::open(&dir, SCHEMA, "master-9");
    as_branch(&mut t, "B1");
    let v = page(&t, "B", &format!("{RED}&limit=5&after={next}"));
    assert_eq!((keys(&v), v["next"].as_str()), (vec![key(1100)], None), "{v}");
    drop(t);
    // Under another master key it is nobody's: 422.
    let other = dir.with_extension("other");
    let _ = std::fs::remove_dir_all(&other);
    let mut t = T::open(&other, SCHEMA, "master-8");
    fill(&mut t, "B", 1, |_| ("red", "B1"));
    let e = t.run("GET", &format!("/v1/aggregates/Box/B/Item?{RED}&after={next}"), Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}
