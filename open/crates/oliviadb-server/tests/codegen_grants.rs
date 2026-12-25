// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#355 for API 2 (`spec/sdk-dsl.md` 3): with code generated for a profile, a write the profile
//! does not grant does not compile (the server refuses it as well). For each language a program of the granted
//! writes compiles, and a program of the same writes under a profile without them fails, naming the operation and
//! the node type. The schema and programs are in `tests/grants_355/`.
//!
//! The SDKs are found as in the other codegen tests (OLIVIADB_RUST_SDK, ... or OLIVIADB_REPOS); without one its
//! test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

use oliviadb_schema::codegen::dsl::{DslOptions, generate};
use oliviadb_schema::codegen::{Lang, Sdk};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/grants_355")
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-grants-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The SDK directory `var` or `$OLIVIADB_REPOS/<repo>` names, when `marker` is in it.
fn sdk(var: &str, repo: &str, marker: &str) -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let d = match std::env::var(var) {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or(root).join(repo),
    };
    if d.join(marker).exists() {
        return Some(d.canonicalize().unwrap());
    }
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and no SDK at {}", d.display());
    eprintln!("no SDK at {}: the API 2 grant markers of {repo} are NOT tested", d.display());
    None
}

fn write(lang: Lang, profile: &str, sdk: Sdk, package: Option<&str>, out: &Path, edit: impl Fn(&str, String) -> String) {
    let sc = oliviadb_schema::load(&std::fs::read_to_string(fixtures().join("grants.olv")).unwrap()).unwrap();
    let opts = DslOptions { profile: Some(profile.into()), api: 2, sdk, package: package.map(Into::into), ..Default::default() };
    for (rel, text) in generate(&sc, lang, &opts).unwrap() {
        let p = out.join(&rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, edit(&rel, text)).unwrap();
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The refused program fails, and each message is in what the compiler says.
fn refused(o: &Output, why: &[&str]) {
    let t = text(o);
    assert!(!o.status.success(), "must not compile:\n{t}");
    for w in why {
        assert!(t.contains(w), "`{w}` in:\n{t}");
    }
}

#[test]
fn rust_writes_compile_only_when_granted() {
    let Some(sdk) = sdk("OLIVIADB_RUST_SDK", "oliviadb-rust/oliviadb", "src/v2/db.rs") else { return };
    let dir = scratch("rust");
    for profile in ["some", "more"] {
        let name = format!("grants-{profile}");
        write(Lang::Rust, profile, Sdk::Path(sdk.display().to_string()), None, &dir.join(&name), |rel, mut t| {
            if rel == "Cargo.toml" {
                t = t.replacen(&t.lines().nth(1).unwrap().to_string(), &format!("name = \"{name}\""), 1);
            }
            t
        });
    }
    let run = dir.join("run");
    std::fs::create_dir_all(run.join("src/bin")).unwrap();
    std::fs::write(
        run.join("Cargo.toml"),
        format!(
            "[package]\nname = \"grants-run\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\n\
             grants-some = {{ path = \"../grants-some\" }}\ngrants-more = {{ path = \"../grants-more\" }}\noliviadb = {{ path = {:?} }}\n",
            sdk.display().to_string()
        ),
    )
    .unwrap();
    std::fs::copy(fixtures().join("granted.rs"), run.join("src/bin/granted.rs")).unwrap();
    std::fs::copy(fixtures().join("refused.rs"), run.join("src/bin/refused.rs")).unwrap();
    let check = |bin: &str| {
        Command::new(env!("CARGO"))
            .args(["check", "--quiet", "--bin", bin])
            .current_dir(&run)
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .env_remove("RUSTFLAGS")
            .output()
            .unwrap()
    };
    let o = check("granted");
    assert!(o.status.success(), "the granted writes:\n{}", text(&o));
    refused(
        &check("refused"),
        &[
            "the profile grants no insert of `ItemKey`",
            "the profile grants no update of `ItemKey`",
            "the profile grants no delete of `ItemKey`",
            "the profile grants no delete of `ShopKey`",
        ],
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn typescript_writes_compile_only_when_granted() {
    let Some(sdk) = sdk("OLIVIADB_JS_SDK", "oliviadb-js/oliviadb-client", "dist/v2.js") else { return };
    let tsc = sdk.join("../node_modules/.bin/tsc").canonicalize().unwrap();
    let dir = scratch("ts");
    std::fs::create_dir_all(dir.join("node_modules/@olivia-db")).unwrap();
    symlink_dir(&sdk, &dir.join("node_modules/@olivia-db/client"));
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    for profile in ["some", "more"] {
        write(Lang::Ts, profile, Sdk::default(), None, &dir.join(profile), |_, t| t);
        let file = std::fs::read_dir(dir.join(profile)).unwrap().next().unwrap().unwrap().path();
        std::fs::rename(file, dir.join(format!("{profile}.ts"))).unwrap();
    }
    for f in ["granted.ts", "refused.ts"] {
        std::fs::copy(fixtures().join(f), dir.join(f)).unwrap();
    }
    let check = |file: &str| {
        std::fs::write(
            dir.join("tsconfig.json"),
            format!(
                r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext",
 "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true,
 "exactOptionalPropertyTypes": true, "skipLibCheck": true, "types": []}}, "files": ["{file}"]}}"#
            ),
        )
        .unwrap();
        Command::new(&tsc).args(["-p", "tsconfig.json", "--pretty", "false"]).current_dir(&dir).output().unwrap()
    };
    let o = check("granted.ts");
    assert!(o.status.success(), "the granted writes:\n{}", text(&o));
    let o = check("refused.ts");
    refused(
        &o,
        &[
            "Property '[canInsert]' is missing in type 'ItemKeyAt' but required in type 'CanInsert'",
            "Property '[canUpdate]' is missing in type 'ItemKeyAt' but required in type 'CanUpdate'",
            "Property '[canDelete]' is missing in type 'ItemKeyAt' but required in type 'CanDelete'",
            "Property '[canDelete]' is missing in type 'ShopKeyAt' but required in type 'CanDelete'",
        ],
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn python_writes_type_check_only_when_granted() {
    let Some(sdk) = sdk("OLIVIADB_PY_SDK", "oliviadb-python/oliviadb-client", "src/oliviadb/v2.py") else { return };
    let mypy = match std::env::var("OLIVIADB_MYPY") {
        Ok(m) if !m.is_empty() => PathBuf::from(m),
        _ => sdk.join("../.venvs/lint/bin/mypy"),
    };
    let dir = scratch("python");
    for profile in ["some", "more"] {
        write(Lang::Python, profile, Sdk::default(), None, &dir.join(profile), |_, t| t);
        let file = std::fs::read_dir(dir.join(profile)).unwrap().next().unwrap().unwrap().path();
        std::fs::rename(file, dir.join(format!("{profile}.py"))).unwrap();
    }
    for f in ["granted.py", "refused.py"] {
        std::fs::copy(fixtures().join(f), dir.join(f)).unwrap();
    }
    let check =
        |file: &str| Command::new(&mypy).args(["--strict", "--no-incremental", file]).env("MYPYPATH", sdk.join("src")).current_dir(&dir).output().unwrap();
    let o = check("granted.py");
    assert!(o.status.success(), "the granted writes:\n{}", text(&o));
    refused(
        &check("refused.py"),
        &[
            "\"insert\" of \"Txn\" has incompatible type \"ItemKey\"; expected \"*tuple[*tuple[Any, ...], CanInsert]\"",
            "\"update\" of \"Txn\" has incompatible type \"ItemKey\"; expected \"*tuple[*tuple[Any, ...], CanUpdate]\"",
            "\"delete\" of \"Txn\" has incompatible type \"ItemKey\"; expected \"*tuple[*tuple[Any, ...], CanDelete]\"",
            "\"delete\" of \"Txn\" has incompatible type \"ShopKey\"",
            "\"insert_auto\" of \"Txn\" has incompatible type \"type[ItemKey]\"",
            "\"delete\" of \"Db\" has incompatible type \"ItemKey\"",
        ],
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn java_writes_compile_only_when_granted() {
    let Some(sdk) = sdk("OLIVIADB_JAVA_SDK", "oliviadb-java/oliviadb-client", "target/classes/com/oliviadb/client/v2/Keys.class") else { return };
    let dir = scratch("java");
    let deps = dir.join("classpath.txt");
    let built = |offline: bool| {
        let mut c = Command::new("mvn");
        c.args(["-q", "dependency:build-classpath", "-Dmdep.includeScope=runtime"]).arg(format!("-Dmdep.outputFile={}", deps.display())).current_dir(&sdk);
        if offline {
            c.arg("-o");
        }
        c.output().is_ok_and(|o| o.status.success())
    };
    assert!(built(true) || built(false), "mvn dependency:build-classpath in {}", sdk.display());
    let cp = format!("{}:{}", sdk.join("target/classes").display(), std::fs::read_to_string(&deps).unwrap().trim());
    let javac = std::env::var("JAVA_HOME").map(|h| PathBuf::from(h).join("bin/javac")).unwrap_or_else(|_| PathBuf::from("javac"));
    let check = |profile: &str, program: &str| {
        let src = dir.join(profile);
        write(Lang::Java, profile, Sdk::default(), None, &src, |_, t| t);
        std::fs::copy(fixtures().join(program), src.join(program)).unwrap();
        let mut files = vec![];
        java_files(&src, &mut files);
        Command::new(&javac).args(["--release", "17", "-Xlint:none", "-d"]).arg(dir.join("out")).arg("-cp").arg(&cp).args(&files).output().unwrap()
    };
    let o = check("more", "Granted.java");
    assert!(o.status.success(), "the granted writes:\n{}", text(&o));
    refused(
        &check("some", "Refused.java"),
        &[
            "Refused.java:14: error",
            "Refused.java:15: error",
            "Refused.java:16: error",
            "Refused.java:17: error",
            "Refused.java:18: error",
            "bounds: CanInsert,NodeKey",
            "bounds: CanUpdate,NodeKey",
            "bounds: CanDelete,NodeKey",
            "lower bounds: ItemKey",
            "lower bounds: ShopKey",
        ],
    );
    let _ = std::fs::remove_dir_all(&dir);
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

/// A directory symlink (Windows: `symlink_dir`, which needs developer mode or the privilege the CI runner has).
fn symlink_dir(src: &Path, dst: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(src, dst).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(src, dst).unwrap();
}
