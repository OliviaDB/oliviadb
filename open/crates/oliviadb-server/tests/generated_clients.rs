// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Generated clients (`oliviadb_schema::codegen`) against a live server: the `teller` and
//! `kyc_agent` profiles of `spec/schema/examples/bank.olv`, generated in Rust and in
//! TypeScript, built (Rust: `cargo`, clippy-clean; TypeScript: `tsc --strict` with a pinned
//! TypeScript through `npx`) and run against this crate's server loaded with the data
//! below (as tests/bank.rs loads it). The programs in tests/generated/ hold the expected
//! values, worked out by hand. What a profile does not grant must not compile
//! (tests/generated/bad_update.rs, types.ts).
//!
//! Rust: the generated crates are built on the Rust SDK (crate `oliviadb` of the oliviadb-rust
//! repository, their runtime) in `target/generated-clients`, offline when the crates are
//! cached (else cargo fetches them), and their dependencies pass tools/licenses.py. The
//! SDK is found at OLIVIADB_RUST_SDK (the crate's directory) or in
//! `$OLIVIADB_REPOS/oliviadb-rust/oliviadb` (OLIVIADB_REPOS default: `..` beside this
//! repository); without it the Rust part says so on stderr and is skipped, unless
//! OLIVIADB_REQUIRE_CLIENTS=1 makes that a failure. TypeScript needs `node` (and `npx` with typescript 5.9.3 for the
//! type check); without them the test says so on stderr and skips that part.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

const LOADER: &str = r#"
profile loader for service "loader" {
  get    Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Account/{n}/Txn
  insert Customer/{id}/Card
  insert Merchant
}
"#;

const T1: &str = "2026-11-30T08:00:00.000000Z";
const T2: &str = "2026-12-01T09:30:00.000000Z";
const TYPESCRIPT: &str = "typescript@5.9.3";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn bank() -> String {
    std::fs::read_to_string(root().join("spec/schema/examples/bank.olv")).unwrap()
}

fn key(k: &str, principal: &str, attrs: &[(&str, &str)], profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "bank".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
    }
}

fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = std::net::TcpStream::connect(a).unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

/// A server with the bank example and its data; the version before the generated
/// programs run.
struct Bank {
    _rt: tokio::runtime::Runtime,
    url: String,
    before: String,
    dir: PathBuf,
}

impl Drop for Bank {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(tag: &str) -> Bank {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-genclients-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mem = Arc::new(Memory::open(Config::new(dir.join("data"), [5u8; 32])).unwrap());
    let schema = oliviadb_schema::load(&format!("{}{LOADER}", bank())).unwrap();
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", &[], vec![Profile::Read, Profile::Memory]),
            key("k-teller", "teller-ui", &[("branch", "B1")], vec![Profile::Read, Profile::Memory]),
            key("k-kyc", "kyc", &[("branches", "B1,B2")], vec![Profile::Read, Profile::Memory]),
        ],
    };
    let app =
        Arc::new(App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let a = l.local_addr().unwrap();
    rt.spawn(oliviadb_server::serve(app, l, None));
    let ins = |p: &str, f: Value| {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/{p}"), "k-loader", Some(json!({"fields": f})));
        assert_eq!(st, 201, "{p}: {v}");
    };
    ins("Merchant/M1", json!({"name": "Coffee Roasters", "mcc": "5812"}));
    ins("Merchant/M2", json!({"name": "Book Store", "mcc": "5942"}));
    ins("Customer/C1", json!({"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"}));
    ins("Customer/C2", json!({"name": "Bo Corp", "tax_id": "DE987654321", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"}));
    ins("Customer/C3", json!({"name": "Cy Nobody", "tax_id": "1", "branch": "B3", "kind": "retail", "birth_date": "1990-01-01"}));
    // "C 4/x", percent-encoded by hand: a space is %20, a slash %2F.
    ins("Customer/C%204%2Fx", json!({"name": "Di Slash", "tax_id": "4", "branch": "B1", "kind": "retail", "birth_date": "2000-02-29"}));
    ins("Customer/C1/Account/A1", json!({"currency": "EUR", "balance": "100", "status": "open"}));
    ins("Customer/C2/Account/A9", json!({"currency": "USD", "balance": "5.5", "status": "open"}));
    for (t, amount, m, note) in [(T1, "-4.50", "M1", "flat white"), (T1, "-3", "M1", "espresso"), (T2, "-12", "M2", "novel")] {
        ins(&format!("Customer/C1/Account/A1/Txn/{t},1"), json!({"amount": amount, "merchant": m, "note": note}));
    }
    ins("Customer/C1/Card/4111111111111111", json!({"account": "A1"}));
    ins("Customer/C2/Card/5500000000000004", json!({"account": "A9"}));
    let (st, v) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-loader", None);
    assert_eq!(st, 200, "{v}");
    let before = v["version"].as_str().map(String::from).unwrap_or_else(|| v["version"].to_string());
    Bank { _rt: rt, url: format!("http://{a}"), before, dir }
}

fn generate(profile: &str, lang: oliviadb_schema::codegen::Lang, out: &Path, sdk: Option<&Path>) -> String {
    let sc = oliviadb_schema::load(&bank()).unwrap();
    let mut opts = oliviadb_schema::codegen::Options::default();
    if let Some(d) = sdk {
        opts.sdk = oliviadb_schema::codegen::Sdk::Path(d.display().to_string());
    }
    let mut all = String::new();
    for (rel, text) in oliviadb_schema::codegen::generate_with(&sc, profile, lang, &opts).unwrap() {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, &text).unwrap();
        all += &text;
    }
    all
}

fn output(c: &mut Command, what: &str) -> std::process::Output {
    c.output().unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn ok(o: &std::process::Output, what: &str) {
    assert!(o.status.success(), "{what} failed:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/generated").join(name)
}

/// `cargo <args>` in `dir` into the shared target directory: offline first (the crates
/// are usually cached), then fetching.
fn cargo(dir: &Path, args: &[&str]) -> std::process::Output {
    let run = |offline: bool| {
        let mut c = Command::new(env!("CARGO"));
        c.args(args).current_dir(dir).env("CARGO_TARGET_DIR", root().join("target/generated-clients")).env_remove("RUSTFLAGS");
        if offline {
            c.arg("--offline");
        }
        output(&mut c, "cargo")
    };
    let o = run(true);
    if o.status.success() || !String::from_utf8_lossy(&o.stderr).contains("offline") {
        return o;
    }
    run(false)
}

/// A crate that runs `main` (and has `bad` beside it) on the generated client crate.
fn runner(dir: &Path, name: &str, client: &str, main: &str, bad: Option<&str>) -> PathBuf {
    let d = dir.join(name);
    std::fs::create_dir_all(d.join("src/bin")).unwrap();
    std::fs::write(
        d.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\n{client} = {{ path = \"../{client}\", features = [\"http\"] }}\n"
        ),
    )
    .unwrap();
    std::fs::copy(fixture(main), d.join("src/main.rs")).unwrap();
    if let Some(b) = bad {
        std::fs::copy(fixture(b), d.join("src/bin/bad.rs")).unwrap();
    }
    d
}

/// The Rust SDK's crate directory, when it is here.
fn rust_sdk() -> Option<PathBuf> {
    let d = match std::env::var("OLIVIADB_RUST_SDK") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => std::env::var("OLIVIADB_REPOS").map(PathBuf::from).unwrap_or_else(|_| root().join("..")).join("oliviadb-rust/oliviadb"),
    };
    if d.join("Cargo.toml").is_file() {
        return Some(d.canonicalize().unwrap());
    }
    assert!(
        std::env::var("OLIVIADB_REQUIRE_CLIENTS").as_deref() != Ok("1"),
        "OLIVIADB_REQUIRE_CLIENTS=1 and the Rust SDK is not at {} (OLIVIADB_RUST_SDK)",
        d.display()
    );
    eprintln!("the Rust SDK is not at {} (OLIVIADB_RUST_SDK, OLIVIADB_REPOS): the generated Rust clients are NOT built", d.display());
    None
}

#[test]
fn rust_clients_of_the_bank_profiles() {
    let Some(sdk) = rust_sdk() else { return };
    let bank = start("rust");
    let dir = bank.dir.join("rust");
    let teller = generate("teller", oliviadb_schema::codegen::Lang::Rust, &dir.join("bank-teller-client"), Some(&sdk));
    let kyc = generate("kyc_agent", oliviadb_schema::codegen::Lang::Rust, &dir.join("bank-kyc-agent-client"), Some(&sdk));
    assert!(teller.contains("pub use oliviadb::typed::*;"));
    assert!(teller.contains("pub fn update_customer_account(&self, id: &str, n: &str, fields: &AccountPatch)"));
    assert!(!kyc.contains("fn insert_"), "propose is no method");
    let rt = runner(&dir, "run-teller", "bank-teller-client", "teller.rs", Some("bad_update.rs"));
    let rk = runner(&dir, "run-kyc", "bank-kyc-agent-client", "kyc.rs", None);
    for (d, bin) in [(&rt, "run-teller"), (&rk, "run-kyc")] {
        ok(&cargo(d, &["clippy", "--bin", bin, "--", "-D", "warnings"]), &format!("cargo clippy {bin}"));
        ok(&cargo(d, &["build", "--bin", bin]), &format!("cargo build {bin}"));
    }
    // What the profile does not grant does not compile.
    let o = cargo(&rt, &["check", "--bin", "bad"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("balance"), "bad_update.rs must not compile:\n{err}");
    // The dependencies' licences.
    if Command::new("python3").arg("--version").stdout(Stdio::null()).status().is_ok_and(|s| s.success()) {
        let o = output(Command::new("python3").arg(root().join("tools/licenses.py")).arg("--manifest-path").arg(rt.join("Cargo.toml")), "licences");
        ok(&o, "tools/licenses.py on the generated client");
    } else {
        eprintln!("python3 not found: the generated client's licences not checked");
    }
    for (bin, k) in [("run-teller", "k-teller"), ("run-kyc", "k-kyc")] {
        let exe = root().join("target/generated-clients/debug").join(bin);
        let o = output(Command::new(&exe).env("OLIVIADB_URL", &bank.url).env("OLIVIADB_KEY", k).env("OLIVIADB_BEFORE", &bank.before), bin);
        ok(&o, bin);
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
}

fn have(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

#[test]
fn typescript_clients_of_the_bank_profiles() {
    if !have("node", &["--version"]) {
        eprintln!("node not found: the generated TypeScript clients are NOT tested");
        return;
    }
    let bank = start("ts");
    let dir = bank.dir.join("ts");
    generate("teller", oliviadb_schema::codegen::Lang::Ts, &dir.join("teller"), None);
    generate("kyc_agent", oliviadb_schema::codegen::Lang::Ts, &dir.join("kyc_agent"), None);
    for f in ["teller.ts", "kyc.ts", "types.ts"] {
        std::fs::copy(fixture(f), dir.join(f)).unwrap();
    }
    std::fs::write(dir.join("package.json"), "{\"type\": \"module\", \"private\": true}\n").unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions": {"strict": true, "noEmit": true, "target": "es2022", "module": "esnext", "moduleResolution": "bundler",
 "lib": ["es2022", "dom"], "allowImportingTsExtensions": true, "verbatimModuleSyntax": true, "erasableSyntaxOnly": true, "skipLibCheck": true},
 "files": ["teller.ts", "kyc.ts", "types.ts"]}"#,
    )
    .unwrap();
    // The type check, with a pinned TypeScript (from npx's cache when it has it).
    let tsc = |offline: bool| {
        let mut c = Command::new("npx");
        if offline {
            c.arg("--offline");
        }
        c.args(["-y", "-p", TYPESCRIPT, "tsc", "-p", "tsconfig.json"]).current_dir(&dir);
        c.output()
    };
    match tsc(true).ok().filter(|o| o.status.success() || !String::from_utf8_lossy(&o.stdout).is_empty()).or_else(|| tsc(false).ok()) {
        Some(o) if o.status.success() => eprintln!("tsc ({TYPESCRIPT}): the generated clients and the programs type-check"),
        Some(o) if !String::from_utf8_lossy(&o.stdout).is_empty() => {
            panic!("tsc found errors:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
        }
        _ => eprintln!("npx with {TYPESCRIPT} not available: the generated TypeScript is NOT type-checked (it still runs)"),
    }
    for (prog, k) in [("teller.ts", "k-teller"), ("kyc.ts", "k-kyc")] {
        let o = output(
            Command::new("node").arg(prog).current_dir(&dir).env("OLIVIADB_URL", &bank.url).env("OLIVIADB_KEY", k).env("OLIVIADB_BEFORE", &bank.before),
            prog,
        );
        ok(&o, &format!("node {prog}"));
        eprint!("{}", String::from_utf8_lossy(&o.stdout));
    }
}
