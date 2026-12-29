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

mod dsl_server;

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
    for f in ["v2_run", "bad_v2_masked", "bad_v2_hidden", "bad_v2_case", "bad_v2_date", "bad_v2_masked_write"] {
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
    // #357: into a draft and into a patch, one error each.
    let mut files = gen_[..3].to_vec();
    files.push("bad_v2_masked_write.ts");
    let o = tsc(&tsc_bin, &dir, &files);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(!o.status.success() && text.matches("error TS").count() == 2 && text.contains("Masked"), "{text}");
}

/// `spec/sdk-dsl.md` 3.7: the generated includes against a server.
#[test]
fn api2_typescript_include_against_a_server() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    let dir = dsl_server::scratch("ts-include");
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
    symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    for profile in ["lister", "plain"] {
        dsl_server::write_books(oliviadb_schema::codegen::Lang::Ts, Default::default(), profile, &dir);
    }
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/include.ts"), dir.join("include.ts")).unwrap();
    let o = tsc(&tsc_bin, &dir, &["include.ts"]);
    assert!(o.status.success(), "tsc:\n{}", String::from_utf8_lossy(&o.stdout));
    let server = dsl_server::start_include("ts-include");
    let o = Command::new("node").arg("include.ts").current_dir(&dir).env("OLIVIADB_URL", &server.url).output().unwrap();
    assert!(o.status.success(), "node include.ts:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `spec/sdk-dsl.md` 3.8: the generated watches against a server.
#[test]
fn api2_typescript_watch_against_a_server() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    let dir = dsl_server::scratch("ts-watch");
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
    symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    dsl_server::write_books(oliviadb_schema::codegen::Lang::Ts, Default::default(), "lister", &dir);
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/watch.ts"), dir.join("watch.ts")).unwrap();
    let o = tsc(&tsc_bin, &dir, &["watch.ts"]);
    assert!(o.status.success(), "tsc:\n{}", String::from_utf8_lossy(&o.stdout));
    let server = dsl_server::start_include("ts-watch");
    let o = Command::new("node").arg("watch.ts").current_dir(&dir).env("OLIVIADB_URL", &server.url).output().unwrap();
    assert!(o.status.success(), "node watch.ts:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `spec/sdk-dsl.md` 3: reads, a check, a bound key and the rerun inside a transaction.
#[test]
fn api2_typescript_transactions_that_read_against_a_server() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    let dir = dsl_server::scratch("ts-posting2");
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
    symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    let sc = oliviadb_schema::load(&dsl_server::posting_schema()).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: Some("poster".into()), api: 2, ..Default::default() };
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Ts, &opts).unwrap() {
        std::fs::write(dir.join(rel), text).unwrap();
    }
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/posting_v2.ts"), dir.join("posting_v2.ts")).unwrap();
    let o = tsc(&tsc_bin, &dir, &["posting_v2.ts"]);
    assert!(o.status.success(), "tsc:\n{}", String::from_utf8_lossy(&o.stdout));
    let server = dsl_server::start_java_posting("ts-posting2");
    let o = Command::new("node")
        .arg("posting_v2.ts")
        .current_dir(&dir)
        .env("OLIVIADB_URL", &server.url)
        .env("OLIVIADB_NATIVE_ADDR", &server.native)
        .output()
        .unwrap();
    assert!(o.status.success(), "node posting_v2.ts:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// OliviaDB/oliviadb#1140: generated TypeScript API 2 code must compile and run as CommonJS
/// (both `module: "commonjs"` and `module: "nodenext"` in a package without `"type": "module"`,
/// as NestJS uses), against the client's CommonJS build (`dist/cjs/v2.js`), as well as ESM.
#[test]
fn api2_typescript_compiles_and_runs_as_commonjs() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    assert!(sdk.join("dist/cjs/v2.js").is_file(), "CommonJS build dist/cjs/v2.js missing in {}", sdk.display());
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    let v2_run_src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/v2_run.ts")).unwrap();
    let cjs_assert = "assert.equal(typeof require, \"function\", \"expected CommonJS execution\");\n";

    // Mode 1: `module: "commonjs"` with `moduleResolution: "node10"` (no `"type": "module"`).
    // Mode 2: `module: "nodenext"` with `moduleResolution: "nodenext"` in a package without `"type": "module"`.
    for (mode, tsconfig_extra, strip_ts_ext) in [
        ("commonjs", r#""module": "commonjs", "moduleResolution": "node10", "ignoreDeprecations": "6.0", "esModuleInterop": true"#, true),
        ("nodenext-cjs", r#""module": "nodenext", "moduleResolution": "nodenext", "rewriteRelativeImportExtensions": true"#, false),
    ] {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("codegen-ts-v2-{mode}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
        symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
        symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
        std::fs::write(dir.join("package.json"), "{\"private\": true}\n").unwrap();

        for (profile, name) in [(None, "bank_admin_v2.ts"), (Some("teller"), "bank_teller_v2.ts"), (Some("kyc_agent"), "bank_kyc_agent_v2.ts")] {
            let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), admin: profile.is_none(), api: 2, ..Default::default() };
            let files = oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Ts, &opts).unwrap();
            std::fs::write(dir.join(name), &files[0].1).unwrap();
        }
        let runner = if strip_ts_ext { format!("{}{cjs_assert}", v2_run_src.replace("_v2.ts\"", "_v2\"")) } else { format!("{v2_run_src}{cjs_assert}") };
        std::fs::write(dir.join("v2_run.ts"), runner).unwrap();
        std::fs::write(
            dir.join("tsconfig.json"),
            format!(
                r#"{{"compilerOptions": {{"strict": true, "target": "es2022", {tsconfig_extra}, "outDir": "dist", "lib": ["es2022", "dom"], "skipLibCheck": true, "types": ["node"], "typeRoots": ["{}"]}}, "files": ["bank_admin_v2.ts", "bank_teller_v2.ts", "bank_kyc_agent_v2.ts", "v2_run.ts"]}}"#,
                dir.join("node_modules/@types").display(),
            ),
        )
        .unwrap();
        let o = Command::new(&tsc_bin).args(["-p", "tsconfig.json"]).current_dir(&dir).output().unwrap();
        assert!(o.status.success(), "{mode} tsc:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let emitted = std::fs::read_to_string(dir.join("dist/bank_admin_v2.js")).unwrap();
        assert!(emitted.contains("require(\"@olivia-db/client/v2\")"), "{mode}: expected CommonJS require in:\n{emitted}");
        let o = Command::new("node").arg("dist/v2_run.js").current_dir(&dir).output().unwrap();
        assert!(o.status.success(), "{mode} node dist/v2_run.js:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// OliviaDB/oliviadb#1140: generated TypeScript API 2 code loaded against an older or incompatible
/// `@olivia-db/client` fails with one clear error naming both versions and what command to run,
/// without touching `package.json` on disk (reporting `"0.7.0 or older"` when `VERSION` is absent),
/// in both ESM and CommonJS.
#[test]
fn api2_typescript_runtime_mismatch_says_both_versions_and_what_to_run() {
    if !Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
        assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and node is not available");
        eprintln!("not found: node: API 2 TypeScript runtime mismatch is NOT tested");
        return;
    }
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { admin: true, api: 2, ..Default::default() };
    let files = oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Ts, &opts).unwrap();
    let gen_ver = env!("CARGO_PKG_VERSION");

    let all_exports_esm = "export const Change = {}, Decimal = {}, Find = {}, GroupField = {}, Include = {}, Instant = {}, Listing = {}, Masked = {}, OrderField = {}, PlainDate = {}, Ref = {}, SumField = {}, W = {}, condValue = () => {}, field = () => {}, keyBound = () => {}, nodePath = () => {}, refuseClear = () => {}, required = () => {}, valueBound = () => {}, watching = () => {};\n";
    let all_exports_cjs = "module.exports = { Change: {}, Decimal: {}, Find: {}, GroupField: {}, Include: {}, Instant: {}, Listing: {}, Masked: {}, OrderField: {}, PlainDate: {}, Ref: {}, SumField: {}, W: {}, condValue: () => {}, field: () => {}, keyBound: () => {}, nodePath: () => {}, refuseClear: () => {}, required: () => {}, valueBound: () => {}, watching: () => {} };\n";

    // Notice `package.json` carries a decoy version `"9.9.9"`: generated code must read `VERSION`
    // from the module (or report `"0.7.0 or older"` when absent), never `package.json` from disk.
    for (case, v2_esm, v2_cjs, want_ver, want_why) in [
        (
            "missing-exports-no-version",
            "export const Decimal = {}; export const W = {};\n".to_string(),
            "module.exports = { Decimal: {}, W: {} };\n".to_string(),
            "0.7.0 or older",
            "missing Change",
        ),
        (
            "missing-exports-with-version",
            "export const VERSION = \"0.7.1\"; export const Decimal = {}; export const W = {};\n".to_string(),
            "module.exports = { VERSION: \"0.7.1\", Decimal: {}, W: {} };\n".to_string(),
            "0.7.1",
            "missing Change",
        ),
        (
            "abi-mismatch",
            format!("export const VERSION = \"0.8.0\"; export const RUNTIME_ABI = 3;\n{all_exports_esm}"),
            format!("{all_exports_cjs}module.exports.VERSION = \"0.8.0\"; module.exports.RUNTIME_ABI = 3;\n"),
            "0.8.0",
            "runtime interface 3, expected 2",
        ),
    ] {
        // ESM check
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("codegen-ts-v2-mismatch-{case}-esm"));
        let _ = std::fs::remove_dir_all(&dir);
        let pkg_dir = dir.join("node_modules/@olivia-db/client");
        std::fs::create_dir_all(pkg_dir.join("dist")).unwrap();
        std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
        std::fs::write(
            pkg_dir.join("package.json"),
            "{\"name\": \"@olivia-db/client\", \"version\": \"9.9.9\", \"type\": \"module\", \"exports\": {\"./v2\": \"./dist/v2.js\"}}\n",
        )
        .unwrap();
        std::fs::write(pkg_dir.join("dist/v2.js"), &v2_esm).unwrap();
        std::fs::write(dir.join("bank_admin_v2.ts"), &files[0].1).unwrap();
        std::fs::write(dir.join("load.ts"), "import \"./bank_admin_v2.ts\";\n").unwrap();

        let o = Command::new("node").arg("load.ts").current_dir(&dir).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!o.status.success(), "{case} (esm) should have failed:\n{text}");
        assert!(!text.contains("SyntaxError"), "{case} (esm) failed with raw SyntaxError:\n{text}");
        assert!(!text.contains("9.9.9"), "{case} (esm) must not read package.json from disk:\n{text}");
        for want in [
            format!("code generated by oliviadb {gen_ver}"),
            format!("@olivia-db/client {want_ver}"),
            want_why.to_string(),
            format!("npm install @olivia-db/client@{gen_ver}"),
            "oliviadb codegen --lang ts --api 2".to_string(),
        ] {
            assert!(text.contains(&want), "{case} (esm): expected `{want}` in:\n{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);

        // CommonJS check (when `tsc` is available via `js_sdk`): compile generated code with
        // `module: "commonjs"` against the real SDK, then run the compiled `.js` against the stub
        // CommonJS package (simulating compiled output loaded against an older/mismatched client).
        if let Some((sdk, tsc_bin)) = js_sdk() {
            let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("codegen-ts-v2-mismatch-{case}-cjs"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
            let client_link = dir.join("node_modules/@olivia-db/client");
            symlink_dir(&sdk, &client_link);
            symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
            std::fs::write(dir.join("package.json"), "{\"private\": true}\n").unwrap();
            std::fs::write(dir.join("bank_admin_v2.ts"), &files[0].1).unwrap();
            std::fs::write(
                dir.join("tsconfig.json"),
                format!(
                    r#"{{"compilerOptions": {{"strict": true, "target": "es2022", "module": "commonjs", "moduleResolution": "node10", "ignoreDeprecations": "6.0", "esModuleInterop": true, "outDir": "dist", "lib": ["es2022", "dom"], "skipLibCheck": true, "types": ["node"], "typeRoots": ["{}"]}}, "files": ["bank_admin_v2.ts"]}}"#,
                    dir.join("node_modules/@types").display(),
                ),
            )
            .unwrap();
            let o = Command::new(&tsc_bin).args(["-p", "tsconfig.json"]).current_dir(&dir).output().unwrap();
            assert!(o.status.success(), "{case} (cjs) tsc:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            // Swap the installed client to the stub CommonJS package.
            std::fs::remove_file(&client_link).unwrap();
            std::fs::create_dir_all(client_link.join("dist/cjs")).unwrap();
            std::fs::write(
                client_link.join("package.json"),
                "{\"name\": \"@olivia-db/client\", \"version\": \"9.9.9\", \"exports\": {\"./v2\": {\"require\": \"./dist/cjs/v2.js\"}}}\n",
            )
            .unwrap();
            std::fs::write(client_link.join("dist/cjs/v2.js"), &v2_cjs).unwrap();
            let o = Command::new("node").args(["-e", "require('./dist/bank_admin_v2.js')"]).current_dir(&dir).output().unwrap();
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            assert!(!o.status.success(), "{case} (cjs) should have failed:\n{text}");
            assert!(!text.contains("9.9.9"), "{case} (cjs) must not read package.json from disk:\n{text}");
            for want in [
                format!("code generated by oliviadb {gen_ver}"),
                format!("@olivia-db/client {want_ver}"),
                want_why.to_string(),
                format!("npm install @olivia-db/client@{gen_ver}"),
                "oliviadb codegen --lang ts --api 2".to_string(),
            ] {
                assert!(text.contains(&want), "{case} (cjs): expected `{want}` in:\n{text}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
