// SPDX-License-Identifier: Apache-2.0
//! The conformance fixture of names (OliviaDB/oliviadb#922): `names_922/names.olv` has fields
//! named like words of the four languages, like members of the generated code and like one
//! another's derived names, references to its own root and a variant. The code generated for it,
//! for the whole schema and a profile, in both API versions, must compile (Java, Rust), type-check
//! (TypeScript, `mypy --strict`) and load (Python).
//!
//! The SDKs are found as by the other codegen tests (`OLIVIADB_{JAVA,JS,PY,RUST}_SDK` or
//! `OLIVIADB_REPOS`, `OLIVIADB_MYPY`, `OLIVIADB_JAVA_CLASSPATH`); a language without its tools is
//! skipped with a message, unless OLIVIADB_REQUIRE_CLIENTS=1.

use oliviadb_schema::codegen::{Lang, Sdk, dsl};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NAMES: &str = include_str!("names_922/names.olv");

/// (the run's name, API version, profile, the whole schema with every grant)
const RUNS: [(&str, u8, Option<&str>, bool); 4] =
    [("whole", 1, None, false), ("app", 1, Some("app"), false), ("admin2", 2, None, true), ("app2", 2, Some("app"), false)];

fn skip<T>(what: &str) -> Option<T> {
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {what}");
    eprintln!("not found: {what}: the generated names are NOT compiled for it");
    None
}

fn sdk_dir(var: &str, below: &str, marker: &str) -> Option<PathBuf> {
    let d = match std::env::var(var) {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")).join(below),
    };
    if d.join(marker).exists() { Some(d.canonicalize().unwrap()) } else { skip(&format!("{} ({var})", d.join(marker).display())) }
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-names-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn generate(lang: Lang, run: (&str, u8, Option<&str>, bool), sdk: Sdk, out: &Path) -> Vec<PathBuf> {
    let (_, api, profile, admin) = run;
    let sc = oliviadb_schema::load(NAMES).unwrap();
    let opts = dsl::DslOptions {
        profile: profile.map(String::from),
        api,
        admin,
        sdk,
        plurals: [("Note".to_string(), "memos".to_string())].into(),
        ..Default::default()
    };
    dsl::generate(&sc, lang, &opts)
        .unwrap()
        .into_iter()
        .map(|(rel, text)| {
            let p = out.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        })
        .collect()
}

fn ok(o: &Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn java_tool(name: &str) -> PathBuf {
    match std::env::var("JAVA_HOME") {
        Ok(h) if !h.is_empty() => Path::new(&h).join("bin").join(name),
        _ => PathBuf::from(name),
    }
}

#[test]
fn java_compiles() {
    if !Command::new(java_tool("javac")).arg("-version").output().is_ok_and(|o| o.status.success()) {
        return skip::<()>("javac (JAVA_HOME or PATH)").unwrap_or(());
    }
    let dir = scratch("java");
    let cp = match std::env::var("OLIVIADB_JAVA_CLASSPATH") {
        Ok(c) if !c.is_empty() => c,
        _ => {
            let Some(d) = sdk_dir("OLIVIADB_JAVA_SDK", "oliviadb-java/oliviadb-client", "target/classes/com/oliviadb/client/dsl/Db.class") else { return };
            let out = dir.join("classpath.txt");
            let mvn = Command::new("mvn")
                .args(["-q", "-o", "dependency:build-classpath", "-Dmdep.includeScope=runtime"])
                .arg(format!("-Dmdep.outputFile={}", out.display()))
                .current_dir(&d)
                .output()
                .is_ok_and(|o| o.status.success());
            if !mvn {
                return skip::<()>("mvn dependency:build-classpath").unwrap_or(());
            }
            format!("{}:{}", d.join("target/classes").display(), std::fs::read_to_string(out).unwrap().trim())
        }
    };
    for run in RUNS {
        let files = generate(Lang::Java, run, Sdk::default(), &dir.join(run.0));
        let javac = Command::new(java_tool("javac"))
            .args(["--release", "17", "-Xlint:none", "-d"])
            .arg(dir.join(run.0).join("classes"))
            .arg("-cp")
            .arg(&cp)
            .args(files.iter().filter(|p| p.extension().is_some_and(|x| x == "java")))
            .output()
            .unwrap();
        ok(&javac, &format!("javac, {}", run.0));
    }
    let _ = std::fs::remove_dir_all(dir);
}

// The test links the SDK into the output with a symbolic link.
#[cfg(unix)]
#[test]
fn typescript_checks() {
    let Some(d) = sdk_dir("OLIVIADB_JS_SDK", "oliviadb-js/oliviadb-client", "dist/dsl.js") else { return };
    let tsc = d.join("../node_modules/.bin/tsc");
    if !tsc.is_file() {
        return skip::<()>("tsc in the TypeScript SDK's node_modules").unwrap_or(());
    }
    let dir = scratch("ts");
    for run in RUNS {
        let out = dir.join(run.0);
        let files = generate(Lang::Ts, run, Sdk::default(), &out);
        std::fs::create_dir_all(out.join("node_modules/@olivia-db")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&d, out.join("node_modules/@olivia-db/client")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&d, out.join("node_modules/@olivia-db/client")).unwrap();
        std::fs::write(out.join("package.json"), r#"{"type":"module"}"#).unwrap();
        let list: Vec<String> = files.iter().filter(|p| p.extension().is_some_and(|x| x == "ts")).map(|p| format!("{p:?}")).collect();
        std::fs::write(
            out.join("tsconfig.json"),
            format!(
                r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext",
 "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true,
 "skipLibCheck": true, "types": []}}, "files": [{}]}}"#,
                list.join(", ")
            ),
        )
        .unwrap();
        ok(&Command::new(&tsc).args(["-p", "tsconfig.json"]).current_dir(&out).output().unwrap(), &format!("tsc, {}", run.0));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn python_checks_and_loads() {
    let Some(d) = sdk_dir("OLIVIADB_PY_SDK", "oliviadb-python/oliviadb-client", "src/oliviadb/dsl.py") else { return };
    let mypy = std::env::var("OLIVIADB_MYPY").ok().filter(|m| !m.is_empty()).map(PathBuf::from).unwrap_or_else(|| d.join("../.venvs/lint/bin/mypy"));
    if !mypy.is_file() {
        return skip::<()>("mypy (OLIVIADB_MYPY)").unwrap_or(());
    }
    let dir = scratch("py");
    let src = d.join("src");
    for run in RUNS {
        let out = dir.join(run.0);
        let files = generate(Lang::Python, run, Sdk::default(), &out);
        let check = Command::new(&mypy)
            .args(["--strict", "--no-incremental", "--cache-dir", "/dev/null", "."])
            .current_dir(&out)
            .env("MYPYPATH", &src)
            .output()
            .unwrap();
        ok(&check, &format!("mypy, {}", run.0));
        // The module (version 2: a file) or the package (version 1) that was written.
        let first = files[0].strip_prefix(&out).unwrap().iter().next().unwrap().to_str().unwrap().trim_end_matches(".py").to_string();
        let path = std::env::join_paths([out.as_path(), src.as_path()]).unwrap();
        let load = Command::new("python3").args(["-c", &format!("import {first}")]).env("PYTHONPATH", path).output().unwrap();
        ok(&load, &format!("import {first}, {}", run.0));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rust_checks() {
    let Some(sdk) = sdk_dir("OLIVIADB_RUST_SDK", "oliviadb-rust/oliviadb", "src/dsl.rs") else { return };
    let dir = scratch("rust");
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/generated-clients");
    for run in RUNS {
        let out = dir.join(run.0);
        generate(Lang::Rust, run, Sdk::Path(sdk.display().to_string()), &out);
        let check = |offline: bool| {
            let mut c = Command::new(env!("CARGO"));
            c.args(["check", "-q"]).current_dir(&out).env("CARGO_TARGET_DIR", &target).env_remove("RUSTFLAGS");
            if offline {
                c.arg("--offline");
            }
            c.output().unwrap()
        };
        let mut o = check(true);
        if !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("offline") {
            o = check(false);
        }
        ok(&o, &format!("cargo check, {}", run.0));
    }
    let _ = std::fs::remove_dir_all(dir);
}
