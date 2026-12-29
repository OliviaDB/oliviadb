//! Several `--profile` in one unit (`spec/sdk-dsl.md` 1.1, OliviaDB/oliviadb#355).

use oliviadb_schema::codegen::{Lang, dsl};

const BANK: &str = include_str!("../../oliviadb-server/tests/profiles_355/bank.olv");

fn generate(lang: Lang, profiles: &[&str]) -> Result<Vec<(String, String)>, String> {
    let sc = oliviadb_schema::load(BANK).unwrap();
    let mut opts = dsl::DslOptions::default();
    match profiles {
        [one] => opts.profile = Some(one.to_string()),
        many => opts.profiles = many.iter().map(|p| p.to_string()).collect(),
    }
    dsl::generate(&sc, lang, &opts)
}

/// `OLIVIADB_KEEP_355=DIR` keeps what was generated, for the compilers of the languages.
fn keep(lang: &str, files: &[(String, String)]) {
    let Ok(dir) = std::env::var("OLIVIADB_KEEP_355") else { return };
    for (rel, text) in files {
        let p = std::path::Path::new(&dir).join(lang).join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

#[test]
fn what_two_profiles_see_alike_is_shared() {
    let sc = oliviadb_schema::load(BANK).unwrap();
    let opts = dsl::DslOptions { profiles: vec!["app".into(), "report".into(), "support".into()], ..Default::default() };
    let u = oliviadb_schema::codegen::multi::unit(&sc, Lang::Ts, &opts).unwrap();
    // support sees tax_id masked: no type that has the field, or names one that does, is one for
    // all three.
    assert!(u.notes.iter().any(|n| n.starts_with("Customer: the model is not shared: field tax_id is masked for support")), "{:?}", u.notes);
    let two = dsl::DslOptions { profiles: vec!["app".into(), "report".into()], ..Default::default() };
    let u = oliviadb_schema::codegen::multi::unit(&sc, Lang::Ts, &two).unwrap();
    // A profile that writes and one that reads share what they read alike.
    assert_eq!(u.models.iter().map(String::as_str).collect::<Vec<_>>(), ["Customer", "Customer/Account", "Note"], "{:?}", u.notes);
    assert!(u.patches.is_empty(), "report changes nothing");
}

#[test]
fn a_unit_refuses_what_it_cannot_name() {
    let err = generate(Lang::Ts, &["app", "app"]).unwrap_err();
    assert!(err.contains("app and app both give the module app"), "{err}");
    let sc = oliviadb_schema::load(BANK).unwrap();
    for (api, spring) in [(2, false), (1, true)] {
        let opts = dsl::DslOptions { profiles: vec!["app".into(), "report".into()], api, spring, ..Default::default() };
        assert!(dsl::generate(&sc, Lang::Java, &opts).unwrap_err().contains("version 1"));
    }
}

#[test]
fn typescript_unit() {
    let files = generate(Lang::Ts, &["app", "report"]).unwrap();
    keep("ts", &files);
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(names, ["shared.ts", "app.ts", "report.ts"]);
    let (shared, app, report) = (&files[0].1, &files[1].1, &files[2].1);
    assert!(shared.contains("export interface Customer ") && !shared.contains("class "), "data only");
    for m in [app, report] {
        assert!(!m.contains("export interface Customer "));
        assert!(m.contains("from \"./shared.ts\"") && m.contains("static key("));
    }
    assert!(app.contains("export type CustomerPatch") && !report.contains("export type CustomerPatch"));
}

/// One `--profile` generates what it did before units existed: the hashes were taken from the
/// output of the generator of the commit before them. A change of the generator that means to change
/// this output takes the new hashes.
#[test]
fn one_profile_generates_what_it_did() {
    let fnv = |b: &[u8]| b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3));
    let before = [
        (Lang::Rust, "app", 0xde8df5482fe303aa),
        (Lang::Rust, "report", 0x4fd33d582b835783),
        (Lang::Rust, "support", 0xb4ed3fdd40d9709d),
        (Lang::Ts, "app", 0x9f2c1d0387e68c25),
        (Lang::Ts, "report", 0x7fcdf3fdc613082f),
        (Lang::Ts, "support", 0xfbd02c0435247962),
        (Lang::Python, "app", 0x23907f0ec039bc6c),
        (Lang::Python, "report", 0x410ec258f855e499),
        (Lang::Python, "support", 0x36a51f88ca49f985),
        (Lang::Java, "app", 0x2af5fa8db0ae0f6d),
        (Lang::Java, "report", 0x43f1b7221151e1b7),
        (Lang::Java, "support", 0x20e14ae4a2375374),
    ];
    let mut diffs = vec![];
    for (lang, profile, hash) in before {
        // The output names the generator's version: hashed as 0.6.8 wrote it, so that a release does
        // not move the hashes. The release an interface was deprecated in is not that version, also
        // while the two are equal.
        let as_068 =
            |s: &str| s.replace(env!("CARGO_PKG_VERSION"), "0.6.8").replace("since 0.6.8", "since 0.7.1").replace("since = \"0.6.8\"", "since = \"0.7.1\"");
        let now = generate(lang, &[profile]).unwrap().iter().fold(0, |h, f| h ^ fnv(as_068(&f.1).as_bytes()));
        if now != hash {
            diffs.push(format!("{lang:?} of profile {profile}: {now:#x} (was {hash:#x})"));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

#[test]
fn python_unit() {
    let files = generate(Lang::Python, &["app", "report"]).unwrap();
    keep("python", &files);
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(names, ["bank/__init__.py", "bank/shared.py", "bank/app.py", "bank/report.py", "bank/py.typed"]);
    let (shared, app, report) = (&files[1].1, &files[2].1, &files[3].1);
    assert!(shared.contains("class Customer:") && !shared.contains("class CustomerPath") && !shared.contains("def node("), "data only");
    for m in [app, report] {
        assert!(!m.contains("\nclass Customer:\n"));
        assert!(m.contains("from .shared import") && m.contains("def key("));
    }
    assert!(app.contains("class CustomerPatch(_d.Patch):") && !report.contains("CustomerPatch"));
}

#[test]
fn rust_unit() {
    let files = generate(Lang::Rust, &["app", "report"]).unwrap();
    keep("rust", &files);
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(names, ["Cargo.toml", "src/lib.rs", "src/app.rs", "src/report.rs"]);
    let (lib, app, report) = (&files[1].1, &files[2].1, &files[3].1);
    assert!(lib.contains("pub struct Customer {") && !lib.contains("pub struct CustomerPath") && !lib.contains("fn node("), "data only");
    for m in [app, report] {
        assert!(!m.contains("pub struct Customer {"));
        assert!(m.contains("pub use super::{") && m.contains("pub fn key("));
    }
    assert!(app.contains("pub struct CustomerPatch") && !report.contains("pub struct CustomerPatch"));
}

#[test]
fn java_unit() {
    let files = generate(Lang::Java, &["app", "report"]).unwrap();
    keep("java", &files);
    let file = |p: &str| files.iter().find(|f| f.0 == format!("com/oliviadb/gen/bank/{p}.java")).map(|f| f.1.as_str());
    let customer = file("Customer").unwrap();
    assert!(!customer.contains("ModelType") && !customer.contains("node()") && !customer.contains("key("), "data only");
    for m in ["app", "report"] {
        assert!(file(&format!("{m}/Customer")).is_none());
        let path = file(&format!("{m}/CustomerPath")).unwrap();
        assert!(
            path.contains("import com.oliviadb.gen.bank.Customer;")
                && path.contains("static CustomerPath key(")
                && path.contains("static CustomerPath node(Customer model)")
        );
    }
    assert!(file("app/CustomerPatch").is_some() && file("report/CustomerPatch").is_none());
}

/// OliviaDB/oliviadb#357: API 1 keeps masked text a plain string, and says so in one line.
#[test]
fn api1_says_which_fields_a_profile_masks() {
    let sc = oliviadb_schema::load(BANK).unwrap();
    let notes = oliviadb_schema::codegen::api1_mask_notes(&sc, &["app".into(), "support".into()]).unwrap();
    assert_eq!(notes, ["profile support masks Customer.tax_id: API 1 reads a masked text as a plain string, --api 2 types it as Masked"]);
}
