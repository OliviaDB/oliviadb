// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries in Rust (`spec/sdk-dsl.md`, `oliviadb_schema::codegen::dsl`)
//! against a live server: `spec/schema/examples/bank.olv` generated whole and for its
//! `teller` profile, built on the Rust SDK's `oliviadb::dsl` runtime, and the programs in
//! tests/dsl/ run against this crate's server (HTTP and the native protocol) loaded with the
//! data below. Their expected values are worked out by hand from that data. What a profile
//! does not grant, and a key of the wrong type, must not compile (tests/dsl/bad_*.rs). Code
//! generated from the next version of the schema reads nodes the older one wrote, by field
//! number, on a server restarted with the next version (tests/dsl/evolve.rs); code generated
//! from a conflicting version reads with `SchemaMismatch` naming the field (mismatch.rs).
//!
//! The SDK is found by OLIVIADB_RUST_SDK, or
//! `$OLIVIADB_REPOS/oliviadb-rust/oliviadb`); without it the test says so and is skipped,
//! unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use dsl_server::{
    COND, OPTIONAL, bank, bank_conflict, bank_next, doc_examples, example_variables, root, start, start_cond, start_evolved, start_optional, start_profiles,
};
use std::path::{Path, PathBuf};
use std::process::Command;

fn rust_sdk() -> Option<PathBuf> {
    let d = match std::env::var("OLIVIADB_RUST_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root().join("..")).join("oliviadb-rust/oliviadb"),
    };
    if d.join("src/dsl.rs").is_file() {
        return Some(d.canonicalize().unwrap());
    }
    assert!(
        std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"),
        "OLIVIADB_REQUIRE_CLIENTS=1 and the Rust SDK with oliviadb::dsl is not at {}",
        d.display()
    );
    eprintln!("the Rust SDK with oliviadb::dsl is not at {} (OLIVIADB_RUST_SDK, OLIVIADB_REPOS): the typed Rust code is NOT tested", d.display());
    None
}

fn generate(schema: &str, profile: Option<&str>, out: &Path, sdk: &Path, name: &str) {
    generate_api(1, schema, profile, out, sdk, name)
}

fn generate_api(api: u8, schema: &str, profile: Option<&str>, out: &Path, sdk: &Path, name: &str) {
    let sc = oliviadb_schema::load(schema).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions {
        profile: profile.map(String::from),
        api,
        sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()),
        ..Default::default()
    };
    for (rel, mut text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Rust, &opts).unwrap() {
        if rel == "Cargo.toml" {
            // The crate under the name the programs use.
            text = text.replacen(&text.lines().nth(1).unwrap().to_string(), &format!("name = \"{name}\""), 1);
        }
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

fn cargo(dir: &Path, args: &[&str]) -> std::process::Output {
    let run = |offline: bool| {
        let mut c = Command::new(env!("CARGO"));
        c.args(args).current_dir(dir).env("CARGO_TARGET_DIR", root().join("target/generated-clients")).env_remove("RUSTFLAGS");
        if offline {
            c.arg("--offline");
        }
        c.output().unwrap()
    };
    let o = run(true);
    if o.status.success() || !String::from_utf8_lossy(&o.stderr).contains("offline") {
        return o;
    }
    run(false)
}

fn ok(o: &std::process::Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

const PRELUDE_PROGRAM: &str = "#![allow(unused)]
use bank::prelude::*;
mod domain {
    pub struct Raw;
    pub struct Conn;
    pub struct Cancel;
    pub struct Node;
    pub struct Page;
    pub struct Change;
}
use domain::*;

fn types(db: &Db, a: Account, k: CustomerPath, r: Ref<Merchant>, d: Decimal) -> Result<()> {
    let own: (Raw, Conn, Cancel, Node, Page, Change);
    Ok(())
}

fn main() {}
";

fn examples_program(source: &str) -> String {
    let examples = doc_examples(source);
    assert!(examples.iter().any(|e| e.contains("::of(")) && examples.iter().any(|e| e.starts_with("db.search(")), "{examples:?}");
    let types: Vec<String> = source
        .lines()
        .filter_map(|l| l.strip_prefix("pub struct "))
        .map(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap().to_string())
        .collect();
    let args: Vec<String> = example_variables(&examples, &types)
        .into_iter()
        .map(|(v, t, is_ref)| if is_ref { format!("{v}: &Ref<{t}>") } else { format!("{v}: {t}Path") })
        .collect();
    let body: String = examples.iter().map(|e| format!("    let _ = {e};\n")).collect();
    format!("#![allow(unused)]\nuse bank::*;\n\nfn examples(db: &Db, {}) {{\n{body}}}\n\nfn main() {{}}\n", args.join(", "))
}

#[test]
fn typed_rust_code_of_the_bank_example() {
    let Some(sdk) = rust_sdk() else { return };
    let b = start("rust");
    let dir = b.dir.join("rust");
    let next = bank_next();
    generate(&bank(), None, &dir.join("bank"), &sdk, "bank");
    generate(&bank(), Some("teller"), &dir.join("bank-teller"), &sdk, "bank-teller");
    generate(&bank(), Some("kyc_agent"), &dir.join("bank-kyc"), &sdk, "bank-kyc");
    generate(&next, None, &dir.join("bank-next"), &sdk, "bank-next");
    generate(&bank_conflict(), None, &dir.join("bank-conflict"), &sdk, "bank-conflict");
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!(
            "[package]\nname = \"dsl-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\nbank = {{ path = \"../bank\" }}\nbank-teller = {{ path = \"../bank-teller\" }}\nbank-kyc = {{ path = \"../bank-kyc\" }}\nbank-next = {{ path = \"../bank-next\" }}\nbank-conflict = {{ path = \"../bank-conflict\" }}\noliviadb = {{ path = \"{}\" }}\n",
            sdk.display()
        ),
    )
    .unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    for f in ["bank", "mismatch", "evolve", "teller", "kyc", "bad_update", "bad_delete", "bad_key"] {
        std::fs::copy(src.join(format!("{f}.rs")), run.join(format!("src/bin/{f}.rs"))).unwrap();
    }
    std::fs::write(run.join("src/lib.rs"), "").unwrap();
    // OliviaDB/oliviadb#358: the examples in the generated doc comments compile.
    std::fs::write(run.join("src/bin/doc_examples.rs"), examples_program(&std::fs::read_to_string(dir.join("bank/src/lib.rs")).unwrap())).unwrap();
    ok(&cargo(&run, &["check", "--bin", "doc_examples"]), "cargo check of the doc examples");
    // #358: the prelude brings the models and `Db`, and none of the SDK's internal names, so an
    // application's own `Raw` or `Page` is not ambiguous beside it.
    std::fs::write(run.join("src/bin/prelude.rs"), PRELUDE_PROGRAM).unwrap();
    ok(&cargo(&run, &["check", "--bin", "prelude"]), "cargo check of bank::prelude");
    for bin in ["bank", "mismatch"] {
        ok(&cargo(&run, &["build", "--bin", bin]), &format!("cargo build {bin}"));
        let exe = root().join("target/generated-clients/debug").join(bin);
        let o = Command::new(&exe).env("OLIVIADB_URL", &b.url).env("OLIVIADB_NATIVE_ADDR", &b.native).env("OLIVIADB_KEY", "k-ops").output().unwrap();
        ok(&o, bin);
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // The next version's code on the server restarted with the next version.
    let eb = start_evolved("rust-evolved");
    ok(&cargo(&run, &["build", "--bin", "evolve"]), "cargo build evolve");
    let o = Command::new(root().join("target/generated-clients/debug/evolve"))
        .env("OLIVIADB_URL", &eb.url)
        .env("OLIVIADB_NATIVE_ADDR", &eb.native)
        .env("OLIVIADB_KEY", "k-ops")
        .output()
        .unwrap();
    ok(&o, "evolve");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
    // The profiles' programs, on a server of their own: teller first, then kyc_agent, which sees
    // what teller changed.
    let pb = start_profiles("rust-profiles");
    for (bin, k) in [("teller", "k-teller"), ("kyc", "k-kyc")] {
        ok(&cargo(&run, &["build", "--bin", bin]), &format!("cargo build {bin}"));
        let exe = root().join("target/generated-clients/debug").join(bin);
        let o = Command::new(&exe)
            .env("OLIVIADB_URL", &pb.url)
            .env("OLIVIADB_NATIVE_ADDR", &pb.native)
            .env("OLIVIADB_KEY", k)
            .env("OLIVIADB_BEFORE", &pb.before)
            .output()
            .unwrap();
        ok(&o, bin);
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // What the profile does not grant, and a key of the wrong type, do not compile.
    for (bin, why) in [("bad_update", "set_balance"), ("bad_delete", "CanDelete"), ("bad_key", "mismatched types")] {
        let o = cargo(&run, &["check", "--bin", bin]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(why), "{bin}.rs must not compile ({why}):\n{err}");
    }
}

#[test]
fn typed_rust_code_of_optional_fields() {
    let Some(sdk) = rust_sdk() else { return };
    let b = start_optional("rust-optional");
    let dir = b.dir.join("rust");
    generate(OPTIONAL, None, &dir.join("people"), &sdk, "people");
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!(
            "[package]\nname = \"dsl-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\npeople = {{ path = \"../people\" }}\noliviadb = {{ path = \"{}\" }}\n",
            sdk.display()
        ),
    )
    .unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    std::fs::copy(src.join("optional.rs"), run.join("src/bin/optional.rs")).unwrap();
    std::fs::write(run.join("src/lib.rs"), "").unwrap();
    ok(&cargo(&run, &["build", "--bin", "optional"]), "cargo build optional");
    let o = Command::new(root().join("target/generated-clients/debug/optional"))
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-opt")
        .output()
        .unwrap();
    ok(&o, "optional");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn generated_conditions_in_rust() {
    let Some(sdk) = rust_sdk() else { return };
    let b = start_cond("rust-cond");
    let dir = b.dir.join("rust");
    generate(COND, Some("cnd"), &dir.join("cond"), &sdk, "cond-app");
    generate_api(2, COND, Some("cnd"), &dir.join("cond-v2"), &sdk, "cond-v2-app");
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!(
            "[package]\nname = \"cond-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\ncond-app = {{ path = \"../cond\" }}\ncond-v2-app = {{ path = \"../cond-v2\" }}\noliviadb = {{ path = \"{}\" }}\n",
            sdk.display()
        ),
    )
    .unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/cond.rs"), run.join("src/bin/cond.rs")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/cond_v2.rs"), run.join("src/bin/cond_v2.rs")).unwrap();
    ok(&cargo(&run, &["build", "--bin", "cond", "--bin", "cond_v2"]), "cargo build cond");
    let o = Command::new(root().join("target/generated-clients/debug/cond_v2")).env("OLIVIADB_URL", &b.url).env("OLIVIADB_KEY", "k-cond").output().unwrap();
    ok(&o, "cond_v2");
    let o = Command::new(root().join("target/generated-clients/debug/cond"))
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-cond")
        .output()
        .unwrap();
    ok(&o, "cond");
}

/// OliviaDB/oliviadb#355: the unit of several profiles compiles, shares what the profiles read
/// alike, and keeps each profile's writes its own.
#[test]
fn typed_rust_unit_of_several_profiles() {
    let Some(sdk) = rust_sdk() else { return };
    let dir = dsl_server::scratch("rust-unit");
    let opts = oliviadb_schema::codegen::dsl::DslOptions {
        sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()),
        package: Some("bank-unit".into()),
        ..Default::default()
    };
    dsl_server::write_unit(oliviadb_schema::codegen::Lang::Rust, opts, &dir.join("unit"));
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        "[package]\nname = \"unit-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\nbank-unit = { path = \"../unit\" }\n",
    )
    .unwrap();
    std::fs::write(run.join("src/lib.rs"), "").unwrap();
    let head = "#![allow(unused)]\nuse bank_unit::{Customer, app, desk, report};\n\nfn name(c: &Customer) -> &str {\n    &c.name\n}\n\nfn main() {}\n\n\
fn run(a: app::Db, r: report::Db) -> app::Result<()> {\n";
    let program = |body: &str| format!("{head}{body}    Ok(())\n}}\n");
    std::fs::write(
        run.join("src/bin/good.rs"),
        program(
            "    let c: Customer = a.get(app::CustomerPath::key(\"1\")).send()?;\n    name(&c);\n    \
             name(&r.get(report::CustomerPath::key(\"1\")).send()?);\n    name(&a.get(desk::CustomerPath::key(\"1\")).send()?);\n    \
             a.update(app::CustomerPath::node(&c).unwrap(), app::CustomerPatch::new()).send()?;\n",
        ),
    )
    .unwrap();
    ok(&cargo(&run, &["check", "--bin", "good"]), "cargo check of the unit");
    for (bin, code, body) in [
        ("no_write", "error[E0277]", "    r.update(report::CustomerPath::key(\"1\"), app::CustomerPatch::new());\n"),
        ("other_patch", "error[E0308]", "    a.update(app::CustomerPath::key(\"1\"), desk::CustomerPatch::new());\n"),
    ] {
        std::fs::write(run.join(format!("src/bin/{bin}.rs")), program(body)).unwrap();
        let o = cargo(&run, &["check", "--bin", bin]);
        let out = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && out.contains(code), "{bin}: {out}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// OliviaDB/oliviadb#353: the generated listings against a server.
#[test]
fn typed_rust_listings_against_a_server() {
    let Some(sdk) = rust_sdk() else { return };
    let dir = dsl_server::scratch("rust-listing");
    let mut deps = format!("oliviadb = {{ path = \"{}\" }}\n", sdk.display());
    for profile in ["lister", "plain", "small"] {
        for (api, suffix) in [(1, ""), (2, "-v2")] {
            let name = format!("shop-{profile}{suffix}");
            let opts = oliviadb_schema::codegen::dsl::DslOptions { sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()), ..Default::default() };
            dsl_server::write_shop(oliviadb_schema::codegen::Lang::Rust, opts, profile, api, &dir.join(&name));
            deps.push_str(&format!("{name} = {{ path = \"../{name}\" }}\n"));
        }
    }
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!("[package]\nname = \"listing-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\n{deps}"),
    )
    .unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/listing.rs"), run.join("src/main.rs")).unwrap();
    ok(&cargo(&run, &["build"]), "cargo build of the listings");
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/bad_v2_total.rs"), run.join("src/bin/bad.rs")).unwrap();
    let o = cargo(&run, &["build", "--bin", "bad"]);
    let text = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && text.contains("E0308") && text.contains("Summed"), "{text}");
    std::fs::remove_file(run.join("src/bin/bad.rs")).unwrap();
    let server = dsl_server::start_listing("rust-listing");
    let writer = dsl_server::Transfers::start(&server);
    let o = Command::new(root().join("target/generated-clients/debug/listing-run"))
        .env("OLIVIADB_URL", &server.url)
        .env("OLIVIADB_NATIVE_ADDR", &server.native)
        .output()
        .unwrap();
    assert!(writer.stop() > 0);
    ok(&o, "listing-run");
    std::fs::remove_dir_all(&dir).unwrap();
}
