// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Typed models and queries in TypeScript (`spec/sdk-dsl.md`, `oliviadb_schema::codegen::dsl`)
//! against a live server: `spec/schema/examples/bank.olv` generated whole and for its `teller`
//! profile, on the TypeScript SDK's `@olivia-db/client/dsl` runtime, type-checked with
//! `tsc --strict`, and the programs in tests/dsl/*.ts run by Node against this crate's server
//! (HTTP and the native protocol) loaded with the data of tests/dsl_server. Their expected values
//! are worked out by hand from that data (the same as the Rust programs'). What a profile does
//! not grant, and a key of the wrong type, must not type-check (tests/dsl/bad_*.ts). Code
//! generated from the next version of the schema reads nodes the older one wrote, by field
//! number, on a server restarted with the next version (evolve.ts); code generated from a
//! conflicting version reads with SchemaMismatchError naming the field (mismatch.ts).
//!
//! The SDK is the package directory of `@olivia-db/client` with its `dist/` built
//! (`npm run build`): OLIVIADB_JS_SDK, or `$OLIVIADB_REPOS/oliviadb-js/oliviadb-client`; its
//! TypeScript compiler is `node_modules/.bin/tsc` of the SDK's workspace. Without them the test
//! says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use dsl_server::{bank, bank_conflict, bank_next, root, start, start_evolved, start_profiles};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn js_sdk() -> Option<(PathBuf, PathBuf)> {
    let d = match std::env::var("OLIVIADB_JS_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root().join("..")).join("oliviadb-js/oliviadb-client"),
    };
    let tsc = d.join("../node_modules/.bin/tsc");
    let node = Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if node && d.join("dist/dsl.js").is_file() && tsc.is_file() {
        return Some((d.canonicalize().unwrap(), tsc.canonicalize().unwrap()));
    }
    let why =
        format!("node, the TypeScript SDK with @olivia-db/client/dsl built (dist/dsl.js) and its tsc at {} (OLIVIADB_JS_SDK, OLIVIADB_REPOS)", d.display());
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the typed TypeScript code is NOT tested");
    None
}

fn generate(schema: &str, profile: Option<&str>, out: &Path, file: &str) {
    let sc = oliviadb_schema::load(schema).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), ..Default::default() };
    let files = oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Ts, &opts).unwrap();
    assert_eq!(files.len(), 1);
    std::fs::write(out.join(file), &files[0].1).unwrap();
}

fn ok(o: &Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn tsc(tsc: &Path, dir: &Path, files: &[&str]) -> Output {
    let list: Vec<String> = files.iter().map(|f| format!("{f:?}")).collect();
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(
            r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext",
 "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true,
 "skipLibCheck": true, "types": []}}, "files": [{}]}}"#,
            list.join(", ")
        ),
    )
    .unwrap();
    Command::new(tsc).args(["-p", "tsconfig.json"]).current_dir(dir).output().unwrap()
}

#[test]
fn typed_typescript_code_of_the_bank_example() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    let b = start("ts");
    let dir = b.dir.join("ts");
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&sdk, dir.join("node_modules/@olivia-db/client")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&sdk, dir.join("node_modules/@olivia-db/client")).unwrap();
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    generate(&bank(), None, &dir, "bank.ts");
    generate(&bank(), Some("teller"), &dir, "bank_teller.ts");
    generate(&bank(), Some("kyc_agent"), &dir, "bank_kyc_agent.ts");
    generate(&bank_next(), None, &dir, "bank_next.ts");
    generate(&bank_conflict(), None, &dir, "bank_conflict.ts");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    for f in ["bank", "mismatch", "evolve", "teller", "kyc", "bad_update", "bad_delete", "bad_tree", "bad_key"] {
        // Beside the generated modules, under names of their own.
        std::fs::copy(src.join(format!("{f}.ts")), dir.join(format!("prog_{f}.ts"))).unwrap();
    }
    // The generated modules and the programs type-check.
    ok(
        &tsc(
            &tsc_bin,
            &dir,
            &[
                "bank.ts",
                "bank_teller.ts",
                "bank_kyc_agent.ts",
                "bank_next.ts",
                "bank_conflict.ts",
                "prog_bank.ts",
                "prog_mismatch.ts",
                "prog_evolve.ts",
                "prog_teller.ts",
                "prog_kyc.ts",
            ],
        ),
        "tsc",
    );
    for prog in ["prog_bank.ts", "prog_mismatch.ts"] {
        let o = Command::new("node")
            .arg(prog)
            .current_dir(&dir)
            .env("OLIVIADB_URL", &b.url)
            .env("OLIVIADB_NATIVE_ADDR", &b.native)
            .env("OLIVIADB_KEY", "k-ops")
            .output()
            .unwrap();
        ok(&o, &format!("node {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // The next version's code on the server restarted with the next version.
    let eb = start_evolved("ts-evolved");
    let o = Command::new("node")
        .arg("prog_evolve.ts")
        .current_dir(&dir)
        .env("OLIVIADB_URL", &eb.url)
        .env("OLIVIADB_NATIVE_ADDR", &eb.native)
        .env("OLIVIADB_KEY", "k-ops")
        .output()
        .unwrap();
    ok(&o, "node prog_evolve.ts");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
    // The profiles' programs, on a server of their own: teller first, then kyc_agent.
    let pb = start_profiles("ts-profiles");
    for (prog, k) in [("prog_teller.ts", "k-teller"), ("prog_kyc.ts", "k-kyc")] {
        let o = Command::new("node")
            .arg(prog)
            .current_dir(&dir)
            .env("OLIVIADB_URL", &pb.url)
            .env("OLIVIADB_NATIVE_ADDR", &pb.native)
            .env("OLIVIADB_KEY", k)
            .env("OLIVIADB_BEFORE", &pb.before)
            .output()
            .unwrap();
        ok(&o, &format!("node {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // What the profile does not grant, and a key of the wrong type, do not type-check.
    for (prog, why) in [
        ("prog_bad_update.ts", "'balance' does not exist"),
        ("prog_bad_delete.ts", "[DELETE]"),
        ("prog_bad_tree.ts", "[TREE]"),
        ("prog_bad_key.ts", "'number' is not assignable to parameter of type 'string'"),
    ] {
        let o = tsc(&tsc_bin, &dir, &[prog]);
        let err = String::from_utf8_lossy(&o.stdout);
        assert!(!o.status.success() && err.contains(why), "{prog} must not type-check ({why}):\n{err}");
    }
}
