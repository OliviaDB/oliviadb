// SPDX-License-Identifier: Apache-2.0
//! `oliviadb schema` and `oliviadb profile`: check with positions, format, export a DBD library,
//! plan against a store (breaking changes refused, exit 2), deploy, and profile checks.
//! Expected outcomes follow from spec/schema.md 4.5 and the definitions below.

use oliviadb_ops::cli::run_capturing;
use std::path::{Path, PathBuf};

const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=40
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=CNAME,BYTES=20,START=9
         SEGM  NAME=ACCT,PARENT=CUST,BYTES=30
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=10,START=1
         FIELD NAME=BAL,BYTES=6,START=11,TYPE=P
         DBDGEN
         FINISH
         END
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=G,KEYLEN=18
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST,PROCOPT=A
         PSBGEN LANG=COBOL,PSBNAME=BANKPGM
         END
";

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-ops-schema-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn oliviadb(args: &[&str]) -> (i32, String) {
    let (mut out, mut err) = (vec![], vec![]);
    let code = run_capturing(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out, &mut err);
    let mut text = String::from_utf8(out).unwrap();
    // A refusal (exit 3) says why on standard error; a failing test shows it with the output.
    if code != 0 {
        text.push_str(&String::from_utf8_lossy(&err));
    }
    (code, text)
}

fn p(x: &Path) -> &str {
    x.to_str().unwrap()
}

#[test]
fn check_fmt_and_profile_check() {
    let d = tmp("check");
    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    let (c, o) = oliviadb(&["schema", "check", bank]);
    assert_eq!(c, 0, "{o}");
    // The spec's example leaves its keyed child `Txn` without `unique` or `duplicate`: warned of (issue 247).
    assert!(o.lines().next().unwrap().ends_with("ok, 2 aggregates, 2 indexes, 3 profiles"), "{o}");
    let bad = d.join("bad.olv");
    std::fs::write(&bad, "schema s version 1\naggregate A {\n  key k string(3)\n}\n").unwrap();
    let (c, o) = oliviadb(&["schema", "check", p(&bad)]);
    assert_eq!((c, o), (3, format!("{}:3:9: expected ':', found \"string\"\n", bad.display())));
    let (c, o) = oliviadb(&["schema", "fmt", bank]);
    assert_eq!(c, 0);
    assert!(o.starts_with("schema bank version 3\n\naggregate Customer {\n  key id: string(12)\n"), "{o}");
    let (c, o) = oliviadb(&["profile", "check", bank]);
    assert_eq!(c, 0, "{o}");
    // Aggregate search ranks a bounded scan, not a text index (docs/network-api.md).
    assert!(
        o.lines().any(|l| l == "ok   kyc_agent: search Customer by text budget 4000 tokens -> BM25 scan (at most 100 000 nodes of the aggregate; 501 beyond)"),
        "{o}"
    );
    let scan = d.join("scan.olv");
    std::fs::write(
        &scan,
        std::fs::read_to_string(bank).unwrap().replace("  lookup card_by_pan -> Customer\n", "  lookup card_by_pan -> Customer\n  list Customer\n"),
    )
    .unwrap();
    let (c, o) = oliviadb(&["psb", "check", p(&scan), "--profile", "teller"]);
    assert_eq!(c, 3, "{o}");
    assert!(o.contains("FAIL teller: list Customer -> scan: every record of the aggregate"), "{o}");
}

#[test]
fn export_plan_and_apply_against_a_store() {
    let d = tmp("plan");
    let lib = d.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("bankdb.dbd"), DBD).unwrap();
    std::fs::write(lib.join("bankpgm.psb"), PSB).unwrap();
    let store = d.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let (c, text) = oliviadb(&["schema", "export", "--lib", p(&lib), "--name", "bank"]);
    assert_eq!(c, 0, "{text}");
    assert!(text.contains("aggregate BANKDB root CUST {") && text.contains("  child ACCT [ACCTNO: bytes(10)] unique format 1 {"), "{text}");
    assert!(text.contains("profile BANKPGM for program \"BANKPGM\" {") && text.contains("  update BANKDB/{CUSTNO}/ACCT/{ACCTNO}\n"), "{text}");
    // A new version adds a segment type under CUST and a field: allowed.
    let v2 =
        text.replace("schema bank version 1", "schema bank version 2").replace("  child ACCT", "  child NOTE ordered {\n    1 TEXT: text\n  }\n  child ACCT");
    let f2 = d.join("v2.olv");
    std::fs::write(&f2, &v2).unwrap();
    let (c, o) = oliviadb(&["schema", "plan", p(&f2), "--against", p(&store), "--lib", p(&lib)]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("ok      node BANKDB/NOTE: added") && o.ends_with("plan accepted\n"), "{o}");
    // Without a deployed schema or the libraries there is nothing to plan against (failure: exit 1).
    let (c, _) = oliviadb(&["schema", "plan", p(&f2), "--against", p(&store)]);
    assert_eq!(c, 3);
    // Deploy it; then a plan needs no libraries, and planning it again changes nothing.
    let (c, o) = oliviadb(&["schema", "apply", p(&f2), "--store", p(&store), "--lib", p(&lib)]);
    assert_eq!(c, 0, "{o}");
    assert!(o.ends_with(&format!("deployed bank version 2 in {}\n", store.display())), "{o}");
    let (c, o) = oliviadb(&["schema", "plan", p(&f2), "--against", p(&store)]);
    assert_eq!((c, o.as_str()), (0, "no changes\nplan accepted\n"));
    // The deployed codes: CUST 0x100 and ACCT 0x200 keep theirs; NOTE, the first child
    // now, takes a free code below ACCT's: the middle of (0, 0x200) is 0x100, CUST's, so
    // the nearest free one below it, 0x0FF.
    let sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), p(&oliviadb_ops::schema_cmd::step_tree(&store)), oliviadb_core::Options::default())
        .unwrap();
    let dep = oliviadb_schema::canon::parse_json(&sys.deployed_schema(u64::MAX).unwrap().unwrap()).unwrap();
    drop(sys);
    assert_eq!(dep.node("BANKDB/NOTE").unwrap().code, Some(0x0FF));
    assert_eq!(dep.node("BANKDB/ACCT").unwrap().code, Some(0x200));
    // A breaking change: the account key gets longer. Refused, nothing deployed.
    let v3 = v2.replace("schema bank version 2", "schema bank version 3").replace("[ACCTNO: bytes(10)]", "[ACCTNO: bytes(12)]");
    let f3 = d.join("v3.olv");
    std::fs::write(&f3, &v3).unwrap();
    let (c, o) = oliviadb(&["database", "apply", p(&f3), "--store", p(&store)]);
    assert_eq!(c, 3, "{o}");
    assert!(
        o.contains("REFUSED node BANKDB/ACCT: key part ACCTNO: type, collation or direction changes") && o.ends_with("plan refused: breaking changes\n"),
        "{o}"
    );
    let sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), p(&oliviadb_ops::schema_cmd::step_tree(&store)), oliviadb_core::Options::default())
        .unwrap();
    assert!(sys.deployed_schema(u64::MAX).unwrap().unwrap().contains("\"version\":2"));
    // Against a file, as JSON.
    let (c, o) = oliviadb(&["schema", "plan", p(&f3), "--against", p(&f2), "--json"]);
    assert_eq!(c, 3);
    assert!(o.starts_with("{\"breaking\":true,\"changes\":[{\"breaking\":true,\"change\":\"key part ACCTNO"), "{o}");
}

#[test]
fn client_generation() {
    // `schema client` is `codegen` for one profile (spec/sdk-dsl.md 1): the typed code of the
    // profile, in any of the four languages.
    let d = tmp("client");
    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    let out = d.join("teller-rs");
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "rust", "--profile", "teller", "--out", p(&out)]);
    assert_eq!(c, 0, "{o}");
    assert_eq!(o, format!("wrote {}\nwrote {}\n", out.join("Cargo.toml").display(), out.join("src/lib.rs").display()));
    let lib = std::fs::read_to_string(out.join("src/lib.rs")).unwrap();
    assert!(lib.contains("pub fn card_by_pan(pan: impl AsRef<str>) -> Unique<Customer>"), "{lib}");
    assert!(lib.contains("profile `teller`") && !lib.contains("impl CanDelete"), "{lib}");
    // The same as codegen --profile.
    let (c, o) = oliviadb(&["codegen", bank, "--lang", "rust", "--profile", "teller", "--out", p(&d.join("teller-cg"))]);
    assert_eq!(c, 0, "{o}");
    assert_eq!(std::fs::read_to_string(d.join("teller-cg/src/lib.rs")).unwrap(), lib);
    // The crate's runtime is the Rust SDK: by default the registry version, else what --sdk says.
    let cargo = |d: &std::path::Path| std::fs::read_to_string(d.join("Cargo.toml")).unwrap();
    // At least the release that generated it (0.1.0 and 0.1.1 have no oliviadb::dsl).
    let want = format!("oliviadb = {{ version = \"{}\" }}", env!("CARGO_PKG_VERSION"));
    assert!(cargo(&out).contains(&want), "{}", cargo(&out));
    for (sdk, dep) in [
        ("path:/opt/oliviadb-rust/oliviadb", "oliviadb = { path = \"/opt/oliviadb-rust/oliviadb\" }"),
        ("git:https://example.com/oliviadb-rust.git#a1b2c3", "oliviadb = { git = \"https://example.com/oliviadb-rust.git\", rev = \"a1b2c3\" }"),
        ("git:https://example.com/oliviadb-rust.git", "oliviadb = { git = \"https://example.com/oliviadb-rust.git\" }"),
    ] {
        let o2 = d.join("teller-sdk");
        let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "rust", "--profile", "teller", "--out", p(&o2), "--sdk", sdk]);
        assert_eq!(c, 0, "{o}");
        assert!(cargo(&o2).contains(dep), "{sdk}: {}", cargo(&o2));
    }
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "rust", "--profile", "teller", "--out", p(&out), "--sdk", "crates.io"]);
    assert_eq!(c, 2, "{o}");
    let (c, _) = oliviadb(&["schema", "client", bank, "--lang", "ts", "--profile", "teller", "--out", p(&out), "--sdk", "version:1"]);
    assert_eq!(c, 2);
    let out = d.join("kyc-ts");
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "ts", "--profile", "kyc_agent", "-o", p(&out)]);
    assert_eq!(c, 0, "{o}");
    let ts = std::fs::read_to_string(out.join("bank_kyc_agent.ts")).unwrap();
    assert!(ts.contains("get search(): Searchable<CustomerHit>") && ts.contains("export type AccountChange"), "{ts}");
    // Without a profile, an unknown profile, an unknown language: all usage errors (exit 2).
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "ts", "-o", p(&out)]);
    assert_eq!(c, 2, "{o}");
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "ts", "--profile", "nobody", "-o", p(&out)]);
    assert_eq!(c, 2, "{o}");
    assert!(o.contains("no profile nobody"), "{o}");
    let (c, _) = oliviadb(&["schema", "client", bank, "--lang", "go", "--profile", "teller", "-o", p(&out)]);
    assert_eq!(c, 2);
}

/// Issue 313: `--lang openapi` writes the typed OpenAPI document of one profile.
#[test]
fn openapi_generation() {
    let d = tmp("openapi");
    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    let (c, o) = oliviadb(&["codegen", bank, "--lang", "openapi", "--profile", "teller", "--out", p(&d)]);
    assert_eq!(c, 0, "{o}");
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("openapi.json")).unwrap()).unwrap();
    assert_eq!(doc["openapi"], "3.1.0");
    // teller: get Customer/{id} fields(name, branch, kind); update Account fields(status); a type
    // the profile may not read has no document (Note: insert only).
    let f = &doc["components"]["schemas"]["CustomerFields"];
    assert_eq!(f["properties"]["kind"]["enum"], serde_json::json!(["retail", "corporate"]), "{f}");
    assert!(f["properties"].get("tax_id").is_none(), "{f}");
    let acct = &doc["paths"]["/v1/aggregates/Customer/{id}/Account/{number}"];
    assert!(acct["get"].is_object() && acct["patch"].is_object() && acct["post"].is_null(), "{acct}");
    assert!(doc["paths"]["/v1/aggregates/Customer/{id}"]["patch"].is_null());
    // A profile is required, and an unknown one is refused.
    let (c, o) = oliviadb(&["codegen", bank, "--lang", "openapi", "--out", p(&d)]);
    assert_eq!(c, 2, "{o}");
    assert!(o.contains("--profile NAME is required for --lang openapi"), "{o}");
}

/// Issue 589: the document of a profile with a field-restricted update grant has `patch` with the granted
/// fields only, and optional fields are not required and accept null.
#[test]
fn openapi_generation_patch_fields_and_optional_fields() {
    let d = tmp("openapi589");
    let f = d.join("s.olv");
    std::fs::write(
        &f,
        r#"schema o version 1
aggregate Customer {
  key id: string(12)
  1 name: string(40)
  2 credit: decimal(18,2)
  3 email: string(60) optional
  4 tier: string(10) optional
}
profile narrow for service "narrow" {
  get    Customer/{id}
  insert Customer
  update Customer/{id} fields(name, credit, email)
}
"#,
    )
    .unwrap();
    let (c, o) = oliviadb(&["codegen", p(&f), "--lang", "openapi", "--profile", "narrow", "--out", p(&d)]);
    assert_eq!(c, 0, "{o}");
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("openapi.json")).unwrap()).unwrap();
    let item = &doc["paths"]["/v1/aggregates/Customer/{id}"];
    let mut names: Vec<&str> = item["patch"]["requestBody"]["content"]["application/json"]["schema"]["properties"]["fields"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    names.sort();
    assert_eq!(names, ["credit", "email", "name"], "{item}");
    let s = &doc["components"]["schemas"]["CustomerFields"];
    assert_eq!(s["required"], serde_json::json!(["name", "credit"]), "{s}");
    assert!(s["properties"]["tier"]["oneOf"].is_array(), "an optional field may be null: {s}");
}

/// Non-zero error exits (1 failure, 2 usage) always say why (`oliviadb COMMAND: WHY`).
#[test]
fn an_exit_3_always_says_why() {
    let d = tmp("exit3");
    for (args, want) in [
        (vec!["schema", "plan", "no-such.olv", "--against", p(&d)], 3),
        (vec!["schema", "apply", "no-such.olv"], 3),
        (vec!["schema", "plan"], 2),
        (vec!["nosuchcommand"], 2),
    ] {
        let (c, o) = oliviadb(&args);
        assert_eq!(c, want, "{args:?}: {o}");
        assert!(o.contains("oliviadb ") && o.len() > "oliviadb x: ".len(), "{args:?}: exit {want} without a message: {o:?}");
    }
}

/// Issue 22: `--help` and `-h` print the usage with exit 0, for the whole program and for a
/// command; the usage names `codegen` and every `--lang` value of the generators.
#[test]
fn help_prints_the_usage() {
    for flag in ["--help", "-h"] {
        let (c, o) = oliviadb(&[flag]);
        assert_eq!(c, 0, "{o}");
        assert!(o.starts_with("usage:\n") && o.contains("oliviadb codegen FILE --lang rust|ts|python|java"), "{o}");
        assert!(o.contains("oliviadb schema  client FILE --lang rust|ts|python|java"), "{o}");
    }
    let (c, o) = oliviadb(&["schema", "client", "--help"]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("schema  client") && !o.contains("oliviadb backup"), "{o}");
    let (c, o) = oliviadb(&["codegen", "-h"]);
    assert_eq!(c, 0, "{o}");
    assert!(o.starts_with("usage:\n  oliviadb codegen FILE --lang") && !o.contains("oliviadb backup"), "{o}");
    let (c, o) = oliviadb(&["backup", "--help"]);
    assert!(c == 0 && o.contains("oliviadb backup  --store") && o.contains("--server-dir") && !o.contains("oliviadb restore"), "{o}");
}

#[test]
fn check_warns_of_declarations_with_no_effect_and_profile_check_lists_scope_and_approval() {
    // Issue 129: these pass the check and work; the warnings say what has no effect or costs.
    let d = tmp("warn");
    let f = d.join("w.olv");
    std::fs::write(
        &f,
        r#"schema w version 1
aggregate Doc {
  key id: string(4)
  1 name: string(8)
  2 blob: bytes(100000)
  child Line [n: int32] duplicate { 1 qty: int16 }
}
index line_by_qty on Doc/Line(qty) unique async
profile loader for service "loader" {
  txn scope cross on (Doc)
  get Doc/{id}
  insert Doc fields(name)
  update Doc/{id} fields(name)
}
profile agent for agent "agent" {
  txn scope cross max 3 records
  propose update Doc/{id} fields(name)
}
profile boss for service "boss" {
  approve proposals of agent
  get Doc/{id}
}
"#,
    )
    .unwrap();
    let (c, o) = oliviadb(&["schema", "check", p(&f)]);
    assert_eq!(c, 0, "{o}");
    for want in [
        "Doc.blob: a fixed width of 100000 bytes",
        "index line_by_qty: async has no effect on a unique index",
        "profile loader: insert Doc fields(...) has no effect",
    ] {
        assert!(o.contains(want), "{want} in\n{o}");
    }
    let (c, o) = oliviadb(&["profile", "check", p(&f)]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("profile loader: txn scope cross on (Doc)\n"), "{o}");
    assert!(o.contains("profile agent: txn scope cross max 3 records\n"), "{o}");
    assert!(o.contains("profile boss: approve proposals of agent\n"), "{o}");
}

#[test]
fn codegen_spring_option_emits_java_repositories_and_rejects_other_languages() {
    let d = tmp("spring-cg");
    let f = d.join("shop.olv");
    std::fs::write(
        &f,
        r#"schema shop version 1
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
}
index shelves_by_label on Shelf(label)
profile app for service "app" {
  get Shelf/{id}
  list Shelf limit 100
  insert Shelf
  update Shelf/{id} fields(label)
  delete Shelf/{id}
  lookup shelves_by_label -> Shelf
}
"#,
    )
    .unwrap();
    let out = d.join("java");
    let (c, o) = oliviadb(&["codegen", p(&f), "--lang", "java", "--profile", "app", "--spring", "--out", p(&out)]);
    assert_eq!(c, 0, "{o}");
    let repo = std::fs::read_to_string(out.join("com/oliviadb/gen/shop/app/ShelfRepository.java")).unwrap();
    assert!(repo.contains("interface ShelfRepository extends AggregateRepository<Shelf, String>"), "{repo}");
    assert!(repo.contains("findByIdStartingWith(String prefix)"), "{repo}");
    assert!(repo.contains("findByLabel(String label)"), "{repo}");
    let cfg = std::fs::read_to_string(out.join("com/oliviadb/gen/shop/app/ShopRepositories.java")).unwrap();
    assert!(cfg.contains("AggregateMapping<Shelf, String> shelfMapping()"), "{cfg}");

    // Every root has a repository: nothing is said about one that is left out.
    assert!(!o.contains("--spring: no repository"), "{o}");

    let (c, o) = oliviadb(&["codegen", p(&f), "--lang", "rust", "--profile", "app", "--spring", "--out", p(&d.join("rs"))]);
    assert_eq!(c, 2, "{o}");
}

/// Issue 253: `--spring` writes an append-only repository for a profile without `delete` and says
/// which writes it refuses; it still exits 0 and writes the other files.
#[test]
fn codegen_spring_says_which_root_has_no_repository_and_why() {
    let d = tmp("spring-skip");
    let f = d.join("shop.olv");
    std::fs::write(
        &f,
        r#"schema shop version 1
aggregate Shelf {
  key id: string(16)
  1 label: string(40)
}
profile app for service "app" {
  get Shelf/{id}
  list Shelf limit 100
  insert Shelf
  update Shelf/{id} fields(label)
}
"#,
    )
    .unwrap();
    let out = d.join("java");
    let (c, o) = oliviadb(&["codegen", p(&f), "--lang", "java", "--profile", "app", "--spring", "--out", p(&out)]);
    assert_eq!(c, 0, "{o}");
    assert!(
        o.lines().any(|l| l == "--spring: the repository for Shelf is append-only: the profile has no `delete` grant on it; the writes it lacks are refused by name"),
        "{o}"
    );
    assert!(out.join("com/oliviadb/gen/shop/app/ShelfRepository.java").exists());
    assert!(out.join("com/oliviadb/gen/shop/app/Shelf.java").exists());
    // Without the option nothing is said.
    let (c, o) = oliviadb(&["codegen", p(&f), "--lang", "java", "--profile", "app", "--out", p(&d.join("plain"))]);
    assert_eq!(c, 0, "{o}");
    assert!(!o.contains("--spring"), "{o}");
}

/// Issue 247: a keyed child type that says neither `unique` nor `duplicate` is unique (it had duplicates
/// before 0.6.0) and needs no warning; `schema plan` against a deployed `duplicate` one is refused.
#[test]
fn a_keyed_child_with_neither_unique_nor_duplicate_is_unique_and_a_plan_from_duplicate_is_refused() {
    let d = tmp("twins");
    let body = |c: &str| {
        format!(
            "schema t version 1\naggregate Party {{\n  key id: string(4)\n  1 name: string(8)\n  child Entry [posted: timestamp desc, seq: int32] {c} {{ 1 amount: decimal(18,2) }}\n}}\n"
        )
    };
    let (old, new) = (d.join("old.olv"), d.join("new.olv"));
    std::fs::write(&old, body("duplicate")).unwrap();
    std::fs::write(&new, body("").replace("version 1", "version 2")).unwrap();
    for cmd in ["schema", "profile"] {
        let (c, o) = oliviadb(&[cmd, "check", p(&new)]);
        assert_eq!(c, 0, "{o}");
        assert!(!o.contains("keyed child type with neither"), "{cmd}: {o}");
    }
    let (c, o) = oliviadb(&["schema", "plan", p(&new), "--against", p(&old)]);
    assert_ne!(c, 0, "{o}");
    assert!(o.contains("twins duplicate -> unique") && o.contains("write `duplicate`"), "{o}");
}

/// Issue 263 & #921: `--json` on a command whose output is text is refused (exit 2), not ignored.
#[test]
fn json_is_refused_where_the_output_is_text() {
    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    for sub in [["schema", "fmt"], ["schema", "json"], ["schema", "lock"]] {
        let (c, _) = oliviadb(&[sub[0], sub[1], "--json", bank]);
        assert_eq!(c, 2, "{sub:?} --json");
    }
}

/// Issue 265: `status --server` with a URL says at once that the DL/I server takes HOST:PORT.
#[test]
fn status_with_a_url_names_the_address_form() {
    let (c, _) = oliviadb(&["status", "--server", "https://localhost:23443"]);
    assert_eq!(c, 2);
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(["status", "--server", "https://localhost:23443"]).output().unwrap();
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("HOST:PORT") && !e.contains("lookup"), "{e}");
}

/// Issue 263 & #921: `COMMAND --help` describes each flag of the command's usage lines and ends with the
/// exit codes; `oliviadb dli COMMAND` is `oliviadb COMMAND` for the DL/I system's commands.
#[test]
fn help_describes_the_flags_and_lists_the_exit_codes() {
    let (c, o) = oliviadb(&["backup", "--help"]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("\nflags:\n") && o.contains("--server-dir") && o.contains("all three of its trees"), "{o}");
    assert!(o.contains("--link ") && o.contains("hard-link"), "{o}");
    assert!(!o.contains("--timestamp-ms"), "only the flags of the command: {o}");
    assert!(o.contains("\nexit codes: 0 done;") && o.contains("2 wrong usage") && o.contains("3 refused by a check"), "{o}");
    let (c, o) = oliviadb(&["pitr", "restore", "--help"]);
    assert!(c == 0 && o.contains("--timestamp-ms") && o.contains("give this or --at, not both"), "{o}");
    // `--out` is not mistaken for `--out-x`; `--at` is found in `--at VERSION` only as a whole word.
    let (c, o) = oliviadb(&["dli", "status", "--help"]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("oliviadb status  --server ADDR") && o.contains("address of the DL/I server"), "{o}");
    let (c, o) = oliviadb(&["dli", "bogus"]);
    assert_eq!(c, 2, "{o}");
    assert!(o.contains("oliviadb dli: serve, status"), "{o}");
}

/// OliviaDB/oliviadb#455 & #921: `schema plan` names what a changed profile loses; with
/// `--fail-on-lost-access` the plan is refused (exit 3) for CI, and `--json` carries the lines.
#[test]
fn plan_names_lost_access_and_can_fail_on_it() {
    let d = tmp("lost");
    let bank = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv")).unwrap();
    let old = d.join("v3.olv");
    std::fs::write(&old, &bank).unwrap();
    let v4 = bank.replace("schema bank version 3", "schema bank version 4").replace("  lookup card_by_pan -> Customer\n", "");
    let new = d.join("v4.olv");
    std::fs::write(&new, &v4).unwrap();
    let (c, o) = oliviadb(&["schema", "plan", p(&new), "--against", p(&old)]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("warning profile teller: loses lookup card_by_pan\n") && o.ends_with("plan accepted\n"), "{o}");
    let (c, o) = oliviadb(&["schema", "plan", p(&new), "--against", p(&old), "--fail-on-lost-access"]);
    assert_eq!(c, 3, "{o}");
    assert!(o.contains("loses lookup card_by_pan") && o.ends_with("plan refused: access is lost (--fail-on-lost-access)\n"), "{o}");
    // One verdict: a refused plan is not also called accepted.
    assert!(!o.contains("plan accepted"), "{o}");
    let (c, o) = oliviadb(&["schema", "plan", p(&new), "--against", p(&old), "--json"]);
    assert_eq!(c, 0, "{o}");
    assert!(o.contains("\"loses_access\":true") && o.contains("loses lookup card_by_pan"), "{o}");
    let (c, o) = oliviadb(&["schema", "plan", p(&old), "--against", p(&old), "--fail-on-lost-access"]);
    assert_eq!((c, o.as_str()), (0, "no changes\nplan accepted\n"));
}

/// OliviaDB/oliviadb#258 & #921: `schema check` fails what `profile check` fails (a grant that scans
/// without declaring it), so that the two agree; with `scan` declared the same schema passes.
#[test]
fn schema_check_refuses_a_grant_that_scans_without_declaring_it() {
    let d = tmp("scan258");
    let src = "schema s version 1
aggregate A {
  key id: string(4)
  child C [n: int32] unique {
    1 v: string(4)
  }
}
profile p for service \"p\" {
  range A/{id}/C by v limit 10
}
";
    let f = d.join("s.olv");
    std::fs::write(&f, src).unwrap();
    let (code, out) = oliviadb(&["schema", "check", f.to_str().unwrap()]);
    assert_eq!(code, 3, "{out}");
    assert!(out.contains("range A/{id}/C by v") && out.contains("profile p"), "{out}");
    let (pc, _) = oliviadb(&["profile", "check", f.to_str().unwrap()]);
    assert_eq!(pc, 3, "the profile check agrees");
    std::fs::write(&f, src.replace("limit 10", "limit 10 scan")).unwrap();
    let (code, out) = oliviadb(&["schema", "check", f.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}");
}

/// OliviaDB/oliviadb#258 & #921: `schema plan` refuses a change that introduces a grant `schema check`
/// refuses, and lets through a change of a schema that already has one (a server serves it).
#[test]
fn schema_plan_refuses_only_a_refusal_the_change_introduces() {
    let d = tmp("plan258");
    let src = "schema s version 1\naggregate A {\n  key id: string(4)\n  child C [n: int32] unique {\n    1 v: string(4)\n  }\n}\nprofile p for service \"p\" {\n  range A/{id}/C by v limit 10\n}\n";
    let next = src.replace("version 1", "version 2").replace("1 v: string(4)", "1 v: string(4)\n    2 w: string(4)");
    let (old, new, clean) = (d.join("old.olv"), d.join("new.olv"), d.join("clean.olv"));
    std::fs::write(&old, src).unwrap();
    std::fs::write(&new, &next).unwrap();
    std::fs::write(&clean, src.replace("limit 10", "limit 10 scan")).unwrap();
    let (c, o) = oliviadb(&["schema", "plan", p(&new), "--against", p(&old)]);
    assert_eq!(c, 0, "{o}");
    let (c, o) = oliviadb(&["schema", "plan", p(&new), "--against", p(&clean)]);
    assert_eq!(c, 3, "{o}");
    assert!(o.contains("range A/{id}/C by v") && o.contains("declare `scan`"), "{o}");
}

/// Refs OliviaDB/oliviadb#921: `--json` emits one JSON document on stdout and nothing else across
/// `schema check`, `profile check`, `schema plan` (with removed profile & `--fail-on-lost-access`),
/// `schema apply`, and `migrate` (including refused steps); unknown `--profile` exits 2 in both
/// `profile check` and `codegen`; `schema apply` on an empty or missing dir leaves no `memory/` dir;
/// offline `migrate --store` and `schema apply --store` refresh `clean-shutdown` without masking an
/// unclean stop.
#[test]
fn json_single_doc_exit_codes_empty_dir_and_clean_stop_marker_921() {
    let d = tmp("921");
    let v1_src = "schema s version 1\naggregate A {\n  key id: string(4)\n  residency eu\n  1 name: string(20)\n}\nprofile app for service \"app\" {\n  get A/{id}\n}\nprofile extra for service \"extra\" {\n  get A/{id}\n}\n";
    let v2_src = "schema s version 2\naggregate A {\n  key id: string(4)\n  residency eu\n  1 name: string(20)\n  2 note: string(20) optional\n}\nprofile app for service \"app\" {\n  get A/{id}\n}\n";
    let bad_src = "schema s version 1\naggregate A {\n  key id: string(4)\n  1 x: decimal(5,6)\n}\n";
    let scan_src = "schema s version 1\naggregate A {\n  key id: string(4)\n}\nprofile p for service \"p\" {\n  list A\n}\n";
    let (f1, f2, fbad, fscan) = (d.join("v1.olv"), d.join("v2.olv"), d.join("bad.olv"), d.join("scan.olv"));
    std::fs::write(&f1, v1_src).unwrap();
    std::fs::write(&f2, v2_src).unwrap();
    std::fs::write(&fbad, bad_src).unwrap();
    std::fs::write(&fscan, scan_src).unwrap();

    // Helper capturing stdout and stderr separately so we prove stdout is strictly one JSON doc.
    let run_sep = |args: &[&str]| -> (i32, String, String) {
        let mut out = vec![];
        let mut err = vec![];
        let code = run_capturing(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    };

    // 1. Unknown --profile exits 2 in BOTH `profile check` and `codegen`.
    let (c1, _, _) = run_sep(&["profile", "check", p(&f1), "--profile", "nope"]);
    let (c2, _, _) = run_sep(&["codegen", p(&f1), "--lang", "ts", "--profile", "nope", "--out", p(&d.join("cg"))]);
    assert_eq!((c1, c2), (2, 2));

    // 2. `schema check --json`: ok with warning (exit 0) and error with line/col (exit 3).
    let (c, out, _) = run_sep(&["schema", "check", p(&f1), "--json"]);
    assert_eq!(c, 0, "{out}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("one JSON document");
    assert_eq!(j["ok"], true);
    assert!(
        j["files"][0]["diagnostics"].as_array().unwrap().iter().any(|d| d["severity"] == "warning" && d["message"].as_str().unwrap().contains("residency eu")),
        "{j}"
    );

    let (c, out, _) = run_sep(&["schema", "check", p(&fbad), "--json"]);
    assert_eq!(c, 3, "{out}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("one JSON document");
    assert_eq!(j["ok"], false);
    assert_eq!(j["files"][0]["diagnostics"][0]["line"], 4, "{j}");

    // 3. `profile check --json`: fails (exit 3) and passes (exit 0) as single JSON docs.
    let (c, out, _) = run_sep(&["profile", "check", p(&fscan), "--json"]);
    assert_eq!(c, 3, "{out}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("one JSON document");
    assert_eq!(j["ok"], false);
    assert!(j["diagnostics"].as_array().unwrap().iter().any(|d| d["severity"] == "error"), "{j}");

    // 4. `schema plan --json` includes removed profile and `--fail-on-lost-access` stays ONE JSON doc.
    let (c, out, _) = run_sep(&["schema", "plan", p(&f2), "--against", p(&f1), "--fail-on-lost-access", "--json"]);
    assert_eq!(c, 3, "{out}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("one JSON document");
    assert_eq!(j["loses_access"], true);
    assert_eq!(j["refused"], true);
    assert!(j["profiles"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains("extra removed")), "{j}");
    assert!(j["profile_changes"].as_array().unwrap().iter().any(|x| x["what"] == "profile extra" && x["warning"] == true), "{j}");

    // 5. `schema apply` on empty or missing directory leaves NO `memory/` directory behind.
    let empty = d.join("empty-store");
    std::fs::create_dir_all(&empty).unwrap();
    let (c, _, err) = run_sep(&["schema", "apply", p(&f1), "--store", p(&empty)]);
    assert_eq!(c, 3, "{err}");
    assert!(err.contains("start oliviadb-server"), "{err}");
    assert!(std::fs::read_dir(&empty).unwrap().next().is_none(), "empty store must stay empty");

    let missing = d.join("no-such-store");
    let (c, _, err) = run_sep(&["schema", "apply", p(&f1), "--store", p(&missing)]);
    assert_eq!(c, 3, "{err}");
    assert!(!missing.exists(), "missing store must not be created");

    // 6. Offline `migrate --store` on a new store writes `clean-shutdown`, and `migrate --json`
    // on a refused step prints ONE JSON array on stdout (exit 3).
    let mig_dir = d.join("mig");
    std::fs::create_dir_all(&mig_dir).unwrap();
    std::fs::write(mig_dir.join("V001.olv"), v1_src).unwrap();
    let store = d.join("srv-data");
    std::fs::create_dir_all(&store).unwrap();
    let (c, out, err) = run_sep(&["migrate", "--dir", p(&mig_dir), "--store", p(&store), "--json"]);
    assert_eq!(c, 0, "out={out} err={err}");
    let arr: serde_json::Value = serde_json::from_str(&out).expect("one JSON array");
    assert_eq!(arr[0]["status"], "applied");
    assert!(store.join("clean-shutdown").is_file(), "offline migrate on new store must leave clean-shutdown marker");

    // Refused breaking migration step with `--json`: ONE JSON array on stdout, exit 3.
    std::fs::write(mig_dir.join("V002_break.olv"), v1_src.replace("version 1", "version 2").replace("key id: string(4)", "key id: string(8)")).unwrap();
    let (c, out, _) = run_sep(&["migrate", "--dir", p(&mig_dir), "--store", p(&store), "--json"]);
    assert_eq!(c, 3, "{out}");
    let arr: serde_json::Value = serde_json::from_str(&out).expect("one JSON array on refusal");
    assert!(arr.as_array().unwrap().iter().any(|x| x["status"] == "refused" && x["step"] == "V002_break"), "{arr}");

    // 7. `schema apply --json` writes ONE JSON document on stdout (no trailing text) and refreshes `clean-shutdown`.
    let (c, out, err) = run_sep(&["schema", "apply", p(&f2), "--store", p(&store), "--json"]);
    assert_eq!(c, 0, "out={out} err={err}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("schema apply --json must be one JSON document");
    assert_eq!(j["applied"], true);
    assert_eq!(j["version"], 2);
    assert!(store.join("clean-shutdown").is_file());

    // 8. Unclean stop (`memory/` exists without `clean-shutdown`) is NOT masked by offline `schema apply`.
    std::fs::remove_file(store.join("clean-shutdown")).unwrap();
    let f3 = d.join("v3.olv");
    std::fs::write(
        &f3,
        v2_src.replace("version 2", "version 3").replace("2 note: string(20) optional", "2 note: string(20) optional\n  3 tag: string(10) optional"),
    )
    .unwrap();
    let (c, out, err) = run_sep(&["schema", "apply", p(&f3), "--store", p(&store), "--json"]);
    assert_eq!(c, 0, "out={out} err={err}");
    assert!(!store.join("clean-shutdown").exists(), "offline tool must not mask an unclean shutdown");
}

/// Issue 1179: the help lists every subcommand the guides tell the reader to run.
#[test]
fn help_lists_import_ddl_and_lock() {
    for args in [&["--help"][..], &["schema", "--help"]] {
        let (c, o) = oliviadb(args);
        assert_eq!(c, 0, "{o}");
        assert!(o.contains("oliviadb schema  import-ddl ") && o.contains("oliviadb schema  lock "), "{o}");
    }
    let (c, o) = oliviadb(&["schema", "import-ddl", "--help"]);
    assert!(c == 0 && o.contains("import-ddl FILE.sql...") && !o.contains("schema  export"), "{o}");
}

/// Issue 1179: an option of another command is named in a warning on standard error; in 0.7.x
/// the command does what it did and ends as before. The binary is run: the warning is its own.
#[test]
fn options_of_other_commands_are_warned_of() {
    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    let d = tmp("foreign-options");
    let copy = d.join("copy.olv");
    for (args, flag) in [
        (&["schema", "fmt", bank, "--out", p(&copy)][..], "--out"),
        (&["schema", "fmt", bank, "-o", p(&copy)], "-o"),
        (&["schema", "check", bank, "--lib", "nodir"], "--lib"),
        (&["schema", "check", bank, "--profile", "nope"], "--profile"),
        (&["schema", "check", bank, "--write"], "--write"),
        (&["schema", "check", bank, "--against", p(&copy)], "--against"),
        (&["schema", "json", bank, "--store", p(&copy)], "--store"),
        (&["schema", "check", bank, "--lang", "java"], "--lang"),
        (&["profile", "check", bank, "--spring"], "--spring"),
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {err}");
        assert!(err.contains(&format!("warning: {flag} is ignored; 0.8.0 will refuse it")), "{args:?}: {err}");
    }
    assert!(!copy.exists(), "an ignored --out wrote a file");
}

/// Which FIELD statements had no TYPE= is known only while the DBD is read: the export, whose
/// schema writes every type out, names them.
#[test]
fn export_names_the_fields_typed_by_default() {
    let d = tmp("bydefault");
    let lib = d.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("bankdb.dbd"), DBD).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(["schema", "export", "--lib", p(&lib)]).output().unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{err}");
    let named: Vec<&str> = err.lines().filter(|l| l.contains("has no TYPE=")).collect();
    assert_eq!(
        named,
        [
            "oliviadb schema export: BANKDB.CUST.CNAME: its FIELD has no TYPE=, so it is taken as characters (TYPE=C)",
            "oliviadb schema export: BANKDB.ACCT.ACCTNO: its FIELD has no TYPE=, so it is taken as characters (TYPE=C)",
        ]
    );
    assert!(!out.contains("has no TYPE="), "{out}");
}

/// Refs OliviaDB/oliviadb#1163: unknown `--profile` exits 2 and lists the declared profiles across
/// `codegen`, `schema client`, and `profile check`; `codegen` accepts repeated `--profile` while
/// `schema client` and `profile check` still refuse a repeated `--profile`.
#[test]
fn unknown_profile_lists_declared_and_codegen_allows_multiple_profiles_1163() {
    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    let d = tmp("profile-1163");
    let out = d.join("out");
    for args in [
        &["codegen", bank, "--lang", "ts", "--profile", "nope", "--out", p(&out)][..],
        &["schema", "client", bank, "--lang", "ts", "--profile", "nope", "--out", p(&out)],
        &["profile", "check", bank, "--profile", "nope"],
        &["codegen", bank, "--lang", "ts", "--profile", "teller", "--profile", "nope", "--out", p(&out)],
    ] {
        let (c, o) = oliviadb(args);
        assert_eq!(c, 2, "{args:?}: {o}");
        assert!(o.contains("no profile nope") && o.contains("the schema declares") && o.contains("teller"), "{args:?}: expected declared profiles in: {o}");
    }
    // Several `--profile` flags work in `oliviadb codegen` (docs/typed-clients.md).
    let multi = d.join("multi");
    let (c, o) = oliviadb(&["codegen", bank, "--lang", "ts", "--profile", "teller", "--profile", "kyc_agent", "--out", p(&multi)]);
    assert_eq!(c, 0, "{o}");
    assert!(multi.join("teller.ts").is_file() && multi.join("kyc_agent.ts").is_file(), "{o}");
    // Single-profile commands still refuse a repeated `--profile`.
    for args in [
        &["profile", "check", bank, "--profile", "teller", "--profile", "kyc_agent"][..],
        &["schema", "client", bank, "--lang", "ts", "--profile", "teller", "--profile", "kyc_agent", "--out", p(&out)],
    ] {
        let (c, o) = oliviadb(args);
        assert_eq!(c, 2, "{args:?}: {o}");
        assert!(o.contains("--profile was given twice"), "{args:?}: {o}");
    }
}

/// Refs OliviaDB/oliviadb#975: `oliviadb codegen --help` notes `--api 1` is deprecated and
/// generating API 1 prints one deprecation line on stderr naming `EntityDb` and `--api 2`.
#[test]
fn codegen_api1_warns_on_stderr_and_in_help() {
    let (c, help) = oliviadb(&["codegen", "--help"]);
    assert_eq!(c, 0, "{help}");
    assert!(help.contains("--api") && help.contains("deprecated") && help.contains("--api 2"), "{help}");

    let bank = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv");
    let d = tmp("codegen-api1-warn");
    let out1 = d.join("api1");
    let out2 = d.join("api2");
    let o1 = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb"))
        .args(["codegen", bank, "--lang", "ts", "--profile", "teller", "--out", p(&out1)])
        .output()
        .unwrap();
    assert!(o1.status.success(), "{}", String::from_utf8_lossy(&o1.stderr));
    let err1 = String::from_utf8_lossy(&o1.stderr);
    assert!(err1.contains("deprecation:") && err1.contains("--api 1") && err1.contains("EntityDb") && err1.contains("--api 2"), "{err1}");

    let o2 = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb"))
        .args(["codegen", bank, "--lang", "ts", "--profile", "teller", "--api", "2", "--out", p(&out2)])
        .output()
        .unwrap();
    assert!(o2.status.success(), "{}", String::from_utf8_lossy(&o2.stderr));
    let err2 = String::from_utf8_lossy(&o2.stderr);
    assert!(!err2.contains("--api 1 is deprecated"), "{err2}");
    // Java API 1 is what the Spring integrations take: no line.
    let o3 = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb"))
        .args(["codegen", bank, "--lang", "java", "--profile", "teller", "--out", p(&d.join("java"))])
        .output()
        .unwrap();
    assert!(o3.status.success(), "{}", String::from_utf8_lossy(&o3.stderr));
    let err3 = String::from_utf8_lossy(&o3.stderr);
    assert!(!(err3.contains("deprecated") || err3.contains("deprecation")), "{err3}");
}

/// `codegen` writes below `--out` whatever a schema and its profile are called (spec/schema.md: a
/// name in backquotes is any text), in every language and API; a TypeScript file whose names
/// are a path below it keeps them as they are written.
#[test]
fn generated_files_stay_below_out() {
    let source = |schema: &str, profile: &str| {
        format!(
            "schema `{schema}` version 1\naggregate Customer {{\n  key id: string(12)\n  1 name: string(80)\n}}\nprofile `{profile}` for service \"app\" {{\n  consistency strong\n  get Customer/{{id}}/**\n}}\n"
        )
    };
    fn files(d: &Path, below: &Path, all: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                files(&path, below, all)
            } else {
                // The names below are written with `/`, on Windows too.
                all.push(p(path.strip_prefix(below).unwrap()).replace(std::path::MAIN_SEPARATOR, "/"))
            }
        }
    }
    let run = |schema: &str, profile: &str, args: &[&str]| -> (i32, String, Vec<String>) {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("s.olv");
        std::fs::write(&f, source(schema, profile)).unwrap();
        let out = t.path().join("a/b/out");
        std::fs::create_dir_all(&out).unwrap();
        let (c, o) = oliviadb(&[&["codegen", p(&f), "--out", p(&out)], args].concat());
        let (mut all, mut below) = (vec![], vec![]);
        files(t.path(), t.path(), &mut all);
        files(&out, &out, &mut below);
        assert_eq!(all.len(), below.len() + 1, "{schema} {profile} {args:?}: {all:?}\n{o}");
        below.sort();
        (c, o, below)
    };
    let (schema, profile) = ("../../esc/pwn", "../p/q");
    for lang in ["ts", "python", "java", "rust", "openapi"] {
        for more in [&[][..], &["--api", "2"], &["--spring"]] {
            if more == ["--spring"] && lang != "java" || more == ["--api", "2"] && lang == "openapi" {
                continue;
            }
            let (c, o, made) = run(schema, profile, &[&["--lang", lang, "--profile", profile], more].concat());
            assert!(c == 0 && !made.is_empty(), "{lang} {more:?}: {c} {o}");
        }
    }
    for (args, file) in [
        (&["--profile", profile][..], "______esc_pwn____p_q.ts"),
        (&["--profile", profile, "--api", "2"], "______esc_pwn____p_q_v2.ts"),
        (&["--api", "2", "--admin"], "______esc_pwn_admin_v2.ts"),
        (&[], "______esc_pwn.ts"),
    ] {
        let (c, o, made) = run(schema, profile, &[&["--lang", "ts"], args].concat());
        assert_eq!((c, made), (0, vec![file.to_string()]), "{args:?}: {o}");
    }
    for (schema, profile, file) in [("shop", "app", "shop_app.ts"), ("My Shop-é", "a.B", "My Shop-é_a.B.ts"), ("..dir/shop", "app", "..dir/shop_app.ts")] {
        let (c, o, made) = run(schema, profile, &["--lang", "ts", "--profile", profile]);
        assert_eq!((c, made), (0, vec![file.to_string()]), "{o}");
        let (c, o, made) = run(schema, profile, &["--lang", "ts", "--profile", profile, "--api", "2"]);
        assert_eq!((c, made), (0, vec![file.replace(".ts", "_v2.ts")]), "{o}");
    }
}

/// A variant's discriminator written without a number keeps the one it has; a new field that the text
/// gives that number would read the discriminator's stored values as its own. Every command that
/// settles numbers refuses it, and nothing is deployed.
#[test]
fn a_new_field_never_takes_the_number_of_the_discriminator() {
    let d = tmp("disc");
    let v1 = "schema t version 1\n\naggregate Member {\n  key id: string(8)\n  1 name: string(20)\n  kind: enum { person = \"P\", company = \"C\" }\n  variant on kind {\n    person {\n      2 nick: string(20)\n    }\n    company {\n      3 regNo: string(20)\n    }\n  }\n}\n\nprofile app for service \"dev\" {\n  get Member/{id}\n  insert Member\n}\n";
    let v2 = v1.replace("version 1", "version 2").replace("  1 name: string(20)\n", "  1 name: string(20)\n  4 phone: string(20) optional\n");
    let (a, b) = (d.join("a.olv"), d.join("b.olv"));
    std::fs::write(&a, v1).unwrap();
    std::fs::write(&b, &v2).unwrap();
    let says = "Member.phone: number 4 is the number of kind (the discriminator of the variant)";
    let (c, o) = oliviadb(&["schema", "plan", p(&b), "--against", p(&a)]);
    assert!(c == 3 && o.contains(says) && o.contains("for example 5") && !o.contains("plan accepted"), "{c} {o}");
    // With the lock of the first version beside the file, `schema check` says the same.
    let (c, o) = oliviadb(&["schema", "lock", p(&a)]);
    assert_eq!(c, 0, "{o}");
    std::fs::copy(d.join("a.lock"), d.join("b.lock")).unwrap();
    let (c, o) = oliviadb(&["schema", "check", p(&b)]);
    assert!(c != 0 && o.contains(says), "{c} {o}");
    let (c, o) = oliviadb(&["codegen", p(&b), "--lang", "rust", "--out", p(&d.join("gen"))]);
    assert!(c != 0 && o.contains(says), "{c} {o}");
    // The number it names is accepted.
    std::fs::remove_file(d.join("b.lock")).unwrap();
    std::fs::write(&b, v2.replace("4 phone", "5 phone")).unwrap();
    let (c, o) = oliviadb(&["schema", "plan", p(&b), "--against", p(&a)]);
    assert!(c == 0 && o.ends_with("plan accepted\n"), "{o}");
    // A new field without a written number skips it.
    std::fs::write(&b, v2.replace("4 phone", "phone")).unwrap();
    let (c, o) = oliviadb(&["schema", "plan", p(&b), "--against", p(&a)]);
    assert!(c == 0 && o.contains("Member.phone: added, optional (number 5"), "{o}");
}
