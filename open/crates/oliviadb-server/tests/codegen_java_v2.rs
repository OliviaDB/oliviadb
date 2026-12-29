// SPDX-License-Identifier: Apache-2.0
//! API 2 typed Java code (`codegen --api 2 --lang java`, design `sdk-0.6`) of
//! `spec/schema/examples/bank.olv` for the whole schema and two profiles compiles with javac against
//! the Java SDK's `com.oliviadb.client.v2`, and a program (tests/dsl/V2Run.java) decodes answers
//! written by hand (the network API's node form, `spec/api.md`) and encodes a draft and a patch.
//! What a profile hides, a masked value used as plain text and the field of another case of a
//! variant must not compile (tests/dsl/BadV2*.java).
//!
//! The SDK is the module directory of `oliviadb-client` with its classes compiled: OLIVIADB_JAVA_SDK,
//! or `$OLIVIADB_REPOS/oliviadb-java/oliviadb-client`; the classpath is given whole (with the SDK's
//! classes) as OLIVIADB_JAVA_CLASSPATH, or comes from `mvn dependency:build-classpath`. Without them
//! the test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn java_tool(name: &str) -> PathBuf {
    match std::env::var("JAVA_HOME") {
        Ok(h) if !h.is_empty() => Path::new(&h).join("bin").join(name),
        _ => PathBuf::from(name),
    }
}

fn skip(why: &str) -> Option<String> {
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the API 2 Java code is NOT tested");
    None
}

/// The classpath of the SDK and its dependencies.
fn java_classpath(scratch: &Path) -> Option<String> {
    if !Command::new(java_tool("javac")).arg("-version").output().is_ok_and(|o| o.status.success()) {
        return skip("javac (JAVA_HOME or PATH)");
    }
    if let Ok(cp) = std::env::var("OLIVIADB_JAVA_CLASSPATH")
        && !cp.is_empty()
    {
        return Some(cp);
    }
    let d = match std::env::var("OLIVIADB_JAVA_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../.."))
            .join("oliviadb-java/oliviadb-client"),
    };
    let classes = d.join("target/classes");
    if !classes.join("com/oliviadb/client/dsl/Db.class").is_file() {
        return skip(&format!("the Java SDK with com.oliviadb.client.dsl compiled at {} (OLIVIADB_JAVA_SDK, OLIVIADB_REPOS)", classes.display()));
    }
    let out = scratch.join("classpath.txt");
    let run = |offline: bool| {
        let mut c = Command::new("mvn");
        c.args(["-q", "dependency:build-classpath", "-Dmdep.includeScope=runtime"]).arg(format!("-Dmdep.outputFile={}", out.display())).current_dir(&d);
        if offline {
            c.arg("-o");
        }
        c.output().is_ok_and(|o| o.status.success())
    };
    if !run(true) && !run(false) {
        return skip(&format!("mvn dependency:build-classpath in {}", d.display()));
    }
    let deps = std::fs::read_to_string(&out).unwrap();
    Some(format!("{}:{}", classes.canonicalize().unwrap().display(), deps.trim()))
}

fn java_files(d: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            java_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "java") {
            out.push(p);
        }
    }
}

fn javac(cp: &str, out: &Path, files: &[PathBuf]) -> Output {
    std::fs::create_dir_all(out).unwrap();
    Command::new(java_tool("javac")).args(["--release", "17", "-Xlint:none", "-d"]).arg(out).arg("-cp").arg(cp).args(files).output().unwrap()
}

#[test]
fn api2_java_types_compile_and_round_trip() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen-java-v2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    if !sdk_cp.split(':').any(|p| Path::new(p).join("com/oliviadb/client/v2/Version.class").is_file()) {
        assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and the SDK has no com.oliviadb.client.v2");
        eprintln!("the Java SDK has no com.oliviadb.client.v2: the API 2 Java code is NOT tested");
        return;
    }
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    let gen_dir = dir.join("gen");
    for (profile, package) in [(None, "v2gen.admin"), (Some("teller"), "v2gen.teller"), (Some("kyc_agent"), "v2gen.kyc")] {
        let opts = oliviadb_schema::codegen::dsl::DslOptions {
            profile: profile.map(String::from),
            admin: profile.is_none(),
            api: 2,
            package: Some(package.into()),
            ..Default::default()
        };
        for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Java, &opts).unwrap() {
            let p = gen_dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
        }
    }
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    assert_eq!(gen_files.len(), 3);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    let classes = dir.join("classes");
    let o = javac(&sdk_cp, &classes, &gen_files);
    assert!(o.status.success(), "javac of the generated code:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let cp = format!("{}:{}", classes.display(), sdk_cp);
    let o = javac(&cp, &classes, &[src.join("V2Run.java")]);
    assert!(o.status.success(), "javac of V2Run:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let o = Command::new(java_tool("java")).arg("-cp").arg(&cp).arg("V2Run").output().unwrap();
    assert!(o.status.success(), "java V2Run:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    for (prog, why) in [("BadV2Masked", "incompatible types"), ("BadV2Hidden", "cannot find symbol"), ("BadV2Case", "cannot find symbol")] {
        let o = javac(&cp, &dir.join("bad"), &[src.join(format!("{prog}.java"))]);
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!o.status.success() && text.contains(why), "{prog} must fail with `{why}`:\n{text}");
    }
    // #357: into a draft and into a patch, one error each.
    let o = javac(&cp, &dir.join("bad"), &[src.join("BadV2MaskedWrite.java")]);
    let text = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && text.matches("error:").count() == 2 && text.contains("Masked"), "{text}");
}

/// `spec/sdk-dsl.md` 3.7: the generated includes against a server.
#[test]
fn api2_java_include_against_a_server() {
    let dir = dsl_server::scratch("java-include");
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    for profile in ["lister", "plain"] {
        dsl_server::write_books(oliviadb_schema::codegen::Lang::Java, Default::default(), profile, &gen_dir);
    }
    let mut files = vec![];
    java_files(&gen_dir, &mut files);
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/Include.java"));
    let classes = dir.join("classes");
    let o = javac(&sdk_cp, &classes, &files);
    assert!(o.status.success(), "javac of the includes:\n{}", String::from_utf8_lossy(&o.stderr));
    let server = dsl_server::start_include("java-include");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(format!("{}:{sdk_cp}", classes.display()))
        .arg("Include")
        .env("OLIVIADB_URL", &server.url)
        .output()
        .unwrap();
    assert!(o.status.success(), "java Include:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `spec/sdk-dsl.md` 3.8: the generated watches against a server.
#[test]
fn api2_java_watch_against_a_server() {
    let dir = dsl_server::scratch("java-watch");
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    dsl_server::write_books(oliviadb_schema::codegen::Lang::Java, Default::default(), "lister", &gen_dir);
    let mut files = vec![];
    java_files(&gen_dir, &mut files);
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/Watch.java"));
    let classes = dir.join("classes");
    let o = javac(&sdk_cp, &classes, &files);
    assert!(o.status.success(), "javac of the watches:\n{}", String::from_utf8_lossy(&o.stderr));
    let server = dsl_server::start_include("java-watch");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(format!("{}:{sdk_cp}", classes.display()))
        .arg("Watch")
        .env("OLIVIADB_URL", &server.url)
        .output()
        .unwrap();
    assert!(o.status.success(), "java Watch:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `spec/sdk-dsl.md` 3: reads, a check, a bound key and the rerun inside a transaction.
#[test]
fn api2_java_transactions_that_read_against_a_server() {
    let dir = dsl_server::scratch("java-posting2");
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    let sc = oliviadb_schema::load(&dsl_server::posting_schema()).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: Some("poster".into()), api: 2, ..Default::default() };
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Java, &opts).unwrap() {
        let p = gen_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let mut files = vec![];
    java_files(&gen_dir, &mut files);
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/PostingV2.java"));
    let classes = dir.join("classes");
    let o = javac(&sdk_cp, &classes, &files);
    assert!(o.status.success(), "javac of the posting program:\n{}", String::from_utf8_lossy(&o.stderr));
    let server = dsl_server::start_java_posting("java-posting2");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(format!("{}:{sdk_cp}", classes.display()))
        .arg("PostingV2")
        .env("OLIVIADB_URL", &server.url)
        .env("OLIVIADB_NATIVE_ADDR", &server.native)
        .output()
        .unwrap();
    assert!(o.status.success(), "java PostingV2:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// OliviaDB/oliviadb#1140: generated Java API 2 code loaded against a mismatched `oliviadb-client`
/// (wrong `ModelType.RUNTIME_ABI`, missing `ModelType.requireRuntime`, or missing v2 runtime
/// classes) fails with one clear `IllegalStateException` naming both versions and what to run,
/// even when a nested record like `CustomerKey` is initialized first.
#[test]
fn api2_java_runtime_mismatch_says_both_versions_and_what_to_run() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen-java-v2-mismatch");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    if !sdk_cp.split(':').any(|p| Path::new(p).join("com/oliviadb/client/v2/Version.class").is_file()) {
        assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and the SDK has no com.oliviadb.client.v2");
        eprintln!("the Java SDK has no com.oliviadb.client.v2: the API 2 Java mismatch test is NOT run");
        return;
    }
    let sc = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    let gen_dir = dir.join("gen");
    let opts = oliviadb_schema::codegen::dsl::DslOptions { admin: true, api: 2, package: Some("v2gen.admin".into()), ..Default::default() };
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Java, &opts).unwrap() {
        let p = gen_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    let gen_classes = dir.join("gen-classes");
    let o = javac(&sdk_cp, &gen_classes, &gen_files);
    assert!(o.status.success(), "javac of generated v2:\n{}", String::from_utf8_lossy(&o.stderr));

    // Bytecode must not call `Class.forName` (GraalVM native image would reject unregistered
    // reflection lookups) and must verify required client classes via class literals +
    // `NoClassDefFoundError` handlers.
    let javap = Command::new(java_tool("javap")).args(["-c", "-p", "-cp"]).arg(&gen_classes).arg("v2gen.admin.BankAdminV2").output().unwrap();
    assert!(javap.status.success(), "javap failed:\n{}", String::from_utf8_lossy(&javap.stderr));
    let bytecode = String::from_utf8_lossy(&javap.stdout);
    assert!(!bytecode.contains("Class.forName"), "compiled BankAdminV2 must not call Class.forName:\n{bytecode}");
    assert!(bytecode.contains("java/lang/NoClassDefFoundError"), "compiled BankAdminV2 must catch NoClassDefFoundError:\n{bytecode}");

    let driver_src = dir.join("CheckMismatch.java");
    std::fs::write(
        &driver_src,
        r#"import v2gen.admin.BankAdminV2;
public class CheckMismatch {
    public static void main(String[] args) {
        try {
            if ("nested".equals(args[0])) {
                new BankAdminV2.CustomerKey("C1");
            } else {
                BankAdminV2.listCustomers();
            }
            System.err.println("UNEXPECTED_SUCCESS");
            System.exit(2);
        } catch (ExceptionInInitializerError e) {
            Throwable c = e.getCause();
            if (!(c instanceof IllegalStateException)) {
                System.err.println("WRONG_CAUSE: " + c);
                System.exit(3);
            }
            System.out.println(c.getMessage());
        }
    }
}
"#,
    )
    .unwrap();
    let full_cp = format!("{}:{sdk_cp}", gen_classes.display());
    let o = javac(&full_cp, &gen_classes, &[driver_src]);
    assert!(o.status.success(), "javac of CheckMismatch:\n{}", String::from_utf8_lossy(&o.stderr));

    let gen_ver = env!("CARGO_PKG_VERSION");

    // Case 1: ModelType.RUNTIME_ABI differs (1 vs 2), touching nested CustomerKey first.
    let stub1_src = dir.join("stub1/com/oliviadb/client/dsl/ModelType.java");
    std::fs::create_dir_all(stub1_src.parent().unwrap()).unwrap();
    std::fs::write(
        &stub1_src,
        r#"package com.oliviadb.client.dsl;
public final class ModelType {
    public static final int RUNTIME_ABI = 1;
    public static int requireRuntime(String generator, int abi) {
        if (abi != RUNTIME_ABI) {
            throw new IllegalStateException("code generated by oliviadb " + generator + " needs runtime interface "
                    + abi + ", but oliviadb-client (unknown version) has interface " + RUNTIME_ABI);
        }
        return abi;
    }
}
"#,
    )
    .unwrap();
    let stub1_classes = dir.join("stub1-classes");
    let o = javac("", &stub1_classes, &[stub1_src]);
    assert!(o.status.success(), "javac stub1:\n{}", String::from_utf8_lossy(&o.stderr));
    let meta1 = stub1_classes.join("META-INF/maven/com.olivia-db/oliviadb-client");
    std::fs::create_dir_all(&meta1).unwrap();
    std::fs::write(meta1.join("pom.properties"), "groupId=com.olivia-db\nartifactId=oliviadb-client\nversion=0.3.0\n").unwrap();
    let cp1 = format!("{}:{}:{sdk_cp}", stub1_classes.display(), gen_classes.display());
    let o = Command::new(java_tool("java")).args(["-cp", &cp1, "CheckMismatch", "nested"]).output().unwrap();
    let out1 = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "case 1 failed:\n{out1}");
    for want in [
        format!("oliviadb {gen_ver}"),
        "oliviadb-client 0.3.0".to_string(),
        "interface 1".to_string(),
        format!("com.olivia-db:oliviadb-client to {gen_ver}"),
        "oliviadb codegen --lang java --api 2".to_string(),
    ] {
        assert!(out1.contains(&want), "case 1: expected `{want}` in:\n{out1}");
    }

    // Runtime dependencies (e.g. Jackson) without `oliviadb-client` classes, to simulate an older
    // `oliviadb-client` jar on the classpath.
    let deps_only = sdk_cp
        .split(':')
        .filter(|p| !Path::new(p).join("com/oliviadb/client/dsl/ModelType.class").is_file() && !p.contains("oliviadb-client"))
        .collect::<Vec<_>>()
        .join(":");

    // Case 2: ModelType.RUNTIME_ABI == 2, library has v2 base types but lacks a newer v2 type
    // (`CanInsert`, as in OliviaDB/oliviadb#1140).
    let sdk_classes_dir = sdk_cp.split(':').map(PathBuf::from).find(|p| p.join("com/oliviadb/client/v2/CanInsert.class").is_file()).expect("sdk classes dir");
    let stub2_classes = dir.join("stub2-classes");
    fn copy_tree_without(src: &Path, dst: &Path, skip_rel: &str, prefix: &str) {
        std::fs::create_dir_all(dst).unwrap();
        for e in std::fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            let name = e.file_name();
            let rel = if prefix.is_empty() { name.to_string_lossy().into_owned() } else { format!("{prefix}/{}", name.to_string_lossy()) };
            if rel == skip_rel {
                continue;
            }
            let from = e.path();
            let to = dst.join(&name);
            if from.is_dir() {
                copy_tree_without(&from, &to, skip_rel, &rel);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }
    copy_tree_without(&sdk_classes_dir, &stub2_classes, "com/oliviadb/client/v2/CanInsert.class", "");
    let meta2 = stub2_classes.join("META-INF/maven/com.olivia-db/oliviadb-client");
    std::fs::create_dir_all(&meta2).unwrap();
    std::fs::write(meta2.join("pom.properties"), "groupId=com.olivia-db\nartifactId=oliviadb-client\nversion=0.6.13\n").unwrap();
    let cp2 = format!("{}:{}:{deps_only}", stub2_classes.display(), gen_classes.display());
    let o = Command::new(java_tool("java")).args(["-cp", &cp2, "CheckMismatch", "outer"]).output().unwrap();
    let out2 = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "case 2 failed:\n{out2}");
    for want in [
        format!("oliviadb {gen_ver}"),
        "oliviadb-client 0.6.13".to_string(),
        "com.oliviadb.client.v2.CanInsert".to_string(),
        format!("com.olivia-db:oliviadb-client to {gen_ver}"),
        "oliviadb codegen --lang java --api 2".to_string(),
    ] {
        assert!(out2.contains(&want), "case 2: expected `{want}` in:\n{out2}");
    }

    // Case 3: ModelType has no requireRuntime method (pre-0.4 library).
    let stub3_src = dir.join("stub3/com/oliviadb/client/dsl/ModelType.java");
    std::fs::create_dir_all(stub3_src.parent().unwrap()).unwrap();
    std::fs::write(&stub3_src, "package com.oliviadb.client.dsl;\npublic final class ModelType {}\n").unwrap();
    let stub3_classes = dir.join("stub3-classes");
    let o = javac("", &stub3_classes, &[stub3_src]);
    assert!(o.status.success(), "javac stub3:\n{}", String::from_utf8_lossy(&o.stderr));
    let meta3 = stub3_classes.join("META-INF/maven/com.olivia-db/oliviadb-client");
    std::fs::create_dir_all(&meta3).unwrap();
    std::fs::write(meta3.join("pom.properties"), "groupId=com.olivia-db\nartifactId=oliviadb-client\nversion=0.2.0\n").unwrap();
    let cp3 = format!("{}:{}:{sdk_cp}", stub3_classes.display(), gen_classes.display());
    let o = Command::new(java_tool("java")).args(["-cp", &cp3, "CheckMismatch", "outer"]).output().unwrap();
    let out3 = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "case 3 failed:\n{out3}");
    for want in [
        format!("oliviadb {gen_ver}"),
        "oliviadb-client 0.2.0".to_string(),
        format!("com.olivia-db:oliviadb-client to {gen_ver}"),
        "oliviadb codegen --lang java --api 2".to_string(),
    ] {
        assert!(out3.contains(&want), "case 3: expected `{want}` in:\n{out3}");
    }

    // Case 4: `ModelType` itself is absent from the classpath (e.g., pre-DSL client jar):
    // must still produce a clean `IllegalStateException`, not an unhandled `NoClassDefFoundError`.
    let stub4_classes = dir.join("stub4-classes");
    copy_tree_without(&sdk_classes_dir, &stub4_classes, "com/oliviadb/client/dsl/ModelType.class", "");
    let cp4 = format!("{}:{}:{deps_only}", stub4_classes.display(), gen_classes.display());
    let o = Command::new(java_tool("java")).args(["-cp", &cp4, "CheckMismatch", "outer"]).output().unwrap();
    let out4 = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "case 4 failed:\n{out4}");
    for want in [
        format!("oliviadb {gen_ver}"),
        "(unknown version)".to_string(),
        format!("com.olivia-db:oliviadb-client to {gen_ver}"),
        "oliviadb codegen --lang java --api 2".to_string(),
    ] {
        assert!(out4.contains(&want), "case 4: expected `{want}` in:\n{out4}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
