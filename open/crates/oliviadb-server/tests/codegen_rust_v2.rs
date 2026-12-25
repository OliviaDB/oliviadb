// SPDX-License-Identifier: Apache-2.0
//! API 2 typed Rust code (`codegen --api 2`, design `sdk-0.6`) of `spec/schema/examples/bank.olv`
//! for the whole schema and two profiles builds against the Rust SDK's `oliviadb::v2`, and a
//! program decodes an answer by hand-written JSON (the network API's node form, `spec/api.md`)
//! into the read types and encodes a draft and a patch: masked text is `Masked`, a hidden field
//! is not a member, clearing a required field is refused before any send.
//!
//! The SDK is found by OLIVIADB_RUST_SDK or `$OLIVIADB_REPOS/oliviadb-rust/oliviadb`; without it
//! the test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use std::path::{Path, PathBuf};
use std::process::Command;

fn rust_sdk() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let d = match std::env::var("OLIVIADB_RUST_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root.join("..")).join("oliviadb-rust/oliviadb"),
    };
    if d.join("src/v2/wire.rs").is_file() {
        return Some(d.canonicalize().unwrap());
    }
    assert!(
        std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"),
        "OLIVIADB_REQUIRE_CLIENTS=1 and the Rust SDK with oliviadb::v2::wire is not at {}",
        d.display()
    );
    eprintln!("the Rust SDK with oliviadb::v2::wire is not at {}: the API 2 Rust code is NOT tested", d.display());
    None
}

fn generate(profile: Option<&str>, out: &Path, sdk: &Path, name: &str) {
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions {
        profile: profile.map(String::from),
        admin: profile.is_none(),
        api: 2,
        sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()),
        ..Default::default()
    };
    for (rel, mut text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Rust, &opts).unwrap() {
        if rel == "Cargo.toml" {
            text = text.replacen(&text.lines().nth(1).unwrap().to_string(), &format!("name = \"{name}\""), 1);
        }
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

#[test]
fn api2_rust_types_build_and_round_trip() {
    let Some(sdk) = rust_sdk() else { return };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen-rust-v2");
    let _ = std::fs::remove_dir_all(&dir);
    generate(None, &dir.join("bank-admin"), &sdk, "bank-admin");
    generate(Some("teller"), &dir.join("bank-teller"), &sdk, "bank-teller");
    generate(Some("kyc_agent"), &dir.join("bank-kyc"), &sdk, "bank-kyc");
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        "[package]\nname = \"v2-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\nbank-admin = { path = \"../bank-admin\" }\nbank-teller = { path = \"../bank-teller\" }\nbank-kyc = { path = \"../bank-kyc\" }\nserde_json = \"1\"\n",
    )
    .unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/v2_run.rs"), run.join("src/main.rs")).unwrap();
    let o = Command::new(env!("CARGO"))
        .args(["run", "--quiet"])
        .current_dir(&run)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env_remove("RUSTFLAGS")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // #357: a masked value goes into neither a draft nor a patch.
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/bad_v2_masked_write.rs"), run.join("src/bin/bad.rs")).unwrap();
    let o = Command::new(env!("CARGO"))
        .args(["check", "--quiet", "--bin", "bad"])
        .current_dir(&run)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env_remove("RUSTFLAGS")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && text.matches("error[E0308]").count() == 2 && text.contains("Masked"), "{text}");
}

/// `spec/sdk-dsl.md` 3.7: the generated includes against a server.
#[test]
fn api2_rust_include_against_a_server() {
    let Some(sdk) = rust_sdk() else { return };
    let dir = dsl_server::scratch("rust-include");
    let mut deps = format!("oliviadb = {{ path = \"{}\" }}\n", sdk.display());
    for profile in ["lister", "plain"] {
        let name = format!("books-{profile}-v2");
        let opts = oliviadb_schema::codegen::dsl::DslOptions { sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()), ..Default::default() };
        dsl_server::write_books(oliviadb_schema::codegen::Lang::Rust, opts, profile, &dir.join(&name));
        deps.push_str(&format!("{name} = {{ path = \"../{name}\" }}\n"));
    }
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!("[package]\nname = \"include-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\n{deps}"),
    )
    .unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/include.rs"), run.join("src/main.rs")).unwrap();
    let target = dir.join("target");
    let o = Command::new(env!("CARGO")).args(["build", "--quiet"]).current_dir(&run).env("CARGO_TARGET_DIR", &target).env_remove("RUSTFLAGS").output().unwrap();
    assert!(o.status.success(), "cargo build of the include program:\n{}", String::from_utf8_lossy(&o.stderr));
    let server = dsl_server::start_include("rust-include");
    let o = Command::new(target.join("debug/include-run")).env("OLIVIADB_URL", &server.url).output().unwrap();
    assert!(o.status.success(), "include-run:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `spec/sdk-dsl.md` 3.8: the generated watches against a server.
#[test]
fn api2_rust_watch_against_a_server() {
    let Some(sdk) = rust_sdk() else { return };
    let dir = dsl_server::scratch("rust-watch");
    let mut deps = format!("oliviadb = {{ path = \"{}\" }}\n", sdk.display());
    let name = "books-lister-v2".to_string();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()), ..Default::default() };
    dsl_server::write_books(oliviadb_schema::codegen::Lang::Rust, opts, "lister", &dir.join(&name));
    deps.push_str(&format!("{name} = {{ path = \"../{name}\" }}\n"));
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!("[package]\nname = \"watch-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\n{deps}"),
    )
    .unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/watch.rs"), run.join("src/main.rs")).unwrap();
    let target = dir.join("target");
    let o = Command::new(env!("CARGO")).args(["build", "--quiet"]).current_dir(&run).env("CARGO_TARGET_DIR", &target).env_remove("RUSTFLAGS").output().unwrap();
    assert!(o.status.success(), "cargo build of the watch program:\n{}", String::from_utf8_lossy(&o.stderr));
    let server = dsl_server::start_include("rust-watch");
    let o = Command::new(target.join("debug/watch-run")).env("OLIVIADB_URL", &server.url).output().unwrap();
    assert!(o.status.success(), "watch-run:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `spec/sdk-dsl.md` 3: reads, a check, a bound key and the rerun inside a transaction.
#[test]
fn api2_rust_transactions_that_read_against_a_server() {
    let Some(sdk) = rust_sdk() else { return };
    let dir = dsl_server::scratch("rust-posting2");
    let sc = oliviadb_schema::load(&dsl_server::posting_schema()).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions {
        profile: Some("poster".into()),
        api: 2,
        sdk: oliviadb_schema::codegen::Sdk::Path(sdk.display().to_string()),
        ..Default::default()
    };
    for (rel, mut text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Rust, &opts).unwrap() {
        if rel == "Cargo.toml" {
            text = text.replacen(&text.lines().nth(1).unwrap().to_string(), "name = \"bank-poster\"", 1);
        }
        let p = dir.join("bank-poster").join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!("[package]\nname = \"posting-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\noliviadb = {{ path = \"{}\" }}\nbank-poster = {{ path = \"../bank-poster\" }}\n", sdk.display()),
    )
    .unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/posting_v2.rs"), run.join("src/main.rs")).unwrap();
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen-rust-posting2");
    let o = Command::new(env!("CARGO")).args(["build", "--quiet"]).current_dir(&run).env("CARGO_TARGET_DIR", &target).env_remove("RUSTFLAGS").output().unwrap();
    assert!(o.status.success(), "cargo build of the posting program:\n{}", String::from_utf8_lossy(&o.stderr));
    let server = dsl_server::start_java_posting("rust-posting2");
    let o = Command::new(target.join("debug/posting-run")).env("OLIVIADB_URL", &server.url).env("OLIVIADB_NATIVE_ADDR", &server.native).output().unwrap();
    assert!(o.status.success(), "posting-run:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}
