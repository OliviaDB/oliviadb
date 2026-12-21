// SPDX-License-Identifier: Apache-2.0
//! Generated code of an archived release runs on the current runtime (`COMPATIBILITY.md`: generated
//! code of any release runs on a later runtime; design `sdk-0.6`, 17.2). `tests/fixtures/archived/0.5.5`
//! is the typed code the 0.5.5 release generated for `bank.olv` (TypeScript, Python, Java), unedited.
//! Each language's code type-checks (`tsc --strict`, `mypy --strict`) or compiles (`javac`) against the
//! current SDK and its module loads, so a change to a runtime that breaks old generated code fails here.
//! The SDKs are found as in `codegen_ts_v2.rs`, `codegen_python_v2.rs` and `codegen_java_v2.rs`; without
//! one the test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A directory symlink (Windows: `symlink_dir`, which needs developer mode or the privilege the CI runner has).
fn symlink_dir(src: &Path, dst: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(src, dst).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(src, dst).unwrap();
}

fn archived() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/archived/0.5.5")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        let dest = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_tree(&p, &dest);
        } else {
            std::fs::copy(&p, &dest).unwrap();
        }
    }
}

fn js_sdk() -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let d = match std::env::var("OLIVIADB_JS_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root.join("..")).join("oliviadb-js/oliviadb-client"),
    };
    let tsc = d.join("../node_modules/.bin/tsc");
    let node = Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if node && d.join("dist/dsl.js").is_file() && tsc.is_file() {
        return Some((d.canonicalize().unwrap(), tsc.canonicalize().unwrap()));
    }
    let why = format!("node, the TypeScript SDK with @olivia-db/client/dsl built (dist/dsl.js) and its tsc at {}", d.display());
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the archived TypeScript code is NOT tested");
    None
}

fn tsc(tsc: &Path, dir: &Path, files: &[&str]) -> Output {
    let list: Vec<String> = files.iter().map(|f| format!("{f:?}")).collect();
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(
            r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext",
 "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true,
 "skipLibCheck": true, "types": ["node"], "typeRoots": ["{}"]}}, "files": [{}]}}"#,
            dir.join("node_modules/@types").display(),
            list.join(", ")
        ),
    )
    .unwrap();
    Command::new(tsc).args(["-p", "tsconfig.json"]).current_dir(dir).output().unwrap()
}

fn py_sdk() -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let d = match std::env::var("OLIVIADB_PY_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root.join("..")).join("oliviadb-python/oliviadb-client"),
    };
    let mypy = match std::env::var("OLIVIADB_MYPY") {
        Ok(m) if !m.is_empty() => PathBuf::from(m),
        _ => d.join("../.venvs/lint/bin/mypy"),
    };
    let python = Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success());
    if python && d.join("src/oliviadb/dsl.py").is_file() && mypy.is_file() {
        return Some((d.join("src").canonicalize().unwrap(), mypy));
    }
    let why = format!("python3, the Python SDK with oliviadb.dsl at {} and mypy at {} (OLIVIADB_PY_SDK, OLIVIADB_MYPY)", d.display(), mypy.display());
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the archived Python code is NOT tested");
    None
}

fn mypy(mypy: &Path, sdk: &Path, dir: &Path, files: &[&str]) -> Output {
    Command::new(mypy)
        .args(["--strict", "--no-incremental", "--cache-dir", "/dev/null"])
        .args(files)
        .current_dir(dir)
        .env("MYPYPATH", sdk)
        .env("KMP_DUPLICATE_LIB_OK", "TRUE")
        .output()
        .unwrap()
}

fn java_tool(name: &str) -> PathBuf {
    match std::env::var("JAVA_HOME") {
        Ok(h) if !h.is_empty() => Path::new(&h).join("bin").join(name),
        _ => PathBuf::from(name),
    }
}

fn skip(why: &str) -> Option<String> {
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the archived Java code is NOT tested");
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
fn archived_typescript_checks_and_loads() {
    let Some((sdk, tsc_bin)) = js_sdk() else { return };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("archived-ts");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
    symlink_dir(&sdk.join("../node_modules/@types"), &dir.join("node_modules/@types"));
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    copy_tree(&archived().join("ts"), &dir);
    std::fs::write(
        dir.join("load.ts"),
        "import { Customer } from \"./bank.ts\";\nimport { Customer as T } from \"./bank_teller.ts\";\nimport \"./bank_kyc_agent.ts\";\n\
         if (!Customer.key(\"C1\").account(\"A1\") || !T.key(\"C1\")) throw new Error(\"paths\");\nconsole.log(\"ok\");\n",
    )
    .unwrap();
    let o = tsc(&tsc_bin, &dir, &["bank.ts", "bank_teller.ts", "bank_kyc_agent.ts", "load.ts"]);
    assert!(o.status.success(), "tsc of the archived code:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let o = Command::new("node").arg("load.ts").current_dir(&dir).output().unwrap();
    assert!(o.status.success(), "node load.ts:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

#[test]
fn archived_python_checks_and_loads() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("archived-py");
    let _ = std::fs::remove_dir_all(&dir);
    copy_tree(&archived().join("py"), &dir);
    std::fs::write(
        dir.join("load.py"),
        "import bank\nimport bank_kyc_agent\nimport bank_teller\n\nassert bank.Customer.key(\"C1\").account(\"A1\")
assert bank_teller.Customer.key(\"C1\")
assert bank_kyc_agent.Customer\nprint(\"ok\")\n",
    )
    .unwrap();
    let o = mypy(&mypy_bin, &sdk, &dir, &["-p", "bank", "-p", "bank_teller", "-p", "bank_kyc_agent"]);
    assert!(o.status.success(), "mypy of the archived code:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let path = format!("{}:{}", dir.display(), sdk.display());
    let o = Command::new("python3").arg("load.py").current_dir(&dir).env("PYTHONPATH", &path).output().unwrap();
    assert!(o.status.success(), "python3 load.py:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

#[test]
fn archived_java_compiles_and_loads() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("archived-java");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sdk_cp) = java_classpath(&dir) else { return };
    let mut files = vec![];
    java_files(&archived().join("java"), &mut files);
    assert!(files.len() > 90, "{}", files.len());
    let classes = dir.join("classes");
    let o = javac(&sdk_cp, &classes, &files);
    assert!(o.status.success(), "javac of the archived code:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let load = dir.join("Load.java");
    std::fs::write(
        &load,
        "public class Load {\n    public static void main(String[] a) throws Exception {\n        for (var c : new String[] {\"archived.full.Customer\", \"archived.teller.Customer\", \"archived.kycagent.Customer\"}) {\n            Class.forName(c);\n        }\n        System.out.println(\"ok\");\n    }\n}\n",
    )
    .unwrap();
    let cp = format!("{}:{}", classes.display(), sdk_cp);
    let o = javac(&cp, &classes, &[load]);
    assert!(o.status.success(), "javac of Load:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let o = Command::new(java_tool("java")).arg("-cp").arg(&cp).arg("Load").output().unwrap();
    assert!(o.status.success(), "java Load:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}
