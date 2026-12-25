// SPDX-License-Identifier: Apache-2.0
//! Typed models and queries in Python (`spec/sdk-dsl.md`, `oliviadb_schema::codegen::dsl`)
//! against a live server: `spec/schema/examples/bank.olv` generated whole and for its `teller`
//! profile, on the Python SDK's `oliviadb.dsl` runtime, checked with `mypy --strict`, and the
//! programs in tests/dsl/*.py run against this crate's server (HTTP and the native protocol)
//! loaded with the data of tests/dsl_server. Their expected values are worked out by hand from
//! that data (the same as the Rust programs'). What a profile does not grant, and a key of the
//! wrong type, must not type-check (tests/dsl/bad_*.py). Code generated from the next version of
//! the schema reads nodes the older one wrote, by field number, on a server restarted with the
//! next version (evolve.py); code generated from a conflicting version reads with
//! SchemaMismatchError naming the field (mismatch.py).
//!
//! The SDK is the directory of the `oliviadb` distribution (its `src/` is put on PYTHONPATH):
//! OLIVIADB_PY_SDK, or `$OLIVIADB_REPOS/oliviadb-python/oliviadb-client`; mypy is OLIVIADB_MYPY,
//! or the SDK repository's lint environment (`.venvs/lint/bin/mypy`, made by its check.sh).
//! Without them the test says so and is skipped, unless OLIVIADB_REQUIRE_CLIENTS=1.

mod dsl_server;

use dsl_server::{
    COND, OPTIONAL, STOCK, bank, bank_conflict, bank_next, doc_examples, example_variables, root, start, start_cond, start_evolved, start_optional,
    start_profiles, start_stock,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn py_sdk() -> Option<(PathBuf, PathBuf)> {
    let d = match std::env::var("OLIVIADB_PY_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root().join("..")).join("oliviadb-python/oliviadb-client"),
    };
    let mypy = match std::env::var("OLIVIADB_MYPY") {
        Ok(m) if !m.is_empty() => PathBuf::from(m),
        _ => d.join("../.venvs/lint/bin/mypy"),
    };
    let python = Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success());
    if python && d.join("src/oliviadb/dsl.py").is_file() && mypy.is_file() {
        return Some((d.join("src").canonicalize().unwrap(), mypy));
    }
    let why = format!(
        "python3, the Python SDK with oliviadb.dsl at {} (OLIVIADB_PY_SDK, OLIVIADB_REPOS) and mypy at {} (OLIVIADB_MYPY)",
        d.display(),
        mypy.display()
    );
    assert!(std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"), "OLIVIADB_REQUIRE_CLIENTS=1 and not found: {why}");
    eprintln!("not found: {why}: the typed Python code is NOT tested");
    None
}

fn generate(schema: &str, profile: Option<&str>, out: &Path, package: &str) {
    let sc = oliviadb_schema::load(schema).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: profile.map(String::from), ..Default::default() };
    for (rel, text) in oliviadb_schema::codegen::dsl::generate(&sc, oliviadb_schema::codegen::Lang::Python, &opts).unwrap() {
        // The package under the name the programs import.
        let rel = rel.split_once('/').map(|(_, f)| format!("{package}/{f}")).unwrap();
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
    }
}

fn ok(o: &Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn mypy(mypy: &Path, sdk: &Path, dir: &Path, files: &[&str]) -> Output {
    Command::new(mypy).args(["--strict", "--no-incremental", "--cache-dir", "/dev/null"]).args(files).current_dir(dir).env("MYPYPATH", sdk).output().unwrap()
}

fn package_source(dir: &Path) -> String {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "py"))
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect()
}

fn examples_program(source: &str) -> String {
    let examples = doc_examples(source);
    assert!(examples.iter().any(|e| e.contains(".of(")) && examples.iter().any(|e| e.starts_with("db.search(")), "{examples:?}");
    let types: Vec<String> = source
        .lines()
        .filter_map(|l| l.strip_prefix("class "))
        .map(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap().to_string())
        .collect();
    let args: Vec<String> = example_variables(&examples, &types)
        .into_iter()
        .map(|(v, t, is_ref)| if is_ref { format!("{v}: Ref[{t}]") } else { format!("{v}: {t}Path") })
        .collect();
    let body: String = examples.iter().map(|e| format!("    print({e})\n")).collect();
    format!("from bank import *\nfrom oliviadb.dsl import Ref\n\n\ndef examples(db: Db, {}) -> None:\n{body}", args.join(", "))
}

#[test]
fn typed_python_code_of_the_bank_example() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let b = start("python");
    let dir = b.dir.join("python");
    std::fs::create_dir_all(&dir).unwrap();
    generate(&bank(), None, &dir, "bank");
    generate(&bank(), Some("teller"), &dir, "bank_teller");
    generate(&bank(), Some("kyc_agent"), &dir, "bank_kyc_agent");
    generate(&bank_next(), None, &dir, "bank_next");
    generate(&bank_conflict(), None, &dir, "bank_conflict");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    for f in ["bank", "mismatch", "evolve", "teller", "kyc", "bad_update", "bad_delete", "bad_tree", "bad_key"] {
        std::fs::copy(src.join(format!("{f}.py")), dir.join(format!("prog_{f}.py"))).unwrap();
    }
    // OliviaDB/oliviadb#358: the examples in the generated docstrings type-check.
    std::fs::write(dir.join("prog_examples.py"), examples_program(&package_source(&dir.join("bank")))).unwrap();
    ok(&mypy(&mypy_bin, &sdk, &dir, &["bank", "prog_examples.py"]), "mypy of the doc examples");
    // The generated packages and the programs type-check.
    ok(
        &mypy(
            &mypy_bin,
            &sdk,
            &dir,
            &[
                "bank",
                "bank_teller",
                "bank_kyc_agent",
                "bank_next",
                "bank_conflict",
                "prog_bank.py",
                "prog_mismatch.py",
                "prog_evolve.py",
                "prog_teller.py",
                "prog_kyc.py",
            ],
        ),
        "mypy",
    );
    let path = format!("{}:{}", sdk.display(), dir.display());
    for prog in ["prog_bank.py", "prog_mismatch.py"] {
        let o = Command::new("python3")
            .arg(prog)
            .current_dir(&dir)
            .env("PYTHONPATH", &path)
            .env("OLIVIADB_URL", &b.url)
            .env("OLIVIADB_NATIVE_ADDR", &b.native)
            .env("OLIVIADB_KEY", "k-ops")
            .output()
            .unwrap();
        ok(&o, &format!("python3 {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // The next version's code on the server restarted with the next version.
    let eb = start_evolved("python-evolved");
    let o = Command::new("python3")
        .arg("prog_evolve.py")
        .current_dir(&dir)
        .env("PYTHONPATH", &path)
        .env("OLIVIADB_URL", &eb.url)
        .env("OLIVIADB_NATIVE_ADDR", &eb.native)
        .env("OLIVIADB_KEY", "k-ops")
        .output()
        .unwrap();
    ok(&o, "python3 prog_evolve.py");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
    // The profiles' programs, on a server of their own: teller first, then kyc_agent.
    let pb = start_profiles("python-profiles");
    for (prog, k) in [("prog_teller.py", "k-teller"), ("prog_kyc.py", "k-kyc")] {
        let o = Command::new("python3")
            .arg(prog)
            .current_dir(&dir)
            .env("PYTHONPATH", &path)
            .env("OLIVIADB_URL", &pb.url)
            .env("OLIVIADB_NATIVE_ADDR", &pb.native)
            .env("OLIVIADB_KEY", k)
            .env("OLIVIADB_BEFORE", &pb.before)
            .output()
            .unwrap();
        ok(&o, &format!("python3 {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
    // What the profile does not grant, and a key of the wrong type, do not type-check.
    for (prog, why) in [
        ("prog_bad_update.py", "Unexpected keyword argument \"add_balance\""),
        ("prog_bad_delete.py", "\"Deletable[Never]\""),
        ("prog_bad_tree.py", "No overload variant of \"get\""),
        ("prog_bad_key.py", "incompatible type \"int\"; expected \"str\""),
    ] {
        let o = mypy(&mypy_bin, &sdk, &dir, &[prog]);
        let err = String::from_utf8_lossy(&o.stdout);
        assert!(!o.status.success() && err.contains(why), "{prog} must not type-check ({why}):\n{err}");
    }
}

#[test]
fn typed_python_code_of_optional_fields() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let b = start_optional("python-optional");
    let dir = b.dir.join("python");
    std::fs::create_dir_all(&dir).unwrap();
    generate(OPTIONAL, None, &dir, "people");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    std::fs::copy(src.join("optional.py"), dir.join("prog_optional.py")).unwrap();
    ok(&mypy(&mypy_bin, &sdk, &dir, &["people", "prog_optional.py"]), "mypy");
    let o = Command::new("python3")
        .arg("prog_optional.py")
        .current_dir(&dir)
        .env("PYTHONPATH", format!("{}:{}", sdk.display(), dir.display()))
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-opt")
        .output()
        .unwrap();
    ok(&o, "python3 prog_optional.py");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn typed_python_code_of_sum_min_and_max() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let b = start_stock("python-stock");
    let dir = b.dir.join("python");
    std::fs::create_dir_all(&dir).unwrap();
    generate(STOCK, Some("stk"), &dir, "stock_stk");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    std::fs::copy(src.join("stock.py"), dir.join("prog_stock.py")).unwrap();
    // The generated `Shelf.Fields` and the program type-check (`--strict`); the masked field has no handle.
    ok(&mypy(&mypy_bin, &sdk, &dir, &["stock_stk", "prog_stock.py"]), "mypy");
    let generated = std::fs::read_to_string(dir.join("stock_stk/__init__.py")).unwrap();
    let fields = generated.split("    class Fields:").nth(1).unwrap().split("    @staticmethod").next().unwrap();
    assert!(fields.contains("count:") && fields.contains("price:") && !fields.contains("secret"), "{fields}");
    let o = Command::new("python3")
        .arg("prog_stock.py")
        .current_dir(&dir)
        .env("PYTHONPATH", format!("{}:{}", sdk.display(), dir.display()))
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-stk")
        .output()
        .unwrap();
    ok(&o, "python3 prog_stock.py");
    eprint!("{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn generated_conditions_in_python() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let b = start_cond("python-cond");
    let dir = b.dir.join("python");
    std::fs::create_dir_all(&dir).unwrap();
    generate(COND, Some("cnd"), &dir, "cond_app");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl");
    std::fs::copy(src.join("cond.py"), dir.join("prog_cond.py")).unwrap();
    ok(&mypy(&mypy_bin, &sdk, &dir, &["cond_app", "prog_cond.py"]), "mypy");
    let generated = std::fs::read_to_string(dir.join("cond_app/__init__.py")).unwrap();
    // `quiet` names a masked field: no value for it.
    assert!(generated.contains("FUNDS = \"funds\"") && !generated.contains("QUIET"), "{generated}");
    let o = Command::new("python3")
        .arg("prog_cond.py")
        .current_dir(&dir)
        .env("PYTHONPATH", format!("{}:{}", sdk.display(), dir.display()))
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_NATIVE_ADDR", &b.native)
        .env("OLIVIADB_KEY", "k-cond")
        .output()
        .unwrap();
    ok(&o, "python3 prog_cond.py");
    // API 2.
    generate_api2(oliviadb_schema::codegen::Lang::Python, &dir.join("cond_v2_app.py"));
    std::fs::copy(src.join("cond_v2.py"), dir.join("prog_cond_v2.py")).unwrap();
    ok(&mypy(&mypy_bin, &sdk, &dir, &["cond_v2_app.py", "prog_cond_v2.py"]), "mypy of API 2");
    let o = Command::new("python3")
        .arg("prog_cond_v2.py")
        .current_dir(&dir)
        .env("PYTHONPATH", format!("{}:{}", sdk.display(), dir.display()))
        .env("OLIVIADB_URL", &b.url)
        .env("OLIVIADB_KEY", "k-cond")
        .output()
        .unwrap();
    ok(&o, "python3 prog_cond_v2.py");
}

fn generate_api2(lang: oliviadb_schema::codegen::Lang, to: &Path) {
    let sc = oliviadb_schema::load(COND).unwrap();
    let opts = oliviadb_schema::codegen::dsl::DslOptions { profile: Some("cnd".into()), api: 2, ..Default::default() };
    let files = oliviadb_schema::codegen::dsl::generate(&sc, lang, &opts).unwrap();
    std::fs::write(to, &files[0].1).unwrap();
}

/// OliviaDB/oliviadb#355: the unit of several profiles type-checks, shares what the profiles read
/// alike, and keeps each profile's writes its own.
#[test]
fn typed_python_unit_of_several_profiles() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let dir = dsl_server::scratch("py-unit");
    dsl_server::write_unit(oliviadb_schema::codegen::Lang::Python, Default::default(), &dir);
    let head = "from bank import app, desk, report\nfrom oliviadb.dsl import Db\n\n\ndef use(a: Db, r: Db) -> None:\n";
    let program = |body: &str| format!("{head}{body}");
    std::fs::write(
        dir.join("good.py"),
        program(
            "    def name(c: app.Customer) -> str:\n        return c.name\n\n    c = a.get(app.CustomerPath.key(\"1\"))\n    \
             name(c)\n    name(r.get(report.CustomerPath.key(\"1\")))\n    name(a.get(desk.CustomerPath.key(\"1\")))\n    \
             a.update(app.CustomerPath.node(c), app.CustomerPatch(name=\"n\"))\n",
        ),
    )
    .unwrap();
    ok(&mypy(&mypy_bin, &sdk, &dir, &["bank", "good.py"]), "mypy of the unit");
    for (file, body) in [
        ("no_write.py", "    r.update(report.CustomerPath.key(\"1\"), app.CustomerPatch(name=\"n\"))\n"),
        ("other_patch.py", "    a.update(app.CustomerPath.key(\"1\"), desk.CustomerPatch(tax_id=\"1\"))\n"),
    ] {
        std::fs::write(dir.join(file), program(body)).unwrap();
        let o = mypy(&mypy_bin, &sdk, &dir, &[file]);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(!o.status.success() && out.lines().filter(|l| l.contains(": error:")).all(|l| l.starts_with(file)), "{file}: {out}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// OliviaDB/oliviadb#353: the generated listings against a server.
#[test]
fn typed_python_listings_against_a_server() {
    let Some((sdk, mypy_bin)) = py_sdk() else { return };
    let dir = dsl_server::scratch("py-listing");
    for profile in ["lister", "plain", "small"] {
        for api in [1, 2] {
            dsl_server::write_shop(oliviadb_schema::codegen::Lang::Python, Default::default(), profile, api, &dir);
        }
    }
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/listing.py"), dir.join("listing.py")).unwrap();
    ok(
        &mypy(&mypy_bin, &sdk, &dir, &["shop_lister", "shop_plain", "shop_lister_v2.py", "shop_plain_v2.py", "shop_small_v2.py", "listing.py"]),
        "mypy of the listings",
    );
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dsl/bad_v2_total.py"), dir.join("bad_v2_total.py")).unwrap();
    let o = mypy(&mypy_bin, &sdk, &dir, &["shop_lister_v2.py", "bad_v2_total.py"]);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(!o.status.success() && text.contains("Found 1 error") && text.contains("bad_v2_total.py") && text.contains("to \"sum\""), "{text}");
    let server = dsl_server::start_listing("py-listing");
    let path = format!("{}:{}", dir.display(), sdk.display());
    let writer = dsl_server::Transfers::start(&server);
    let o = Command::new("python3")
        .arg("listing.py")
        .current_dir(&dir)
        .env("PYTHONPATH", &path)
        .env("OLIVIADB_URL", &server.url)
        .env("OLIVIADB_NATIVE_ADDR", &server.native)
        .output()
        .unwrap();
    assert!(writer.stop() > 0);
    ok(&o, "python3 listing.py");
    std::fs::remove_dir_all(&dir).unwrap();
}
