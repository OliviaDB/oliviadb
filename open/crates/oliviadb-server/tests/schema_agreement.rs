// SPDX-License-Identifier: Apache-2.0
//! The offline schema tools and the server make one judgement of what may replace the deployed
//! schema (docs/migrations.md, "Schema steps in the same migration", OliviaDB/oliviadb#917): a
//! step that `migrate` records is one the server starts with, and `schema plan --against STORE`
//! says what the server will do. Expected answers are the documented rules and what was written.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_ops::migrate_cmd::{self, End};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// docs/migrations.md "Split a record or merge a child", the last step of a move.
const V1: &str = "schema p version 1
aggregate Person {
  key id: string(6)
  1 name: string(20)
  2 city: string(20)
}
profile app for service \"svc\" {
  get Person/{id}
  insert Person
  update Person/{id} fields(city)
}
";

fn v2_drop_city() -> String {
    V1.replace("version 1", "version 2").replace("  2 city: string(20)\n", "").replace("  update Person/{id} fields(city)\n", "")
}

/// The key's length changes: stored keys would be read wrongly (spec/schema.md 4.5).
fn v2_wider_key() -> String {
    V1.replace("version 1", "version 2").replace("key id: string(6)", "key id: string(8)")
}

struct Store(PathBuf);

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store(name: &str) -> Store {
    let d = std::env::temp_dir().join(format!("oliviadb-agreement-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Store(d)
}

/// A server on the data directory with the schema file, or why it does not start.
fn start(d: &Path, schema: &str) -> Result<Arc<App>, String> {
    let mem = Arc::new(Memory::open(Config::new(d.join("memory"), oliviadb_testkit::key("master-7"))).unwrap());
    App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .map(Arc::new)
}

fn call(app: &App, method: &str, path: &str, body: &str) -> (u16, String) {
    let caller = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    match oliviadb_server::native::handle(app, &caller, method, path, &BTreeMap::new(), body.as_bytes()).unwrap() {
        Ok((s, v)) => (s, v.to_string()),
        Err(p) => (p.status, p.detail),
    }
}

/// A server on version 1 that wrote one person, stopped again.
fn served_with_data(d: &Path) {
    let app = start(d, V1).unwrap();
    let (st, t) = call(&app, "POST", "/v1/aggregates/Person/P1", r#"{"fields":{"name":"Ann","city":"Riga"}}"#);
    assert_eq!(st, 201, "{t}");
}

/// `oliviadb migrate` over a directory holding the one schema step `text`.
fn migrate(d: &Path, text: &str, allow_breaking: bool) -> End {
    let dir = d.join("migrations");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("V002_step.olv"), text).unwrap();
    let cfg = migrate_cmd::Config { store: Some(d), api: None, opts: Default::default(), allow_breaking, materialize: false, filled: vec![] };
    migrate_cmd::run_items(&migrate_cmd::read_items(&dir).unwrap(), cfg, &mut |_| {}, None).unwrap().1
}

/// `oliviadb schema plan FILE --against STORE`: the exit code and what it printed.
fn plan(d: &Path, text: &str) -> (i32, String) {
    let f = if d.is_dir() { d.join("candidate.olv") } else { d.with_file_name("candidate.olv") };
    std::fs::write(&f, text).unwrap();
    let args: Vec<String> = ["plan", f.to_str().unwrap(), "--against", d.to_str().unwrap()].map(String::from).to_vec();
    let mut out = vec![];
    let code = oliviadb_ops::schema_cmd::run("schema", &args, &mut out).unwrap();
    (code, String::from_utf8(out).unwrap())
}

/// The documented recipe: the step that drops a granted field needs `--allow-breaking`, and the
/// server then starts with that file and reads the data. It was refused with every schema file.
#[test]
fn a_step_applied_with_allow_breaking_is_the_schema_the_server_starts_with() {
    let s = store("recipe");
    served_with_data(&s.0);
    let v2 = v2_drop_city();
    assert!(matches!(migrate(&s.0, &v2, false), End::Refused(_)));
    assert!(matches!(migrate(&s.0, &v2, true), End::Done));
    let (code, out) = plan(&s.0, &v2);
    assert_eq!(code, 0, "{out}");
    let app = start(&s.0, &v2).expect("the server starts with the recorded step");
    let (st, t) = call(&app, "GET", "/v1/aggregates/Person/P1", "");
    assert_eq!(st, 200, "{t}");
    assert!(t.contains("Ann"), "{t}");
    drop(app);
    let (code, out) = plan(&s.0, V1);
    assert_eq!(code, 3, "{out}");
    let e = start(&s.0, V1).err().expect("the older file is refused");
    // The older file writes the number of the removed field again, which is judged before the version.
    assert!(e.contains("number 2 belonged to a removed field"), "{e}");
}

/// A change that stored data does not follow is not applied by `--allow-breaking`: nothing is
/// recorded and the server still starts. On a store that holds no such node it is applied.
#[test]
fn allow_breaking_does_not_record_what_stored_data_does_not_follow() {
    let s = store("data");
    served_with_data(&s.0);
    let v2 = v2_wider_key();
    let End::Refused(why) = migrate(&s.0, &v2, true) else { panic!("applied over stored data") };
    assert!(why.contains("node Person") && why.contains("--allow-breaking does not apply"), "{why}");
    drop(start(&s.0, V1).expect("nothing was recorded"));
    let empty = store("nodata");
    drop(start(&empty.0, V1).unwrap());
    assert!(matches!(migrate(&empty.0, &v2, true), End::Done));
    drop(start(&empty.0, &v2).expect("the server starts with the recorded step"));
}

/// `--allow-breaking` does not take a schema back to an older version or the same one.
#[test]
fn allow_breaking_does_not_record_a_version_that_is_not_above() {
    let s = store("version");
    served_with_data(&s.0);
    let same = v2_drop_city().replace("version 2", "version 1");
    assert!(matches!(migrate(&s.0, &same, true), End::Refused(_)));
    drop(start(&s.0, V1).unwrap());
}

/// A store that a release up to 0.6.7 left: a forced step with a change the stored data does not
/// follow, recorded as `migrate` records it. The refusal says what to start with, and it starts.
#[test]
fn a_store_with_a_forced_step_over_data_starts_with_a_newer_file_that_keeps_the_data() {
    let s = store("stuck");
    served_with_data(&s.0);
    let v2 = v2_wider_key();
    {
        let tree = oliviadb_ops::schema_cmd::step_tree(&s.0);
        let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), tree.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
        let canonical = oliviadb_schema::canon::canonical(&oliviadb_schema::load(&v2).unwrap());
        sys.deploy_schema_step(&canonical, "V002_step", r#"{"hash":"h","schema":"p","version":2,"breaking_allowed":true}"#).unwrap();
    }
    let e = start(&s.0, &v2).err().expect("the forced file would read the stored keys wrongly");
    assert!(e.contains("--allow-breaking") && e.contains("above 2"), "{e}");
    let (code, out) = plan(&s.0, &v2);
    assert_eq!(code, 3, "{out}");
    let v3 = V1.replace("version 1", "version 3");
    let (code, out) = plan(&s.0, &v3);
    assert_eq!(code, 0, "{out}");
    let app = start(&s.0, &v3).expect("a newer file that keeps the data starts");
    assert_eq!(call(&app, "GET", "/v1/aggregates/Person/P1", "").0, 200);
}

/// The same stuck shape where the forced changes break callers only: the server starts with the
/// recorded file (the store of the report).
#[test]
fn a_store_with_a_forced_step_that_breaks_callers_only_starts_with_it() {
    let s = store("stuck-callers");
    served_with_data(&s.0);
    let v2 = v2_drop_city();
    {
        let tree = oliviadb_ops::schema_cmd::step_tree(&s.0);
        let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), tree.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
        let canonical = oliviadb_schema::canon::canonical(&oliviadb_schema::load(&v2).unwrap());
        sys.deploy_schema_step(&canonical, "V002_step", r#"{"hash":"h","schema":"p","version":2,"breaking_allowed":true}"#).unwrap();
    }
    drop(start(&s.0, &v2).expect("the server starts with the recorded step"));
}

/// `schema plan --against STORE` refuses a lower version even when nothing but profiles differ,
/// and says when the server starts with a file that `schema apply` does not record.
#[test]
fn a_plan_against_a_store_says_what_the_server_will_do_with_the_version() {
    let s = store("plan");
    let v2 = V1.replace("version 1", "version 2");
    drop(start(&s.0, &v2).unwrap());
    served_write(&s.0, &v2);
    let (code, out) = plan(&s.0, V1);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("older than the deployed version 2"), "{out}");
    assert!(start(&s.0, V1).is_err());
    let edit = v2
        .replace("  update Person/{id} fields(city)\n", "  update Person/{id} fields(city, name)\n")
        .replace("  2 city: string(20)\n", "  2 city: string(20)\n  3 zip: string(8)\n");
    let (code, out) = plan(&s.0, &edit);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("a server on this store starts with this file"), "{out}");
    drop(start(&s.0, &edit).expect("as the plan said"));
}

/// The server records what it deployed with its first write.
fn served_write(d: &Path, schema: &str) {
    let app = start(d, schema).unwrap();
    let (st, t) = call(&app, "POST", "/v1/aggregates/Person/P1", r#"{"fields":{"name":"Ann","city":"Riga"}}"#);
    assert_eq!(st, 201, "{t}");
}
fn indexed(version: u8, index: &str) -> String {
    V1.replace("version 1", &format!("version {version}")).replace("profile app", &format!("{index}\nprofile app"))
}

fn person(app: &App, id: &str, city: &str) {
    let (st, t) = call(app, "POST", &format!("/v1/aggregates/Person/{id}"), &format!(r#"{{"fields":{{"name":"n","city":"{city}"}}}}"#));
    assert_eq!(st, 201, "{t}");
}

/// docs/schema-language.md: a unique index is refused over duplicates, naming the two records. A plan
/// against a store reads the values (OliviaDB/oliviadb#917: it said "plan accepted" and the server
/// then refused to start).
#[test]
fn a_plan_against_a_store_refuses_an_index_that_becomes_unique_over_duplicates() {
    let v1 = indexed(1, "index ix on Person(city)");
    for (name, old) in [("dup-changed", v1.as_str()), ("dup-added", V1)] {
        let s = store(name);
        let app = start(&s.0, old).unwrap();
        person(&app, "C1", "Riga");
        person(&app, "C2", "Riga");
        drop(app);
        let v2 = indexed(2, "index ix on Person(city) unique");
        let (code, out) = plan(&s.0, &v2);
        assert_eq!(code, 3, "{name}: {out}");
        assert!(out.contains("index ix") && out.contains("duplicate in tenant t: Person/C1 and Person/C2"), "{name}: {out}");
        assert!(!out.contains("plan accepted"), "{name}: {out}");
        // The refusal at the start says what to do (OliviaDB/oliviadb#992).
        let refused = start(&s.0, &v2).err().unwrap_or_else(|| panic!("{name}: the server refuses what the plan refuses"));
        assert!(refused.contains("duplicate in tenant t: Person/C1 and Person/C2"), "{name}: {refused}");
        assert!(refused.contains("start it with the previous schema file, change or delete one of the two records, then deploy again"), "{name}: {refused}");
        drop(start(&s.0, old).expect("the old file still starts"));
    }
    // Distinct values: accepted, and the server starts.
    let s = store("distinct");
    let app = start(&s.0, &v1).unwrap();
    person(&app, "C1", "Riga");
    person(&app, "C2", "Oslo");
    drop(app);
    let v2 = indexed(2, "index ix on Person(city) unique");
    let (code, out) = plan(&s.0, &v2);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("not checked"), "{out}");
    drop(start(&s.0, &v2).expect("the server starts with the accepted file"));
}

/// The same plan against a schema file has no values to read, and says so.
#[test]
fn a_plan_against_a_schema_file_says_that_uniqueness_is_not_checked() {
    let d = store("nodata-unique");
    let old = d.0.join("old.olv");
    std::fs::write(&old, indexed(1, "index ix on Person(city)")).unwrap();
    let (code, out) = plan(&old, &indexed(2, "index ix on Person(city) unique"));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("index ix") && out.contains("not checked"), "{out}");
}

/// A variant's discriminator written without a number keeps the one it has.
const VARIANT: &str = "schema p version 1
aggregate Person {
  key id: string(6)
  1 name: string(20)
  kind: enum { person = \"P\", company = \"C\" }
  variant on kind {
    person {
      2 nick: string(20)
    }
    company {
      3 reg: string(20)
    }
  }
}
profile app for service \"svc\" {
  get Person/{id}
  insert Person
}
";

/// Version 2 with a field numbered `number`, before or after the discriminator in the text.
fn with_phone(number: u32, after: bool) -> String {
    let field = format!("  {number} phone: string(20) optional\n");
    let v2 = VARIANT.replace("version 1", "version 2");
    match after {
        false => v2.replace("  1 name: string(20)\n", &format!("  1 name: string(20)\n{field}")),
        true => v2.replace("      3 reg: string(20)\n    }\n  }\n", &format!("      3 reg: string(20)\n    }}\n  }}\n{field}")),
    }
}

/// The record a `schema apply` of 0.7.0 left: the new field and the discriminator under one number.
fn deploy_two_fields_of_one_number(d: &Path, after: bool) {
    let mut sc = oliviadb_schema::load(&with_phone(5, after)).unwrap();
    let node = &mut sc.aggregates[0].root;
    node.variants[0].discriminator = 4;
    for f in node.fields.iter_mut() {
        if f.name == "kind" || f.name == "phone" {
            f.number = 4;
        }
    }
    let state = d.join("memory/state");
    let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), state.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.deploy_schema(&oliviadb_schema::canon::canonical(&sc)).unwrap();
}

const ANN: &str = r#"{"fields":{"name":"Ann","kind":"person","nick":"an"}}"#;

#[test]
fn a_new_field_with_the_discriminators_number_is_refused_and_a_store_that_has_it_opens_with_a_corrected_text() {
    for (name, after) in [("disc-before", false), ("disc-after", true)] {
        let s = store(name);
        let app = start(&s.0, VARIANT).unwrap();
        let (st, t) = call(&app, "POST", "/v1/aggregates/Person/P1", ANN);
        assert_eq!(st, 201, "{t}");
        drop(app);
        let bad = with_phone(4, after);
        let says = "Person.phone: number 4 is the number of kind (the discriminator of the variant)";
        let (code, out) = plan(&s.0, &bad);
        assert!(code == 3 && out.contains(says), "{name}: {code} {out}");
        let refused = start(&s.0, &bad).err().expect("the server refuses the file");
        assert!(refused.contains(says), "{name}: {refused}");
        deploy_two_fields_of_one_number(&s.0, after);
        let found = oliviadb_ops::backup::check_server(&s.0, false).unwrap().to_text();
        assert!(found.contains(&format!("WARNING deployed schema p version 2: {says}")), "{found}");
        let refused = start(&s.0, &bad).err().expect("and refuses it on the store that has it");
        assert!(refused.contains("Give phone a number that is free, for example 5"), "{name}: {refused}");
        let again = with_phone(5, after);
        drop(start(&s.0, &again).unwrap_or_else(|e| panic!("{name}, the same version corrected: {e}")));
        let fixed = with_phone(5, after).replace("version 2", "version 3");
        let (code, out) = plan(&s.0, &fixed);
        assert_eq!(code, 0, "{name}: {out}");
        let app = start(&s.0, &fixed).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (st, t) = call(&app, "GET", "/v1/aggregates/Person/P1", "");
        assert_eq!(st, 200, "{t}");
        assert!(t.contains(r#""kind":"person""#) && t.contains(r#""nick":"an""#) && t.contains(r#""phone":null"#), "{name}: {t}");
        drop(app);
        let found = oliviadb_ops::backup::check_server(&s.0, false).unwrap().to_text();
        assert!(!found.contains("number 4"), "{found}");
    }
}
