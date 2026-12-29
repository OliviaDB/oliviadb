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
type Run = (&'static str, u8, Option<&'static str>, bool);

const RUNS: [Run; 4] = [("whole", 1, None, false), ("app", 1, Some("app"), false), ("admin2", 2, None, true), ("app2", 2, Some("app"), false)];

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

/// Names a child type may not have in some language, plural pairs among them: whatever `codegen`
/// accepts of them compiles (OliviaDB/oliviadb#922).
const AWKWARD: &str = "New Patch Key Draft Where Fields Path Coll Pattern Model Type Get Insert All Any Node FromText Db Value Map Set \
    List String Object Result Option Vec Box Self Super Crate Enum Class Interface Record Var Yield Def Lambda None True False Async \
    Await Function Const Export Import Default Field Method Ref Twin Children Optional Nullable Integer Long Boolean Number Array \
    Date Instant Decimal PlainDate Error Version Override Entry Entries Box2 Item Items Status Statuses";

/// One schema with a child type per word of [`AWKWARD`] that `codegen` accepts alone in this run.
fn awkward(lang: Lang, run: Run, sdk: &Sdk) -> String {
    let (_, api, profile, admin) = run;
    let schema = |words: &[&str]| {
        let children: String = words.iter().map(|w| format!("  child {w} [n: string(4)] {{ 1 v: string(5) }}\n")).collect();
        let grants: String = words.iter().map(|w| format!("  insert Root/{{id}}/{w}\n")).collect();
        format!(
            "schema awkward version 1\naggregate Root {{\n  key id: string(8)\n  1 x: string(5)\n{children}}}\nprofile app for service \"app\" {{\n  get Root/{{id}}/**\n  insert Root\n{grants}}}\n"
        )
    };
    let opts = dsl::DslOptions { profile: profile.map(String::from), api, admin, sdk: sdk.clone(), ..Default::default() };
    let accepted = |words: &[&str]| dsl::generate(&oliviadb_schema::load(&schema(words)).unwrap(), lang, &opts).is_ok();
    let mut kept: Vec<&str> = vec![];
    for w in AWKWARD.split_whitespace() {
        // A Python class that hides an import loads and fails `mypy --strict` only: it is accepted,
        // since 0.7.0 accepted it.
        if lang == Lang::Python && ["Any", "Set", "Ref", "Decimal", "Key"].contains(&w) {
            continue;
        }
        kept.push(w);
        if !accepted(&kept) {
            kept.pop();
        }
    }
    assert!(kept.len() > 30, "{lang:?} api {api}: {kept:?}");
    schema(&kept)
}

fn generate(source: &str, lang: Lang, run: Run, sdk: Sdk, out: &Path) -> Vec<PathBuf> {
    let (_, api, profile, admin) = run;
    let sc = oliviadb_schema::load(source).unwrap();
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

/// Each run over the fixture, then over the awkward child names.
fn sources(lang: Lang, sdk: &Sdk) -> Vec<(Run, String)> {
    let fixture = RUNS.iter().map(|&r| (r, NAMES.to_string()));
    let odd = RUNS.iter().map(|&(name, api, profile, admin)| {
        let run = (
            match name {
                "whole" => "whole_odd",
                "app" => "app_odd",
                "admin2" => "admin2_odd",
                _ => "app2_odd",
            },
            api,
            profile,
            admin,
        );
        (run, awkward(lang, run, sdk))
    });
    fixture.chain(odd).collect()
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
    for (run, source) in sources(Lang::Java, &Sdk::default()) {
        let files = generate(&source, Lang::Java, run, Sdk::default(), &dir.join(run.0));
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
    for (run, source) in sources(Lang::Ts, &Sdk::default()) {
        let out = dir.join(run.0);
        let files = generate(&source, Lang::Ts, run, Sdk::default(), &out);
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
    // OliviaDB/oliviadb#1140: a schema whose node types or fields are named `GENERATOR`, `_v2` or
    // `_v2Required` must still generate TypeScript API 2 code that compiles in both ESM and CommonJS.
    let runtime_names = r#"schema runtime_names version 1
aggregate Root {
  key id: string(8)
  1 GENERATOR: string(8)
  2 _v2: string(8)
  3 _v2Required: string(8)
  child GENERATOR [n: string(4)] { 1 GENERATOR: string(5)  2 _v2: string(5)  3 _v2Required: string(5) }
  child _v2 [n: string(4)] { 1 GENERATOR: string(5)  2 _v2: string(5)  3 _v2Required: string(5) }
  child _v2Required [n: string(4)] { 1 GENERATOR: string(5)  2 _v2: string(5)  3 _v2Required: string(5) }
}
profile app for service "app" {
  get Root/{id}/**
  insert Root
  insert Root/{id}/GENERATOR
  insert Root/{id}/_v2
  insert Root/{id}/_v2Required
  update Root/{id}
}
"#;
    for run in [("rt_admin2", 2, None, true), ("rt_app2", 2, Some("app"), false)] {
        let out = dir.join(run.0);
        let files = generate(runtime_names, Lang::Ts, run, Sdk::default(), &out);
        std::fs::create_dir_all(out.join("node_modules/@olivia-db")).unwrap();
        std::os::unix::fs::symlink(&d, out.join("node_modules/@olivia-db/client")).unwrap();
        let list: Vec<String> = files.iter().filter(|p| p.extension().is_some_and(|x| x == "ts")).map(|p| format!("{p:?}")).collect();
        // ESM check
        std::fs::write(out.join("package.json"), r#"{"type":"module"}"#).unwrap();
        std::fs::write(
            out.join("tsconfig.json"),
            format!(
                r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext", "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true, "skipLibCheck": true, "types": []}}, "files": [{}]}}"#,
                list.join(", ")
            ),
        )
        .unwrap();
        ok(&Command::new(&tsc).args(["-p", "tsconfig.json"]).current_dir(&out).output().unwrap(), &format!("tsc esm, {}", run.0));
        // CommonJS check
        std::fs::write(out.join("package.json"), r#"{"private":true}"#).unwrap();
        std::fs::write(
            out.join("tsconfig.cjs.json"),
            format!(
                r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "commonjs", "moduleResolution": "node10", "ignoreDeprecations": "6.0", "esModuleInterop": true, "lib": ["es2022", "dom"], "skipLibCheck": true, "types": []}}, "files": [{}]}}"#,
                list.join(", ")
            ),
        )
        .unwrap();
        ok(&Command::new(&tsc).args(["-p", "tsconfig.cjs.json"]).current_dir(&out).output().unwrap(), &format!("tsc cjs, {}", run.0));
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
    for (run, source) in sources(Lang::Python, &Sdk::default()) {
        let out = dir.join(run.0);
        let files = generate(&source, Lang::Python, run, Sdk::default(), &out);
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
    let path = Sdk::Path(sdk.display().to_string());
    for (run, source) in sources(Lang::Rust, &path) {
        let out = dir.join(run.0);
        generate(&source, Lang::Rust, run, path.clone(), &out);
        let check = |offline: bool| {
            let mut c = Command::new(env!("CARGO"));
            c.args(["check", "-q"]).current_dir(&out).env("CARGO_TARGET_DIR", &target).env("RUSTFLAGS", "-D warnings");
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
