// SPDX-License-Identifier: Apache-2.0
//! `oliviadb schema` and `oliviadb profile`: check with positions, format, export a DBD library,
//! plan against a store (breaking changes refused, exit 2), deploy, and profile checks.
//! Expected outcomes follow from spec/schema.md 4.5 and the definitions below.

use oliviadb_ops::cli::run;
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
    let mut out = vec![];
    let code = run(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out);
    (code, String::from_utf8(out).unwrap())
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
    assert!(o.ends_with("ok, 2 aggregates, 2 indexes, 3 profiles\n"), "{o}");
    let bad = d.join("bad.olv");
    std::fs::write(&bad, "schema s version 1\naggregate A {\n  key k string(3)\n}\n").unwrap();
    let (c, o) = oliviadb(&["schema", "check", p(&bad)]);
    assert_eq!((c, o), (2, format!("{}:3:9: expected ':', found \"string\"\n", bad.display())));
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
    assert_eq!(c, 2, "{o}");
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
    // Without a deployed schema or the libraries there is nothing to plan against.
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
    let sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), p(&store), oliviadb_core::Options::default()).unwrap();
    let dep = oliviadb_schema::canon::parse_json(&sys.deployed_schema(u64::MAX).unwrap().unwrap()).unwrap();
    drop(sys);
    assert_eq!(dep.node("BANKDB/NOTE").unwrap().code, Some(0x0FF));
    assert_eq!(dep.node("BANKDB/ACCT").unwrap().code, Some(0x200));
    // A breaking change: the account key gets longer. Refused, nothing deployed.
    let v3 = v2.replace("schema bank version 2", "schema bank version 3").replace("[ACCTNO: bytes(10)]", "[ACCTNO: bytes(12)]");
    let f3 = d.join("v3.olv");
    std::fs::write(&f3, &v3).unwrap();
    let (c, o) = oliviadb(&["database", "apply", p(&f3), "--store", p(&store)]);
    assert_eq!(c, 2, "{o}");
    assert!(
        o.contains("REFUSED node BANKDB/ACCT: key part ACCTNO: type, collation or direction changes") && o.ends_with("plan refused: breaking changes\n"),
        "{o}"
    );
    let sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), p(&store), oliviadb_core::Options::default()).unwrap();
    assert!(sys.deployed_schema(u64::MAX).unwrap().unwrap().contains("\"version\":2"));
    // Against a file, as JSON.
    let (c, o) = oliviadb(&["schema", "plan", p(&f3), "--against", p(&f2), "--json"]);
    assert_eq!(c, 2);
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
    assert_eq!(c, 3, "{o}");
    let (c, _) = oliviadb(&["schema", "client", bank, "--lang", "ts", "--profile", "teller", "--out", p(&out), "--sdk", "version:1"]);
    assert_eq!(c, 3);
    let out = d.join("kyc-ts");
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "ts", "--profile", "kyc_agent", "-o", p(&out)]);
    assert_eq!(c, 0, "{o}");
    let ts = std::fs::read_to_string(out.join("bank_kyc_agent.ts")).unwrap();
    assert!(ts.contains("get search(): Searchable<CustomerHit>") && ts.contains("export type AccountChange"), "{ts}");
    // Without a profile, an unknown profile, an unknown language.
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "ts", "-o", p(&out)]);
    assert_eq!(c, 3, "{o}");
    let (c, o) = oliviadb(&["schema", "client", bank, "--lang", "ts", "--profile", "nobody", "-o", p(&out)]);
    assert_eq!(c, 2, "{o}");
    assert!(o.contains("no profile nobody"), "{o}");
    let (c, _) = oliviadb(&["schema", "client", bank, "--lang", "go", "--profile", "teller", "-o", p(&out)]);
    assert_eq!(c, 3);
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
