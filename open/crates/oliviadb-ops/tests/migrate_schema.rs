// SPDX-License-Identifier: Apache-2.0
//! Schema steps (`NAME.olv`) inside `oliviadb migrate` (docs/migrations.md), offline: planned against
//! the store's deployed schema, applied to the store, recorded in the same commit, interleaved with
//! data steps that need the server. Expected outcomes follow from spec/schema.md 4.5 (what `plan`
//! refuses and allows, the version rule) and from the rules of the command: steps run in the order of
//! their names, a recorded step is not run again, a changed step is refused, a run stops (exit 4) at
//! a step for the other kind of run.

use oliviadb_backfill::{Api, ApiError, Options};
use oliviadb_ops::cli::run;
use oliviadb_ops::migrate_cmd::{Config, End, read_items, run_items};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-ops-migrate-schema-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("store")).unwrap();
    std::fs::create_dir_all(d.join("migrations")).unwrap();
    d
}

const V1: &str = "schema bank version 1\naggregate Account {\n  key id: string(6)\n  1 balance: decimal(9,2)\n}\n";
const V2: &str = "schema bank version 2\naggregate Account {\n  key id: string(6)\n  1 balance: decimal(9,2)\n  2 balance_v2: decimal(9,4)\n}\n";
const V3: &str =
    "schema bank version 3\naggregate Account {\n  key id: string(6)\n  1 balance: decimal(9,2)\n  2 balance_v2: decimal(9,4)\n  3 owner: string(20)\n}\n";
// The key's length changes: breaking (spec/schema.md 4.5, a key part's type).
const BREAK: &str = "schema bank version 2\naggregate Account {\n  key id: string(8)\n  1 balance: decimal(9,2)\n}\n";
const COPY: &str = "for Account set balance_v2 = balance where balance_v2 = default\n";

fn put(d: &Path, name: &str, text: &str) {
    std::fs::write(d.join("migrations").join(name), text).unwrap();
}

fn deployed_version(d: &Path) -> Option<i64> {
    let tree = oliviadb_ops::schema_cmd::step_tree(&d.join("store"));
    let sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), tree.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.deployed_schema(u64::MAX).unwrap().map(|j| oliviadb_schema::canon::parse_json(&j).unwrap().version)
}

/// A server that holds nothing: empty listings and the agent state of the step records.
#[derive(Default)]
struct Mock {
    state: HashMap<String, Value>,
}

impl Api for Mock {
    fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ApiError> {
        match (method, path) {
            ("POST", "/v1/state/get") => {
                let k = body.unwrap()["key"].as_str().unwrap().to_string();
                self.state.get(&k).map(|v| json!({"value": v, "version": 1})).ok_or_else(|| ApiError::new(404, "no such document"))
            }
            ("POST", "/v1/state/put") => {
                let b = body.unwrap();
                self.state.insert(b["key"].as_str().unwrap().to_string(), b["value"].clone());
                Ok(json!({"version": 2}))
            }
            ("GET", p) if p.starts_with("/v1/aggregates/") => Ok(json!({"nodes": []})),
            _ => Err(ApiError::new(500, format!("unexpected {method} {path}"))),
        }
    }
}

fn step(d: &Path, api: Option<&mut Mock>, allow: bool, dry: bool) -> Result<(Vec<(String, String)>, End), String> {
    let items = read_items(&d.join("migrations"))?;
    let store = d.join("store");
    let cfg = Config {
        store: Some(&store),
        api: api.map(|a| a as &mut dyn Api),
        opts: Options { dry_run: dry, ..Options::default() },
        allow_breaking: allow,
        materialize: false,
        filled: vec![],
    };
    let (lines, end) = run_items(&items, cfg, &mut |_| {}, None)?;
    Ok((lines.into_iter().map(|l| (l.step, l.status)).collect(), end))
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn schema_and_data_steps_interleave_in_two_kinds_of_run() {
    let d = tmp("interleave");
    put(&d, "V001_bank.olv", V1);
    put(&d, "V002_copy.step", COPY);
    put(&d, "V003_more.olv", V2);
    put(&d, "V004_copy.step", COPY);
    // Offline run: the first schema step is applied, the run stops at the data step.
    let (l, end) = step(&d, None, false, false).unwrap();
    assert_eq!(l, pairs(&[("V001_bank", "applied")]));
    assert!(matches!(&end, End::Paused(m) if m.starts_with("V002_copy is a data step")), "{end:?}");
    assert_eq!(deployed_version(&d), Some(1));
    // With the server: V001 is known as applied, the data step runs, the run stops at the schema step.
    let mut m = Mock::default();
    let (l, end) = step(&d, Some(&mut m), false, false).unwrap();
    assert_eq!(l, pairs(&[("V001_bank", "already applied"), ("V002_copy", "applied")]));
    assert!(matches!(&end, End::Paused(m) if m.starts_with("V003_more is a schema step")), "{end:?}");
    assert_eq!(deployed_version(&d), Some(1), "the server's run does not touch the store");
    // Offline again: the data step done is passed, the next schema step applied.
    let (l, end) = step(&d, None, false, false).unwrap();
    assert_eq!(l, pairs(&[("V001_bank", "already applied"), ("V002_copy", "already applied"), ("V003_more", "applied")]));
    assert!(matches!(end, End::Paused(_)));
    assert_eq!(deployed_version(&d), Some(2));
    let (l, end) = step(&d, Some(&mut m), false, false).unwrap();
    assert_eq!(l.last().unwrap(), &("V004_copy".to_string(), "applied".to_string()));
    assert!(matches!(end, End::Done));
}

#[test]
fn a_crash_between_schema_steps_goes_on_after_the_last_recorded_step() {
    let d = tmp("crash");
    put(&d, "V001.olv", V1);
    put(&d, "V002.olv", V2);
    put(&d, "V003.olv", V3);
    let items = read_items(&d.join("migrations")).unwrap();
    let store = d.join("store");
    let cfg = Config { store: Some(&store), api: None, opts: Options::default(), allow_breaking: false, materialize: false, filled: vec![] };
    let mut kill = |n: &str| if n == "V001" { Err("killed".to_string()) } else { Ok(()) };
    let r = run_items(&items, cfg, &mut |_| {}, Some(&mut kill));
    assert_eq!(r.err().as_deref(), Some("killed"));
    assert_eq!(deployed_version(&d), Some(1));
    // The mirror may be lost with the crash; the registry's record is what counts.
    let _ = std::fs::remove_file(store.join("migrations.json"));
    let (l, end) = step(&d, None, false, false).unwrap();
    assert_eq!(l, pairs(&[("V001", "already applied"), ("V002", "applied"), ("V003", "applied")]));
    assert!(matches!(end, End::Done));
    assert_eq!(deployed_version(&d), Some(3));
    // The mirror is back, so a run with the server can check the order.
    let mut m = Mock::default();
    let (l, _) = step(&d, Some(&mut m), false, false).unwrap();
    assert!(l.iter().all(|(_, s)| s == "already applied"), "{l:?}");
}

#[test]
fn a_breaking_schema_is_refused_unless_allowed_and_nothing_is_recorded() {
    let d = tmp("breaking");
    put(&d, "V001.olv", V1);
    put(&d, "V002.olv", BREAK);
    let (l, end) = step(&d, None, false, false).unwrap();
    assert_eq!(l, pairs(&[("V001", "applied")]));
    let End::Refused(m) = end else { panic!("{end:?}") };
    assert!(m.contains("REFUSED") && m.contains("plan refused: breaking changes"), "{m}");
    assert_eq!(deployed_version(&d), Some(1));
    // Refused again, not recorded as done: the same answer.
    assert!(matches!(step(&d, None, false, false).unwrap().1, End::Refused(_)));
    let (l, end) = step(&d, None, true, false).unwrap();
    assert_eq!(l, pairs(&[("V001", "already applied"), ("V002", "applied")]));
    assert!(matches!(end, End::Done));
    assert_eq!(deployed_version(&d), Some(2));
}

#[test]
fn a_dry_run_plans_the_first_pending_schema_step_and_applies_nothing() {
    let d = tmp("dry");
    put(&d, "V001.olv", V1);
    put(&d, "V002.olv", V2);
    let (l, end) = step(&d, None, false, true).unwrap();
    assert_eq!(l.len(), 1);
    assert!(l[0].1.starts_with("dry run: ") && l[0].1.contains("added"), "{l:?}");
    assert!(matches!(end, End::Paused(_)));
    assert_eq!(deployed_version(&d), None);
    assert!(!d.join("store/migrations.json").exists());
}

#[test]
fn a_changed_schema_step_is_refused_and_so_is_a_bad_one() {
    let d = tmp("changed");
    put(&d, "V001.olv", V1);
    step(&d, None, false, false).unwrap();
    put(&d, "V001.olv", V2);
    let e = step(&d, None, false, false).err().unwrap();
    assert!(e.contains("V001: the step was changed after it was recorded"), "{e}");
    put(&d, "V001.olv", V1);
    put(&d, "V002.olv", "schema bank version 2\naggregate Account {\n  key id string(6)\n}\n");
    let e = step(&d, None, false, false).err().unwrap();
    assert!(e.starts_with("V002.olv:"), "{e}");
    assert_eq!(deployed_version(&d), Some(1));
    // Two files, one name.
    put(&d, "V002.olv", V2);
    put(&d, "V002.step", COPY);
    assert_eq!(read_items(&d.join("migrations")).err().as_deref(), Some("two steps are named V002"));
}

#[test]
fn the_command_exits_4_at_a_step_for_the_other_kind_of_run() {
    let d = tmp("cli");
    put(&d, "V001.olv", V1);
    put(&d, "V002.step", COPY);
    let (dir, store) = (d.join("migrations"), d.join("store"));
    let args = |extra: &[&str]| -> Vec<String> {
        ["migrate", "--dir", dir.to_str().unwrap(), "--store", store.to_str().unwrap()].iter().chain(extra).map(|s| s.to_string()).collect()
    };
    let mut out = vec![];
    assert_eq!(run(&args(&[]), &mut out), 4);
    assert_eq!(String::from_utf8(out).unwrap(), "V001: applied (schema)\n");
    let mut out = vec![];
    assert_eq!(run(&args(&["--json"]), &mut out), 4);
    assert_eq!(String::from_utf8(out).unwrap(), "[{\"step\":\"V001\",\"kind\":\"schema\",\"status\":\"already applied\"}]\n");
    // A schema step needs a store; a directory with one and no --store is refused (exit 2 usage).
    let mut out = vec![];
    assert_eq!(run(&["migrate".into(), "--dir".into(), dir.to_str().unwrap().into(), "--server".into(), "http://127.0.0.1:1".into()], &mut out), 2);
}

const OPT1: &str = "schema crm version 1\naggregate Customer {\n  key id: string(6)\n  1 name: string(20)\n  2 credit: int32 optional\n}\n";
const REQ2: &str = "schema crm version 2\naggregate Customer {\n  key id: string(6)\n  1 name: string(20)\n  2 credit: int32 backfill \"0\"\n}\n";

fn step_mat(d: &Path, api: Option<&mut Mock>) -> Result<(Vec<(String, String)>, End), String> {
    let items = read_items(&d.join("migrations"))?;
    let store = d.join("store");
    let cfg =
        Config { store: Some(&store), api: api.map(|a| a as &mut dyn Api), opts: Options::default(), allow_breaking: false, materialize: true, filled: vec![] };
    let (lines, end) = run_items(&items, cfg, &mut |_| {}, None)?;
    Ok((lines.into_iter().map(|l| (l.step, l.status)).collect(), end))
}

/// Issue #183: with --materialize a field turns required (with its backfill) only after a finished fill step of the
/// directory has written the value; without one the schema step is refused and nothing is recorded. The
/// expected statuses follow from the rules of docs/migrations.md "Make a field required", not from the output.
#[test]
fn materialize_holds_the_schema_step_until_a_fill_step_is_done() {
    let d = tmp("materialize");
    put(&d, "V001_crm.olv", OPT1);
    put(&d, "V003_required.olv", REQ2);
    let (l, end) = step_mat(&d, None).unwrap();
    assert_eq!(l, pairs(&[("V001_crm", "applied")]));
    assert!(matches!(&end, End::Refused(m) if m.contains("Customer.credit") && m.contains("fill credit")), "{end:?}");
    assert_eq!(deployed_version(&d), Some(1));
    // The fill step goes between them; the server's run does it, the next offline run deploys the schema.
    put(&d, "V002_fill.step", "for Customer fill credit = 0\n");
    let mut m = Mock::default();
    let (l, end) = step_mat(&d, Some(&mut m)).unwrap();
    assert_eq!(l, pairs(&[("V001_crm", "already applied"), ("V002_fill", "applied")]));
    assert!(matches!(&end, End::Paused(p) if p.starts_with("V003_required is a schema step")), "{end:?}");
    let (l, end) = step_mat(&d, None).unwrap();
    assert_eq!(l.last().unwrap(), &("V003_required".to_string(), "applied".to_string()));
    assert!(matches!(end, End::Done));
    assert_eq!(deployed_version(&d), Some(2));
}

/// The old behaviour is kept without the flag: the backfill alone is accepted.
#[test]
fn without_materialize_a_backfill_alone_is_accepted() {
    let d = tmp("no-materialize");
    put(&d, "V001_crm.olv", OPT1);
    put(&d, "V002_required.olv", REQ2);
    let (l, end) = step(&d, None, false, false).unwrap();
    assert_eq!(l, pairs(&[("V001_crm", "applied"), ("V002_required", "applied")]));
    assert!(matches!(end, End::Done));
}

/// #580: a store whose schema the server deployed (its record `deployed` in the native layouts, written when it
/// starts on a schema file) is planned against by `migrate` and `schema plan`/`apply`: a breaking step is refused
/// and nothing is recorded; a store with no record at all is planned against nothing, as before. The server's record
/// is written here the way the server writes it (the canonical JSON of the schema under that key).
#[test]
fn a_schema_the_server_deployed_is_the_one_steps_are_planned_against() {
    let d = tmp("served");
    let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), d.join("store").to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    let key = [oliviadb_memory::state::NATIVE_LAYOUTS, b"deployed"].concat();
    let v1 = oliviadb_schema::load(V1).unwrap();
    sys.db_mut(0).commit(&[(key, Some(oliviadb_schema::canon::canonical(&v1).into_bytes()))]).unwrap();
    drop(sys);
    // migrate: the breaking step is refused, nothing is recorded, the deployed record is untouched.
    put(&d, "V002_break.olv", BREAK);
    let (l, end) = step(&d, None, false, false).unwrap();
    assert!(l.is_empty(), "{l:?}");
    let End::Refused(m) = end else { panic!("{end:?}") };
    assert!(m.contains("REFUSED") && m.contains("plan refused: breaking changes"), "{m}");
    assert_eq!(deployed_version(&d), None, "an offline record was not written");
    // schema plan --against the data directory plans against version 1 (the same refusal), and a compatible
    // version 2 plans and applies; the next plan then sees version 2.
    std::fs::write(d.join("v2.olv"), V2).unwrap();
    std::fs::write(d.join("brk.olv"), BREAK).unwrap();
    let store = d.join("store");
    let go = |args: &[&str]| {
        let mut out = vec![];
        let code = run(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out);
        (code, String::from_utf8(out).unwrap())
    };
    let (code, text) = go(&["schema", "plan", d.join("brk.olv").to_str().unwrap(), "--against", store.to_str().unwrap()]);
    assert_eq!(code, 3, "{text}");
    assert!(text.contains("REFUSED"), "{text}");
    let (code, text) = go(&["schema", "apply", d.join("v2.olv").to_str().unwrap(), "--store", store.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(deployed_version(&d), Some(2));
    let (code, text) = go(&["schema", "plan", d.join("v2.olv").to_str().unwrap(), "--against", store.to_str().unwrap()]);
    assert_eq!(code, 0, "{text}");
}

// Issue 591 (docs/schema-language.md, "Renaming a type": remove the old type in a later version): a step
// that drops a node type of which the store holds no node is applied, as the server accepts it at start.
// (A store with nodes of the dropped type is the case of oliviadb-server/tests/native.rs.)
#[test]
fn a_step_that_drops_a_node_type_with_no_stored_node_is_applied() {
    let d = tmp("drop-empty-type");
    let with_child = "schema bank version 1\naggregate Account {\n  key id: string(6)\n  1 balance: decimal(9,2)\n  child Link [lid: string(8)] unique { 1 note: string(10) }\n}\n";
    let without = "schema bank version 2\naggregate Account {\n  key id: string(6)\n  1 balance: decimal(9,2)\n}\n";
    put(&d, "V001.olv", with_child);
    put(&d, "V002.olv", without);
    let (l, end) = step(&d, None, false, false).unwrap();
    assert_eq!(l, pairs(&[("V001", "applied"), ("V002", "applied")]));
    assert!(matches!(end, End::Done), "{end:?}");
    assert_eq!(deployed_version(&d), Some(2));
}

/// 0.6.1 smoke (migrate-v2-dry-run): a first offline step on a directory that is not a store yet must make the
/// server's tree, `<dir>/memory/state` (`--store` is the server's data directory, docs/migrations.md). Made at
/// the directory's root it was a second tree beside the one a server creates on its first start there, and a
/// later offline run, which opens the server's tree, did not know the step: it planned V001 again and stopped
/// the dry run there instead of at V002. Failed before: the tree was at `store/` and `store/memory` absent.
#[test]
fn a_first_step_on_a_new_directory_makes_the_servers_tree() {
    let d = tmp("fresh");
    put(&d, "V001.olv", V1);
    let (_, end) = step(&d, None, false, false).unwrap();
    assert!(matches!(end, End::Done));
    let store = d.join("store");
    assert!(store.join("memory").join("state").is_dir(), "the step did not make the server's tree");
    assert!(!store.join("CURRENT").exists(), "a tree was made at the directory's root");
    // The server opens the memory directory with the format check: a directory with data and no mark is
    // refused ("no mark (0.4.0 or earlier)"), so the step leaves the mark.
    oliviadb_memory::format::open(&store.join("memory"), false).unwrap();
    // What a server's first start on the directory opens is that tree: the next run finds V001 in it.
    put(&d, "V002.olv", V2);
    let (lines, _) = step(&d, None, false, true).unwrap();
    assert_eq!(lines[0], ("V001".into(), "already applied".into()));
    assert_eq!(deployed_version(&d), Some(1));
}

/// An offline step on a new directory writes the schema record and no data key: nothing there is
/// sealed. The server's first start on that directory makes its master key (0600) and opens; from
/// then on a lost master key stops the start, as with any server directory.
#[test]
fn a_server_starts_on_a_directory_an_offline_step_made_and_then_keeps_its_master_key() {
    use oliviadb_memory::{Config, Memory, crypto::KeyStore};
    let d = tmp("first-start");
    put(&d, "V001_bank.olv", V1);
    step(&d, None, false, false).unwrap();
    let dir = d.join("store");
    let master = dir.join("master.key");
    assert!(!master.exists(), "the step makes no key");
    // As `oliviadb-server` opens its `dir`: `master.key` first, then `memory`.
    let start = || KeyStore::master_from_file(&master).map(|k| drop(Memory::open(Config::new(dir.join("memory"), k)).unwrap()));
    start().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&master).unwrap().permissions().mode() & 0o777, 0o600);
    }
    start().unwrap();
    assert_eq!(deployed_version(&d), Some(1));
    std::fs::remove_file(&master).unwrap();
    let e = start().expect_err("refused").to_string();
    assert!(e.contains("master key file is missing"), "{e}");
    assert!(!master.exists());
}
