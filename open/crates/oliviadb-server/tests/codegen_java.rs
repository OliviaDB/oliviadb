// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries in Java (`spec/sdk-dsl.md`, `oliviadb_schema::codegen::dsl`) against a
//! live server: `spec/schema/examples/bank.olv` generated whole and for its `teller` profile, on
//! the Java SDK's `com.oliviadb.client.dsl` runtime, compiled with javac, and the programs in
//! tests/dsl/*.java run against this crate's server (HTTP and the native protocol) loaded with the
//! data of tests/dsl_server. Their expected values are worked out by hand from that data (the same
//! as the Rust programs'). What a profile does not grant, and a key of the wrong type, must not
//! compile (tests/dsl/Bad*.java). Code generated from the next version of the schema reads nodes
//! the older one wrote, by field number, on a server restarted with the next version
//! (Evolve.java); code generated from a conflicting version reads with SchemaMismatchException
//! naming the field (Mismatch.java).
//!
//! The SDK is the module directory of `oliviadb-client` with its classes compiled (`mvn compile`):
//! OLIVIADB_JAVA_SDK, or `$OLIVIADB_REPOS/oliviadb-java/oliviadb-client`; its dependencies'
//! classpath comes from `mvn dependency:build-classpath` there, or is given whole (with the SDK's
//! classes) as OLIVIADB_JAVA_CLASSPATH. javac and java from JAVA_HOME or PATH. Without them the
//! test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use dsl_server::{bank, bank_conflict, bank_next, root, start, start_evolved, start_profiles};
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
    eprintln!("not found: {why}: the typed Java code is NOT tested");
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
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root().join("..")).join("oliviadb-java/oliviadb-client"),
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

fn generate(schema: &str, profile: Option<&str>, out: &Path, package: &str) {
    let sc = oliviadb_schema::load(schema).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), package: Some(package.into()), ..Default::default() };
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Java, &opts).unwrap() {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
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

fn ok(o: &Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn javac(cp: &str, out: &Path, files: &[PathBuf]) -> Output {
    Command::new(java_tool("javac")).args(["--release", "17", "-Xlint:none", "-d"]).arg(out).arg("-cp").arg(cp).args(files).output().unwrap()
}

#[test]
fn typed_java_code_of_the_bank_example() {
    let b = start("java");
    let dir = b.dir.join("java");
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    generate(&bank(), None, &gen_dir, "com.oliviadb.gen.bank");
    generate(&bank(), Some("teller"), &gen_dir, "com.oliviadb.gen.bank.teller");
    generate(&bank(), Some("kyc_agent"), &gen_dir, "com.oliviadb.gen.bank.kyc");
    generate(&bank_next(), None, &gen_dir, "com.oliviadb.gen.banknext");
    generate(&bank_conflict(), None, &gen_dir, "com.oliviadb.gen.bankconflict");
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &gen_files), "javac of the generated code");
    let cp = format!("{}:{sdk_cp}", classes.display());
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    ok(
        &javac(&cp, &classes, &[src.join("Bank.java"), src.join("Mismatch.java"), src.join("Evolve.java"), src.join("Teller.java"), src.join("Kyc.java")]),
        "javac of the programs",
    );
    for prog in ["Bank", "Mismatch"] {
        let o = Command::new(java_tool("java"))
            .arg("-cp")
            .arg(&cp)
            .arg(prog)
            .env("OLIVIADB_URL", &b.url)
            .env("OLIVIADB_NATIVE_ADDR", &b.native)
            .env("OLIVIADB_KEY", "k-ops")
            .output()
            .unwrap();
        ok(&o, &format!("java {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // The next version's code on the server restarted with the next version.
    let eb = start_evolved("java-evolved");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(&cp)
        .arg("Evolve")
        .env("OLIVIADB_URL", &eb.url)
        .env("OLIVIADB_NATIVE_ADDR", &eb.native)
        .env("OLIVIADB_KEY", "k-ops")
        .output()
        .unwrap();
    ok(&o, "java Evolve");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
    // The profiles' programs, on a server of their own: teller first, then kyc_agent.
    let pb = start_profiles("java-profiles");
    for (prog, k) in [("Teller", "k-teller"), ("Kyc", "k-kyc")] {
        let o = Command::new(java_tool("java"))
            .arg("-cp")
            .arg(&cp)
            .arg(prog)
            .env("OLIVIADB_URL", &pb.url)
            .env("OLIVIADB_NATIVE_ADDR", &pb.native)
            .env("OLIVIADB_KEY", k)
            .env("OLIVIADB_BEFORE", &pb.before)
            .output()
            .unwrap();
        ok(&o, &format!("java {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // What the profile does not grant, and a key of the wrong type, do not compile.
    let bad = dir.join("bad");
    for (prog, why) in [
        ("BadUpdate.java", "cannot find symbol"),
        ("BadDelete.java", "method delete in class Db cannot be applied"),
        ("BadTree.java", "cannot find symbol"),
        ("BadKey.java", "int cannot be converted to String"),
        ("BadWatch.java", "cannot find symbol"),
    ] {
        let o = javac(&cp, &bad, &[src.join(prog)]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(why), "{prog} must not compile ({why}):\n{err}");
        if prog != "BadDelete.java" && prog != "BadKey.java" {
            // The symbol not found is the operation the profile does not grant.
            let missing = match prog {
                "BadUpdate.java" => "addBalance",
                "BadWatch.java" => "send()",
                _ => "tree()",
            };
            assert!(err.contains(missing), "{prog}: {missing}:\n{err}");
        }
    }
}
