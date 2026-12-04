// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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

use dsl_server::{bank, bank_conflict, bank_next, root, start, start_evolved, start_profiles};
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
    let sc = oliviadb_schema::load(schema).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions {
        profile: profile.map(String::from),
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
