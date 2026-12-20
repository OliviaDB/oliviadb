// SPDX-License-Identifier: Apache-2.0
//! API 2 typed TypeScript code (`codegen --api 2 --lang ts`, design `sdk-0.6`) of
//! `spec/schema/examples/bank.olv` for the whole schema and two profiles type-checks with
//! `tsc --strict` against the TypeScript SDK's `@olivia-db/client/v2`, and a program (tests/dsl/v2_run.ts)
//! decodes answers written by hand (the network API's node form, `spec/api.md`) and encodes a draft
//! and a patch. What a profile hides, a masked value used as plain text, the field of another case of a
//! variant and a raw date constructor must not type-check (tests/dsl/bad_v2_*.ts).
//!
//! The SDK is the package directory of `@olivia-db/client` with `dist/` built: OLIVIADB_JS_SDK, or
//! `$OLIVIADB_REPOS/oliviadb-js/oliviadb-client`. Without it the test says so and is skipped, unless
//! OLIVIADB_REQUIRE_CLIENTS=1.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A directory symlink (Windows: `symlink_dir`, which needs developer mode or the privilege the CI runner has).
fn symlink_dir(src: &Path, dst: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(src, dst).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(src, dst).unwrap();
}

fn js_sdk() -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let d = match std::env::var("OLIVIADB_JS_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root.join("..")).join("oliviadb-js/oliviadb-client"),
    };
    let tsc = d.join("../node_modules/.bin/tsc");
    let node = Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if node && d.join("dist/v2.js").is_file() && tsc.is_file() {
        return Some((d.canonicalize().unwrap(), tsc.canonicalize().unwrap()));
    }
    let why = format!("node, the TypeScript SDK with @olivia-db/client/v2 built (dist/v2.js) and its tsc at {}", d.display());
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the API 2 TypeScript code is NOT tested");
    None
}

fn tsc(tsc: &Path, dir: &Path, files: &[&str]) -> Output {
    let list: Vec<String> = files.iter().map(|f| format!("{f:?}")).collect();
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(
            r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext",
 "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true,
 "exactOptionalPropertyTypes": true, "skipLibCheck": true, "types": ["node"], "typeRoots": ["{}"]}}, "files": [{}]}}"#,
            dir.join("node_modules/@types").display(),
            list.join(", ")
        ),
    )
    .unwrap();
    Command::new(tsc).args(["-p", "tsconfig.json"]).current_dir(dir).output().unwrap()
}

#[test]
fn api2_typescript_types_check_and_round_trip() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen-ts-v2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
    symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    for (profile, name) in [(None, "bank_admin_v2.ts"), (Some("teller"), "bank_teller_v2.ts"), (Some("kyc_agent"), "bank_kyc_agent_v2.ts")] {
        let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), admin: profile.is_none(), api: 2, ..Default::default() };
        let files = oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Ts, &opts).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].0.ends_with("_v2.ts"), "{}", files[0].0);
        std::fs::write(dir.join(name), &files[0].1).unwrap();
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    for f in ["v2_run", "bad_v2_masked", "bad_v2_hidden", "bad_v2_case", "bad_v2_date"] {
        std::fs::copy(src.join(format!("{f}.ts")), dir.join(format!("{f}.ts"))).unwrap();
    }
    let gen_ = ["bank_admin_v2.ts", "bank_teller_v2.ts", "bank_kyc_agent_v2.ts", "v2_run.ts"];
    let o = tsc(&tsc_bin, &dir, &gen_);
    assert!(o.status.success(), "tsc:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let o = Command::new("node").arg("v2_run.ts").current_dir(&dir).output().unwrap();
    assert!(o.status.success(), "node v2_run.ts:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    for (prog, why) in [
        ("bad_v2_masked.ts", "'Masked' is not assignable to type 'string'"),
        ("bad_v2_hidden.ts", "'taxId' does not exist"),
        ("bad_v2_case.ts", "'regNo' does not exist"),
        ("bad_v2_date.ts", "This expression is not constructable"),
    ] {
        let mut files = gen_[..3].to_vec();
        files.push(prog);
        let o = tsc(&tsc_bin, &dir, &files);
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!o.status.success() && text.contains(why), "{prog} must fail with `{why}`:\n{text}");
    }
}
