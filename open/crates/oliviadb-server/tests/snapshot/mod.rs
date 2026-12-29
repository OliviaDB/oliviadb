// SPDX-License-Identifier: Apache-2.0
//! A subtree that is replaced whole, again and again, for the tests of "a tree read sees one
//! version" (OliviaDB/oliviadb#1023). What a reader must see follows from the writer alone: every
//! node carries the generation of the root, generation `g` has `2 + g % 3` boxes of two items
//! each, and the items add up to 100.

use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const SCHEMA: &str = r#"schema snap version 1
aggregate Crate {
  key id: string(4)
  1 gen: int64
  child Box [id: string(12)] unique {
    1 gen: int64
    child Item [id: string(4)] unique {
      1 gen: int64
      2 amount: int64
    }
  }
}
profile all for service "svc" {
  consistency strong, as_of allowed
  get Crate/{id}/**
  list Crate/{id}/Box
  list Crate/{id}/Box/{b}/Item
  insert Crate
  update Crate/{id}
  delete Crate/{id}/Box/{b}
  insert Crate/{id}/Box
  insert Crate/{id}/Box/{b}/Item
}
"#;

fn boxes(g: i64) -> i64 {
    2 + g % 3
}

/// The operations that turn generation `g - 1` into generation `g`.
pub fn rewrite(g: i64) -> Vec<Value> {
    let mut ops = vec![];
    if g == 0 {
        ops.push(json!({"op": "insert", "path": "Crate/C1", "fields": {"gen": 0}}));
    } else {
        ops.push(json!({"op": "update", "path": "Crate/C1", "fields": {"gen": g}}));
        ops.extend((0..boxes(g - 1)).map(|b| json!({"op": "delete", "path": format!("Crate/C1/Box/{}-{b}", g - 1)})));
    }
    let n = boxes(g) * 2;
    for b in 0..boxes(g) {
        ops.push(json!({"op": "insert", "path": format!("Crate/C1/Box/{g}-{b}"), "fields": {"gen": g}}));
        for i in 0..2 {
            // The last item takes the remainder, so the sum is 100 in every generation.
            let amount = if b * 2 + i == n - 1 { 100 - (100 / n) * (n - 1) } else { 100 / n };
            ops.push(json!({"op": "insert", "path": format!("Crate/C1/Box/{g}-{b}/Item/{i}"), "fields": {"gen": g, "amount": amount}}));
        }
    }
    ops
}

/// `tree` is one generation, whole.
pub fn check(tree: &Value) {
    let int = |v: &Value| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or_else(|| panic!("not a number in {tree}"));
    let g = int(&tree["fields"]["gen"]);
    let found = tree["children"]["Box"].as_array().unwrap_or_else(|| panic!("no boxes: {tree}"));
    assert_eq!(found.len() as i64, boxes(g), "boxes of generation {g}: {tree}");
    let mut sum = 0;
    for b in found {
        assert_eq!(int(&b["fields"]["gen"]), g, "a box of another generation: {tree}");
        let items = b["children"]["Item"].as_array().unwrap_or_else(|| panic!("a box without items: {tree}"));
        assert_eq!(items.len(), 2, "{tree}");
        for i in items {
            assert_eq!(int(&i["fields"]["gen"]), g, "an item of another generation: {tree}");
            sum += int(&i["fields"]["amount"]);
        }
    }
    assert_eq!(sum, 100, "{tree}");
}

/// A thread that writes generation after generation until it is dropped.
pub struct Writer {
    stop: Arc<AtomicBool>,
    pub generations: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Writer {
    /// Writes generation 0 and goes on in the background; `txn` commits one list of operations.
    pub fn start(txn: impl Fn(Vec<Value>) + Send + 'static) -> Writer {
        txn(rewrite(0));
        let stop = Arc::new(AtomicBool::new(false));
        let generations = Arc::new(AtomicU64::new(0));
        let (s, n) = (stop.clone(), generations.clone());
        let thread = std::thread::spawn(move || {
            let mut g = 0;
            while !s.load(Ordering::Relaxed) {
                g += 1;
                txn(rewrite(g));
                n.store(g as u64, Ordering::Relaxed);
            }
        });
        Writer { stop, generations, thread: Some(thread) }
    }

    /// Stops the writer; the reads made meanwhile must have overlapped many rewrites.
    pub fn finish(mut self, reads: u32) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().expect("the writer");
        let generations = self.generations.load(Ordering::Relaxed);
        assert!(reads > 20 && generations > 20, "too little overlap: {reads} reads, {generations} rewrites");
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
