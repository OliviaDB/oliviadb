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

use dsl_server::{
    COND, OPTIONAL, STOCK, bank, bank_conflict, bank_next, doc_examples, example_variables, posting_schema, root, start, start_cond, start_evolved,
    start_java_posting, start_optional, start_profiles, start_stock,
};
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

fn examples_program(package: &Path) -> String {
    let mut files = vec![];
    java_files(package, &mut files);
    // The package's own files, not those of the profiles' sub-packages.
    files.retain(|f| f.parent() == Some(package));
    let source: String = files.iter().map(|f| std::fs::read_to_string(f).unwrap()).collect();
    let examples = doc_examples(&source);
    assert!(examples.iter().any(|e| e.contains(".of(")) && examples.iter().any(|e| e.starts_with("db.search(")), "{examples:?}");
    let types: Vec<String> = files.iter().map(|f| f.file_stem().unwrap().to_string_lossy().into_owned()).collect();
    let args: Vec<String> =
        example_variables(&examples, &types).into_iter().map(|(v, t, is_ref)| if is_ref { format!("Ref<{t}> {v}") } else { format!("{t}Path {v}") }).collect();
    let body: String = examples.iter().enumerate().map(|(i, e)| format!("        var e{i} = {e};\n")).collect();
    format!(
        "import com.oliviadb.client.dsl.Ref;\nimport com.oliviadb.gen.bank.*;\n\nclass DocExamples {{\n    static void examples(BankDb db, {}) {{\n{body}    }}\n}}\n",
        args.join(", ")
    )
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
    generate(&posting_schema(), Some("poster"), &gen_dir, "com.oliviadb.gen.posting");
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &gen_files), "javac of the generated code");
    let cp = format!("{}:{sdk_cp}", classes.display());
    // OliviaDB/oliviadb#358: the examples in the generated Javadoc compile.
    std::fs::write(dir.join("DocExamples.java"), examples_program(&gen_dir.join("com/oliviadb/gen/bank"))).unwrap();
    ok(&javac(&cp, &classes, &[dir.join("DocExamples.java")]), "javac of the doc examples");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    ok(
        &javac(
            &cp,
            &classes,
            &[
                src.join("Bank.java"),
                src.join("Mismatch.java"),
                src.join("Evolve.java"),
                src.join("Teller.java"),
                src.join("Kyc.java"),
                src.join("Posting.java"),
            ],
        ),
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
    let posting = start_java_posting("java-posting");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(&cp)
        .arg("Posting")
        .env("OLIVIADB_URL", &posting.url)
        .env("OLIVIADB_NATIVE_ADDR", &posting.native)
        .env("OLIVIADB_KEY", "k-poster")
        .output()
        .unwrap();
    ok(&o, "java Posting");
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
    // OliviaDB/oliviadb#358: `Account.TYPE` (package-private) and `BankDb.RUNTIME_ABI` (private)
    // are not reachable from application code outside the generated package.
    for (name, body, why) in [
        ("BadInternalType.java", "import com.oliviadb.gen.bank.*;\nclass BadInternalType { Object x = Account.TYPE; }\n", "is not public in Account"),
        ("BadInternalAbi.java", "import com.oliviadb.gen.bank.*;\nclass BadInternalAbi { int x = BankDb.RUNTIME_ABI; }\n", "RUNTIME_ABI has private access"),
    ] {
        let f = dir.join(name);
        std::fs::write(&f, body).unwrap();
        let o = javac(&cp, &bad, &[f]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(why), "{name} must not compile ({why}):\n{err}");
    }
    // OliviaDB/oliviadb#358: `BankDb.LAYOUTS` still compiles for 0.7 compatibility, and
    // `javac -Xlint:deprecation` warns that it is deprecated.
    let layouts_user = dir.join("UsesLayouts.java");
    std::fs::write(&layouts_user, "import com.oliviadb.gen.bank.*;\nclass UsesLayouts { Object m = BankDb.LAYOUTS; }\n").unwrap();
    let o = Command::new(java_tool("javac"))
        .args(["--release", "17", "-Xlint:deprecation", "-d"])
        .arg(&bad)
        .arg("-cp")
        .arg(&cp)
        .arg(&layouts_user)
        .output()
        .unwrap();
    let warn = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "UsesLayouts must still compile:\n{warn}");
    assert!(warn.contains("LAYOUTS") && warn.contains("deprecated"), "expected deprecation warning for LAYOUTS:\n{warn}");
    // Refs OliviaDB/oliviadb#975: the Spring integrations take the generated `<Schema>Db`, so a
    // program that constructs it gets no deprecation warning.
    let db_user = dir.join("UsesBankDb.java");
    std::fs::write(
        &db_user,
        "import com.oliviadb.client.OliviaDbClient;\nimport com.oliviadb.gen.bank.*;\nclass UsesBankDb { BankDb open(OliviaDbClient c) { return new BankDb(c); } }\n",
    )
    .unwrap();
    let o =
        Command::new(java_tool("javac")).args(["--release", "17", "-Xlint:deprecation", "-d"]).arg(&bad).arg("-cp").arg(&cp).arg(&db_user).output().unwrap();
    let warn = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "UsesBankDb must still compile:\n{warn}");
    assert!(!(warn.contains("deprecated") || warn.contains("deprecation")), "BankDb must not be deprecated:\n{warn}");
}

#[test]
fn typed_java_code_of_optional_fields() {
    let b = start_optional("java-optional");
    let dir = b.dir.join("java");
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    generate(OPTIONAL, None, &gen_dir, "com.oliviadb.gen.people");
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &gen_files), "javac of the generated code");
    let cp = format!("{}:{sdk_cp}", classes.display());
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    ok(&javac(&cp, &classes, &[src.join("Optional.java")]), "javac of the program");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(&cp)
        .arg("Optional")
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-opt")
        .output()
        .unwrap();
    ok(&o, "java Optional");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn typed_java_code_of_sum_min_and_max() {
    let b = start_stock("java-stock");
    let dir = b.dir.join("java");
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    generate(STOCK, Some("stk"), &gen_dir, "com.oliviadb.gen.stock.stk");
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &gen_files), "javac of the generated code");
    // The masked field has no handle in `Shelf.Fields`.
    let shelf = std::fs::read_to_string(gen_dir.join("com/oliviadb/gen/stock/stk/Shelf.java")).unwrap();
    let fields = shelf.split("public static final class Fields").nth(1).unwrap().split("/** Start a new node").next().unwrap();
    assert!(fields.contains("count()") && fields.contains("price()") && !fields.contains("secret"), "{fields}");
    let cp = format!("{}:{sdk_cp}", classes.display());
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    ok(&javac(&cp, &classes, &[src.join("Stock.java")]), "javac of the program");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(&cp)
        .arg("Stock")
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-stk")
        .output()
        .unwrap();
    ok(&o, "java Stock");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
}

/// `spec/sdk-dsl.md` 3.1: declared conditions, index names, a field of another node, all conflicts.
#[test]
fn generated_conditions_in_java() {
    let b = start_cond("java-cond");
    let dir = b.dir.join("java");
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    generate(COND, Some("cnd"), &gen_dir, "com.oliviadb.gen.cond");
    let mut files = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/Cond.java")];
    java_files(&gen_dir, &mut files);
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &files), "javac");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(format!("{}:{sdk_cp}", classes.display()))
        .arg("Cond")
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-cond")
        .output()
        .unwrap();
    ok(&o, "java Cond");
    // API 2.
    let sc = oliviadb_schema::load(COND).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions {
        profile: Some("cnd".into()),
        api: 2,
        package: Some("com.oliviadb.gen.condv2".into()),
        ..Default::default()
    };
    let v2_dir = dir.join("gen-v2");
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Java, &opts).unwrap() {
        let p = v2_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
    let mut files = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/CondV2.java")];
    java_files(&v2_dir, &mut files);
    let classes = dir.join("classes-v2");
    ok(&javac(&sdk_cp, &classes, &files), "javac of API 2");
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(format!("{}:{sdk_cp}", classes.display()))
        .arg("CondV2")
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_KEY", "k-cond")
        .output()
        .unwrap();
    ok(&o, "java CondV2");
}

/// OliviaDB/oliviadb#355: the unit of several profiles compiles, shares what the profiles read
/// alike, and keeps each profile's writes its own.
#[test]
fn typed_java_unit_of_several_profiles() {
    let dir = dsl_server::scratch("java-unit");
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let opts = oliviadb_schema::codegen::dsl::DslOptions { package: Some("com.oliviadb.gen.bank".into()), ..Default::default() };
    let gen_dir = dir.join("gen");
    dsl_server::write_unit(oliviadb_schema::codegen::Lang::Java, opts, &gen_dir);
    let mut gen_files = vec![];
    java_files(&gen_dir, &mut gen_files);
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &gen_files), "javac of the unit");
    let cp = format!("{}:{sdk_cp}", classes.display());
    let program = |name: &str, body: &str| {
        format!(
            "import com.oliviadb.gen.bank.Customer;\nimport com.oliviadb.gen.bank.app.CustomerPath;\n\n\
             public class {name} {{\n    static String name(Customer c) {{\n        return c.name();\n    }}\n\n    \
             static com.oliviadb.gen.bank.desk.CustomerPatch desk(com.oliviadb.gen.bank.desk.CustomerPatch p) {{\n        return p;\n    }}\n\n    \
             static void run(com.oliviadb.gen.bank.app.BankDb a, com.oliviadb.gen.bank.report.BankDb r) {{\n{body}    }}\n}}\n"
        )
    };
    let good = dir.join("Good.java");
    std::fs::write(
        &good,
        program(
            "Good",
            "        Customer c = a.get(CustomerPath.key(\"1\")).send();\n        name(c);\n        \
             name(r.get(com.oliviadb.gen.bank.report.CustomerPath.key(\"1\")).send());\n        \
             name(a.get(com.oliviadb.gen.bank.desk.CustomerPath.key(\"1\")).send());\n        a.update(CustomerPath.node(c), p -> p.setName(\"n\"));\n",
        ),
    )
    .unwrap();
    ok(&javac(&cp, &classes, &[good]), "javac of a program on the unit");
    for (name, body) in [
        ("NoWrite", "        r.update(com.oliviadb.gen.bank.report.CustomerPath.key(\"1\"), p -> p);\n"),
        ("OtherPatch", "        a.update(CustomerPath.key(\"1\"), NAME::desk);\n"),
    ] {
        let file = dir.join(format!("{name}.java"));
        std::fs::write(&file, program(name, &body.replace("NAME", name))).unwrap();
        let o = javac(&cp, &classes, &[file]);
        let out = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && out.contains(&format!("{name}.java:")) && out.contains("error:"), "{name}: {out}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// OliviaDB/oliviadb#353: the generated listings against a server.
#[test]
fn typed_java_listings_against_a_server() {
    let dir = dsl_server::scratch("java-listing");
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let gen_dir = dir.join("gen");
    for profile in ["lister", "plain", "small"] {
        for api in [1, 2] {
            dsl_server::write_shop(oliviadb_schema::codegen::Lang::Java, Default::default(), profile, api, &gen_dir);
        }
    }
    let mut files = vec![];
    java_files(&gen_dir, &mut files);
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/Listing.java"));
    let classes = dir.join("classes");
    ok(&javac(&sdk_cp, &classes, &files), "javac of the listings");
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/BadTotal.java"));
    let o = javac(&sdk_cp, &dir.join("bad-classes"), &files);
    let text = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && text.contains("BadTotal.java") && text.contains("sum"), "{text}");
    let server = dsl_server::start_listing("java-listing");
    let writer = dsl_server::Transfers::start(&server);
    let o = Command::new(java_tool("java"))
        .arg("-cp")
        .arg(format!("{}:{sdk_cp}", classes.display()))
        .arg("Listing")
        .env("OLIVIADB_URL", &server.url)
        .env("OLIVIADB_NATIVE_ADDR", &server.native)
        .output()
        .unwrap();
    assert!(writer.stop() > 0);
    ok(&o, "java Listing");
    std::fs::remove_dir_all(&dir).unwrap();
}
