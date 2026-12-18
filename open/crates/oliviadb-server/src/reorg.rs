// SPDX-License-Identifier: Apache-2.0
//! Server-local operator jobs. A job visits one physical tree at a time; it never
//! waits for the table writer while holding a memory or DL/I system lock.

use crate::{App, Caller, Problem, dli::Dli};
use oliviadb_core::sync::MutexExt;
use oliviadb_core::{Db, ReorgSpace};
use oliviadb_mcp::Profile;
use oliviadb_memory::Memory;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, mpsc::TryRecvError};
use std::time::{Duration, Instant};

pub(crate) const PATH: &str = "/v1/admin/reorg";

#[derive(Default)]
pub(crate) struct Jobs(Mutex<Option<Arc<Mutex<Value>>>>);

pub(crate) fn handle(app: &App, caller: &Caller, method: &str, query: &BTreeMap<String, String>, body: &[u8]) -> Result<(u16, Value), Problem> {
    if !caller.identity.profiles.contains(&Profile::Admin) {
        return Err(Problem::new(403, "forbidden", "reorg needs the admin profile"));
    }
    let bad = |detail| Problem::new(400, "invalid-request", detail);
    let missing = || Problem::new(404, "not-found", "no such reorg on this server (only the latest job is kept)");
    let mut latest = app.reorg.0.lock_ok();
    match method {
        "GET" => {
            if !body.is_empty() || query.keys().any(|k| k != "id") {
                return Err(bad("GET reorg accepts only an optional id query parameter"));
            }
            let id = query.get("id").map(|id| id.parse::<u64>().map_err(|_| bad("id must be a positive decimal integer"))).transpose()?;
            if id == Some(0) {
                return Err(bad("id must be a positive decimal integer"));
            }
            let report = latest.as_ref().ok_or_else(missing)?.lock_ok();
            if id.is_some_and(|id| report["id"].as_str().and_then(|s| s.parse().ok()) != Some(id)) {
                return Err(missing());
            }
            Ok((200, report.clone()))
        }
        "POST" => {
            if !query.is_empty() || !(body.is_empty() || serde_json::from_slice::<Value>(body).is_ok_and(|v| v.as_object().is_some_and(|v| v.is_empty()))) {
                return Err(bad("POST reorg accepts an empty body or object and no query parameters"));
            }
            let id = match latest.as_ref().map(|r| r.lock_ok()) {
                Some(r) if r["state"] == "running" => return Err(Problem::new(409, "conflict", "a reorg is running; inspect the latest job")),
                Some(r) => r["id"].as_str().unwrap().parse::<u64>().unwrap() + 1,
                None => 1,
            };
            let initial = json!({"id": id.to_string(), "state": "running", "trees": [], "before_bytes": 0, "after_bytes": 0});
            let report = Arc::new(Mutex::new(initial.clone()));
            let (mem, dli, external_native) = (app.core.memory().clone(), app.dli.clone(), app.external_native);
            let worker = report.clone();
            std::thread::Builder::new()
                .name("oliviadb-reorg".into())
                .spawn(move || run(&worker, &mem, dli.as_deref(), external_native))
                .map_err(|_| Problem::new(503, "unavailable", "could not start a reorg worker"))?;
            *latest = Some(report);
            Ok((202, initial))
        }
        _ => Err(Problem::new(405, "method-not-allowed", "GET or POST")),
    }
}

enum Tree<'a> {
    Memory(&'a Memory, bool),
    State(&'a Memory),
    Dli(&'a Dli, usize),
}

impl Tree<'_> {
    fn with<R>(&self, f: impl FnOnce(&mut Db) -> R) -> R {
        match *self {
            Tree::Memory(mem, durable) => mem.with_tree(durable, f),
            Tree::State(mem) => mem.state.with_tree(f),
            Tree::Dli(dli, i) => dli.engine().with_system(|s| f(s.db_mut(i))),
        }
    }

    fn rewrite(&self) -> Result<ReorgSpace, String> {
        let done = self.with(Db::request_reorg).map_err(|e| e.to_string())?;
        loop {
            // Errors pertaining to this job arrive on its completion channel. Other
            // errors (such as a preceding automatic compaction's failure) need not
            // stop it: the next maintain call installs or starts the requested job.
            let _ = self.with(Db::maintain);
            match done.try_recv() {
                Ok(result) => return result,
                Err(TryRecvError::Disconnected) => return Err("the tree closed before the rewrite was published".into()),
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

fn run(report: &Mutex<Value>, mem: &Memory, dli: Option<&Dli>, external_native: bool) {
    let start = Instant::now();
    let (mut before, mut after, mut failed) = (0, 0, false);
    let mut record = |name: &str, result: Result<ReorgSpace, String>| {
        let row = match result {
            Ok(space) => {
                before += space.before_bytes;
                after += space.after_bytes;
                json!({"tree": name, "before_bytes": space.before_bytes, "after_bytes": space.after_bytes})
            }
            Err(e) => {
                failed = true;
                json!({"tree": name, "error": e})
            }
        };
        let mut r = report.lock_ok();
        r["trees"].as_array_mut().unwrap().push(row);
        r["before_bytes"] = json!(before);
        r["after_bytes"] = json!(after);
    };
    for (name, tree) in [("memory/durable", Tree::Memory(mem, true)), ("memory/session", Tree::Memory(mem, false)), ("memory/state", Tree::State(mem))] {
        record(name, tree.rewrite());
    }
    if external_native {
        record("native/alternate", Err("an alternate native backend owns this storage; use its own maintenance utility".into()));
    }
    if let Some(dli) = dli {
        let count = dli.engine().with_system(|s| s.open_mapped_stores().map(|()| s.db_count()));
        match count {
            Ok(count) => {
                for i in 0..count {
                    record(&format!("dli/{i}"), Tree::Dli(dli, i).rewrite().map_err(|_| "DL/I tree rewrite failed; check the node's storage status".into()));
                }
            }
            // Do not rewrite any DL/I tree until all mapped stores are recovered.
            Err(_) => record("dli/mappings", Err("could not open every configured DL/I mapping; check the store configuration".into())),
        }
    }
    let mut r = report.lock_ok();
    r["state"] = json!(if failed { "failed" } else { "complete" });
    r["elapsed_ms"] = json!(start.elapsed().as_millis() as u64);
}
