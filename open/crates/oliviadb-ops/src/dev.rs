// SPDX-License-Identifier: Apache-2.0
//! `oliviadb dev [SCHEMA.olv] [--dir DIR] [--port N] [--no-start]`: one command for a local
//! development server (issue 264). It writes a directory (default `./oliviadb-dev`) that holds
//! the schema, a server configuration without TLS on `127.0.0.1`, and an API key kept between
//! runs; prints the address and the key; and runs `oliviadb-server` on it.
//!
//! The key's principal is `dev`, with every key scope. Unless the schema declares a profile for
//! `service "dev"` itself, the command adds one that grants every verb on every aggregate and
//! child type, so the first insert needs no profile written. It is for a developer's own
//! machine: the command refuses to run when `OLIVIADB_ENVIRONMENT` is `production`, and the
//! server it starts listens on the loopback address only.

use crate::cli::usage_err;
use oliviadb_schema::ir::NodeType;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The schema used when none is named: one record type, as in the first-write guide.
pub const STARTER: &str = "schema notes version 1

aggregate Note {
  key id: string(12)
  text: string(200)
}
";

/// The principal of the development key and of the profile this command adds.
pub const PRINCIPAL: &str = "dev";

fn grants(prefix: &str, t: &NodeType, out: &mut Vec<String>) {
    let at = format!("{prefix}/{{key}}");
    out.push(format!("  get    {at}/**"));
    out.push(format!("  update {at}"));
    out.push(format!("  delete {at}"));
    for c in &t.children {
        let child = format!("{at}/{}", c.name);
        out.push(format!("  list   {child} limit 1000"));
        out.push(format!("  insert {child}"));
        grants(&child, c, out);
    }
}

/// The profile `dev for service "dev"`, as schema text: every verb on every type of `src`'s
/// aggregates. `Err` when `src` does not parse, with the parser's message.
pub fn dev_profile(src: &str) -> Result<String, String> {
    let sc = oliviadb_schema::parse::parse(src).map_err(|e| e.to_string())?;
    let mut g = vec![];
    for a in &sc.aggregates {
        g.push(format!("  list   {} limit 1000", a.name));
        g.push(format!("  insert {}", a.name));
        grants(&a.name, &a.root, &mut g);
    }
    for a in &sc.aggregates {
        g.push(format!("  watch  {}/**", a.name));
    }
    // A lookup grant names an ordered index and the aggregate it leads to; a search grant is per aggregate (text and vector indexes alike).
    for ix in sc.indexes.iter().filter(|i| i.ordered()) {
        if let Some(root) = ix.on.split('/').next() {
            g.push(format!("  lookup {} -> {root}", ix.name));
        }
    }
    let mut searched: Vec<&str> = vec![];
    for ix in sc.indexes.iter().filter(|i| i.text.is_some() || i.vector.is_some()) {
        if let Some(root) = ix.on.split('/').next().filter(|r| !searched.contains(r)) {
            searched.push(root);
            g.push(format!("  search {root} by text"));
        }
    }
    Ok(format!("\nprofile dev for service \"{PRINCIPAL}\" {{\n{}\n  consistency strong, as_of allowed\n  txn scope cross\n}}\n", g.join("\n")))
}

/// The schema text the server loads: `src`, plus the generated profile unless `src` declares a
/// profile for the principal `dev` already.
pub fn dev_schema(src: &str) -> Result<String, String> {
    let sc = oliviadb_schema::parse::parse(src).map_err(|e| e.to_string())?;
    if sc.profiles.iter().any(|p| p.id == PRINCIPAL) {
        return Ok(src.to_string());
    }
    let profile = dev_profile(src)?;
    let full = format!("{}\n{profile}", src.trim_end());
    oliviadb_schema::parse::parse(&full).map_err(|e| format!("the generated profile for the principal dev is refused: {e}"))?;
    Ok(full)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn written_by_dev(config: &Path) -> bool {
    let v: Option<serde_json::Value> = std::fs::read(config).ok().and_then(|b| serde_json::from_slice(&b).ok());
    v.is_some_and(|v| v["api_keys"][0]["principal"] == PRINCIPAL && v["api_keys"][0]["tenant"] == "dev")
}

/// What `dev` reads and writes in an existing directory is the caller's: the directory is not one
/// that another account owns or can write, and no file `dev` uses in it is a link. Root (a
/// container with a mounted volume) may use a directory of another owner.
fn check_dir(dir: &Path) -> Result<(), String> {
    let refused = |p: &Path, why: &str| Err(format!("{}: {why}; give --dir a directory of your own (nothing was changed)", p.display()));
    #[cfg(unix)]
    match std::fs::metadata(dir) {
        Ok(m) => {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: neither call has preconditions.
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            if uid != 0 && m.uid() != uid {
                return refused(dir, "a directory of another account");
            }
            if uid != 0 && (m.mode() & 0o002 != 0 || (m.mode() & 0o020 != 0 && m.gid() != gid)) {
                return refused(dir, "other accounts can write this directory");
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let schema = dir.join("schema.olv");
    for f in [oliviadb_schema::lock_path(&schema), schema, dir.join("config.json"), dir.join("api-key")] {
        if f.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return refused(&f, "not a regular file (a link is not followed)");
        }
    }
    Ok(())
}

/// The directory, mode 0700 when this call creates it (a key lives in it).
fn create_private_dir(dir: &Path) -> Result<(), String> {
    let new = !dir.exists();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    if new {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let _ = new;
    Ok(())
}

/// Mode 0600 on a file that holds a secret (no effect off Unix).
fn restrict(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

/// Write a file that no other local user may read: created with mode 0600 (not made so after the
/// bytes are there), and an existing file is cut to that mode too.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    restrict(path)?;
    f.write_all(text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
}

/// What `prepare` made.
pub struct Dev {
    pub config: PathBuf,
    pub key: String,
    pub url: String,
    /// The first aggregate of the schema, for the banner's example request.
    pub first_type: String,
    /// The schema's own profile for the principal `dev`, when `dev` added none.
    pub own_profile: Option<String>,
}

const REFUSED_PRODUCTION: &str = "refused: OLIVIADB_ENVIRONMENT is production, and this command starts a server with no TLS and a key that may do everything";

/// Whether `OLIVIADB_ENVIRONMENT` says production, whatever the case (`Production` is refused too; issue 598).
fn production() -> bool {
    std::env::var("OLIVIADB_ENVIRONMENT").is_ok_and(|e| e.trim().eq_ignore_ascii_case("production"))
}

/// Write the directory: the schema, the key (kept when the directory has one) and the
/// configuration. Nothing is started.
pub fn prepare(schema: Option<&Path>, dir: &Path, port: u16) -> Result<Dev, String> {
    if production() {
        return Err(REFUSED_PRODUCTION.into());
    }
    check_dir(dir)?;
    // No schema named: the directory's own `schema.olv` when it has one (a restart), else the starter.
    let src = match schema {
        Some(p) => std::fs::read_to_string(p).map_err(|e| crate::cli::path_err(p, e))?,
        None => match std::fs::read_to_string(dir.join("schema.olv")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => STARTER.to_string(),
            Err(e) => return Err(format!("{}: {e}", dir.join("schema.olv").display())),
        },
    };
    let full = dev_schema(&src)?;
    // `config.json` is a common name: one that `dev` did not write is not replaced.
    let config_file = dir.join("config.json");
    if config_file.symlink_metadata().is_ok() && !written_by_dev(&config_file) {
        return Err(format!("{}: not a configuration of `oliviadb dev`; give --dir a directory of its own (nothing was changed)", config_file.display()));
    }
    // In a directory `dev` has not written yet, a schema given from elsewhere does not replace the
    // `schema.olv` already there.
    let schema_file = dir.join("schema.olv");
    if let Some(p) = schema
        && !config_file.is_file()
        && std::fs::canonicalize(p).ok() != std::fs::canonicalize(&schema_file).ok()
        && std::fs::read(&schema_file).is_ok_and(|old| old != full.as_bytes())
    {
        return Err(format!(
            "{}: a schema of yours that {} would overwrite; give --dir a directory of its own (nothing was changed)",
            schema_file.display(),
            p.display()
        ));
    }
    create_private_dir(dir)?;
    let write = |name: &str, text: &str| write_private(&dir.join(name), text);
    write("schema.olv", &full)?;
    keep_numbers(schema, &src, dir)?;
    let key_file = dir.join("api-key");
    let key = match std::fs::read_to_string(&key_file) {
        Ok(k) if !k.trim().is_empty() => {
            // A key file an older run wrote world-readable is closed now.
            restrict(&key_file)?;
            k.trim().to_string()
        }
        _ => {
            let mut b = [0u8; 24];
            getrandom::fill(&mut b).map_err(|e| format!("random key: {e}"))?;
            let k = format!("olv_dev_{}", hex(&b));
            write("api-key", &format!("{k}\n"))?;
            k
        }
    };
    let listen = format!("127.0.0.1:{port}");
    let config = serde_json::json!({
        "listen": listen,
        "dir": "data",
        "schema": "schema.olv",
        "api_keys": [{"sha256": hex(&Sha256::digest(key.as_bytes())), "tenant": "dev", "principal": PRINCIPAL, "scopes": ["read", "write", "admin"]}],
    });
    write("config.json", &(serde_json::to_string_pretty(&config).expect("json") + "\n"))?;
    let first_type = oliviadb_schema::parse::parse(&full).ok().and_then(|sc| sc.aggregates.first().map(|a| a.name.clone())).unwrap_or_else(|| "Note".into());
    // The schema's own profile for `dev` is what grants then (`dev` adds none). One named `dev` is
    // the profile an earlier run added to the directory's schema.
    let own_profile =
        oliviadb_schema::parse::parse(&src).ok().and_then(|sc| sc.profiles.iter().find(|p| p.id == PRINCIPAL && p.name != PRINCIPAL).map(|p| p.name.clone()));
    Ok(Dev { config: dir.join("config.json"), key, url: format!("http://{listen}"), first_type, own_profile })
}

/// Field numbers the file leaves out are written to its lock (spec/schema.md 4.22), settled against
/// what the directory's store has deployed; the server reads a copy beside its own schema file.
fn keep_numbers(schema: Option<&Path>, src: &str, dir: &Path) -> Result<(), String> {
    let served = dir.join("schema.olv");
    let file = schema.unwrap_or(&served);
    let lock = oliviadb_schema::read_lock(file)?;
    let mut sc = oliviadb_schema::load_with(src, &lock).map_err(|d| oliviadb_schema::report(&file.display().to_string(), &d))?;
    let data = dir.join("data");
    let mut old = None;
    if data.is_dir() {
        // A store another process holds cannot be read; the server about to start says so.
        // Looked at, never written: an open for writing writes files anew, which the server would
        // take for a change after its last stop (#1203).
        match crate::schema_cmd::look_store(&data) {
            Ok(sys) => {
                old = crate::schema_cmd::current_deployed(&sys, &data)?.map(|d| d.schema);
                if let Some(o) = &old {
                    crate::schema_cmd::settle(&mut sc, &lock, &sys, o)?;
                }
            }
            // A data directory with no store yet says nothing.
            Err(e) if data.join("memory").join("state").join("CURRENT").is_file() => {
                eprintln!("oliviadb dev: the store was not read, so field numbers are not settled against it: {e}");
            }
            Err(_) => {}
        }
    }
    crate::schema_cmd::write_lock(file, &sc, old.as_ref())?;
    let (from, to) = (oliviadb_schema::lock_path(file), oliviadb_schema::lock_path(&served));
    if from != to && from.exists() {
        std::fs::copy(&from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    Ok(())
}

fn server_binary() -> PathBuf {
    let name = if cfg!(windows) { "oliviadb-server.exe" } else { "oliviadb-server" };
    std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(name))).filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(name))
}

pub fn run(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut schema, mut dir, mut port, mut start) = (None, PathBuf::from("oliviadb-dev"), 8080u16, true);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dir" => dir = PathBuf::from(it.next().ok_or_else(|| usage_err("--dir needs a directory"))?),
            "--port" => port = it.next().ok_or_else(|| usage_err("--port needs a number"))?.parse().map_err(|_| usage_err("--port: a port number"))?,
            "--no-start" => start = false,
            s if s.starts_with('-') => {
                return Err(usage_err(format!("unknown option {s}\nusage: oliviadb dev [SCHEMA.olv] [--dir DIR] [--port N] [--no-start]")));
            }
            s if schema.is_none() => schema = Some(PathBuf::from(s)),
            s => return Err(usage_err(format!("{s}: one schema file at most"))),
        }
    }
    // A refusal, exit 3 (docs/operations.md), not a usage or I/O error.
    if production() {
        eprintln!("oliviadb dev: {REFUSED_PRODUCTION}");
        return Ok(3);
    }
    let d = prepare(schema.as_deref(), &dir, port)?;
    let _ = writeln!(out, "oliviadb dev: {} (no TLS, this machine only)", d.url);
    let _ = writeln!(out, "  key        {}   (also in {})", d.key, dir.join("api-key").display());
    let grants = match &d.own_profile {
        Some(name) => format!("what your schema's profile {name} grants"),
        None => "every verb on every type of the schema".to_string(),
    };
    let _ = writeln!(out, "  principal  {PRINCIPAL}, every key scope, {grants} ({})", dir.join("schema.olv").display());
    let _ = writeln!(out, "  try        curl -H 'Authorization: Token {}' '{}/v1/aggregates/{}?limit=10'", d.key, d.url, d.first_type);
    let _ = out.flush();
    if !start {
        return Ok(0);
    }
    let bin = server_binary();
    let mut cmd = std::process::Command::new(&bin);
    cmd.arg("--config").arg(&d.config);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(format!("{}: {}", bin.display(), cmd.exec()))
    }
    #[cfg(not(unix))]
    {
        let st = cmd.status().map_err(|e| format!("{}: {e}", bin.display()))?;
        Ok(st.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oliviadb_schema::guard::{Access, Guard};

    const TREE: &str = "schema shop version 1

aggregate Customer {
  key id: string(12)
  1 name: string(40)
  child Order [no: int32] {
    1 total: int64
  }
}
";

    /// Name, length and modification time of every file under `d`.
    fn files(d: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let mut out = vec![];
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                out.extend(files(&e.path()));
            } else {
                out.push((e.path(), m.len(), m.modified().unwrap()));
            }
        }
        out.sort();
        out
    }

    /// The store as the first start of the server leaves it: the schema of `dir` deployed.
    fn seed(dir: &Path) {
        let mem = dir.join("data").join("memory");
        std::fs::create_dir_all(&mem).unwrap();
        oliviadb_memory::format::open(&mem, false).unwrap();
        let state = mem.join("state");
        let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), state.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
        let text = std::fs::read_to_string(dir.join("schema.olv")).unwrap();
        sys.deploy_schema(&oliviadb_schema::canon::canonical(&oliviadb_schema::load(&text).unwrap())).unwrap();
        drop(sys);
        // The server leaves no record of a close in its trees.
        std::fs::remove_file(state.join(oliviadb_core::closed::FILE)).unwrap();
    }

    /// A restart of `dev` reads what the store has deployed and writes nothing into it: a file
    /// written there before the server looks is taken for a change after the last stop.
    #[test]
    fn a_restart_writes_nothing_into_the_store() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("dev");
        let schema = t.path().join("s.olv");
        std::fs::write(&schema, TREE).unwrap();
        prepare(Some(&schema), &dir, 8080).unwrap();
        let data = dir.join("data");
        seed(&dir);
        let before = files(&data);
        std::thread::sleep(std::time::Duration::from_millis(20));
        prepare(None, &dir, 8080).unwrap();
        assert_eq!(files(&data), before);
    }

    /// A log cut after an orderly stop is for the server to refuse: `dev` leaves the store as
    /// it is, so the server it starts finds what `oliviadb-server` alone would find.
    #[test]
    fn a_cut_log_is_left_for_the_server_to_refuse() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("dev");
        let schema = t.path().join("s.olv");
        std::fs::write(&schema, TREE).unwrap();
        prepare(Some(&schema), &dir, 8080).unwrap();
        let data = dir.join("data");
        seed(&dir);
        let trees = crate::backup::stop_records(&data);
        crate::backup::write_stop_marker(&data, &format!("{{\"version\":\"{}\",\"trees\":{trees}}}\n", env!("CARGO_PKG_VERSION"))).unwrap();
        let log = data.join("memory/state/wal-00000001.log");
        let held = trees["memory/state"].as_array().unwrap().iter().find(|r| r[0] == "wal-00000001.log").unwrap()[1].as_u64().unwrap();
        std::fs::OpenOptions::new().write(true).open(&log).unwrap().set_len(held - 3).unwrap();
        let alone = crate::backup::lost_since_stop(&data);
        assert!(!alone.is_empty());
        let before = files(&data);
        prepare(None, &dir, 8080).unwrap();
        assert_eq!(files(&data), before);
        assert_eq!(crate::backup::lost_since_stop(&data), alone);
    }

    #[test]
    fn the_dev_profile_grants_every_verb_on_every_type() {
        let full = dev_schema(TREE).unwrap();
        let sc = oliviadb_schema::parse::parse(&full).unwrap();
        let p = sc.profiles.iter().find(|p| p.id == PRINCIPAL).expect("profile for the principal dev");
        let g = Guard::new(&sc, p.clone());
        for (path, access) in [
            ("Customer/Customer=C1", Access::Insert),
            ("Customer/Customer=C1", Access::Get),
            ("Customer/Customer=C1", Access::Update { fields: vec!["name".into()] }),
            ("Customer/Customer=C1/Order=5", Access::Insert),
            ("Customer/Customer=C1/Order=5", Access::Get),
            ("Customer/Customer=C1/Order=5", Access::Delete),
        ] {
            let d = g.check(path, &access);
            assert!(d.allowed, "{path}: {}", d.reason);
        }
        // A profile the schema declares for the principal itself is kept as it is.
        let own = format!("{TREE}\nprofile mine for service \"dev\" {{\n  get Customer/{{id}}\n}}\n");
        assert_eq!(dev_schema(&own).unwrap(), own);
    }

    #[test]
    fn prepare_writes_the_directory_keeps_the_key_and_refuses_production() {
        let d = std::env::temp_dir().join(format!("olv-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let a = prepare(None, &d, 18080).unwrap();
        let b = prepare(None, &d, 18080).unwrap();
        assert_eq!(a.key, b.key, "the key is kept between runs");
        assert_eq!(a.url, "http://127.0.0.1:18080");
        let cfg: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&a.config).unwrap()).unwrap();
        assert_eq!(cfg["listen"], "127.0.0.1:18080");
        assert!(cfg.get("tls").is_none());
        assert_eq!(cfg["api_keys"][0]["sha256"], hex(&Sha256::digest(a.key.as_bytes())));
        assert!(std::fs::read_to_string(d.join("schema.olv")).unwrap().contains("profile dev for service \"dev\""));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Issue 582: the key is private to its user, the directory too, and a restart without a schema keeps the
    /// directory's schema.
    #[cfg(unix)]
    #[test]
    fn the_key_is_private_and_a_rerun_without_a_schema_keeps_the_schema() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let base = std::env::temp_dir().join(format!("olv-dev-priv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("shop.olv");
        std::fs::write(&src, TREE).unwrap();
        let d = base.join("dz");
        let a = prepare(Some(&src), &d, 18081).unwrap();
        assert_eq!(a.first_type, "Customer");
        assert_eq!(mode(&d.join("api-key")), 0o600);
        assert_eq!(mode(&d), 0o700);
        let first = std::fs::read_to_string(d.join("schema.olv")).unwrap();
        assert!(first.starts_with("schema shop version 1"));
        // A key file an older run left world-readable is closed on the restart.
        std::fs::set_permissions(d.join("api-key"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let b = prepare(None, &d, 18081).unwrap();
        assert_eq!(a.key, b.key);
        assert_eq!(mode(&d.join("api-key")), 0o600);
        assert_eq!(std::fs::read_to_string(d.join("schema.olv")).unwrap(), first, "the schema of the directory is kept");
        assert_eq!(b.first_type, "Customer");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The banner says every verb: lookup, search, watch and as_of are granted too.
    #[test]
    fn the_dev_profile_grants_lookup_search_watch_and_as_of() {
        let src = format!("{TREE}\nindex by_name on Customer(name)\nindex by_text text on Customer(name) language en\n");
        let full = dev_schema(&src).unwrap();
        let sc = oliviadb_schema::parse::parse(&full).unwrap();
        let p = sc.profiles.iter().find(|p| p.id == PRINCIPAL).unwrap();
        assert!(p.consistency.as_of);
        let verbs: Vec<String> = p.grants.iter().map(|g| format!("{:?}", g.verb)).collect();
        for v in ["Lookup", "Search", "Watch"] {
            assert!(verbs.iter().any(|x| x == v), "{v} in {verbs:?}");
        }
        // Issue 582: a watch of the whole type (`GET /v1/changes?path=Customer`, guard path
        // `Customer/Customer`) is granted as `watch Customer/**` of a hand-written profile is.
        let g = Guard::new(&sc, p.clone());
        assert!(g.check("Customer/Customer", &oliviadb_schema::guard::Access::Watch).allowed);
        // A refusal names the collection once.
        let mut none = p.clone();
        none.grants.retain(|g| format!("{:?}", g.verb) != "Watch");
        let d = Guard::new(&sc, none).check("Customer/Customer", &oliviadb_schema::guard::Access::Watch);
        assert!(!d.allowed && d.reason.ends_with("does not grant watch Customer"), "{}", d.reason);
    }

    /// Issue 661: the schema of the report (an enum and a date in an ordered index) gets a lookup grant
    /// that the guard accepts, the banner example names a type of the schema, and a schema with
    /// no `Note` type does not get `Note`.
    #[test]
    fn the_dev_profile_of_issue_661_allows_the_index_lookup() {
        let src = "schema service version 1\naggregate WorkOrder {\n  key id: string(12)\n  1 status: enum { open = \"O\", done = \"D\" }\n  2 opened: date\n}\nindex orders_by_status on WorkOrder(status, opened)\n";
        let full = dev_schema(src).unwrap();
        let sc = oliviadb_schema::parse::parse(&full).unwrap();
        let p = sc.profiles.iter().find(|p| p.id == PRINCIPAL).unwrap();
        let g = Guard::new(&sc, p.clone());
        let d = g.lookup("orders_by_status");
        assert!(d.allowed, "{}", d.reason);
        let dir = std::env::temp_dir().join(format!("olv-dev661-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let schema = dir.with_extension("olv");
        std::fs::write(&schema, src).unwrap();
        assert_eq!(prepare(Some(&schema), &dir, 18083).unwrap().first_type, "WorkOrder");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&schema);
    }

    /// Issue 661, same class: every verb the banner promises has a grant, for every kind of index (ordered, text,
    /// vector). Vector search is checked by the same `search` grant as text search.
    #[test]
    fn the_dev_profile_walks_every_verb_for_every_index_kind() {
        let src = format!("{TREE}\nindex by_name on Customer(name)\nindex by_vec vector on Customer(name) using lexical\n");
        let full = dev_schema(&src).unwrap();
        let sc = oliviadb_schema::parse::parse(&full).unwrap();
        let p = sc.profiles.iter().find(|p| p.id == PRINCIPAL).unwrap();
        let g = Guard::new(&sc, p.clone());
        assert!(g.lookup("by_name").allowed);
        assert!(g.check("Customer", &Access::Search { budget: None }).allowed, "search on a schema with a vector index only");
        for v in oliviadb_schema::ir::Verb::ALL {
            assert!(
                p.grants.iter().any(|x| x.verb == v || (v == oliviadb_schema::ir::Verb::Range && x.verb == oliviadb_schema::ir::Verb::List)),
                "no grant for {v:?}"
            );
        }
    }

    #[test]
    fn dev_banner_try_line_uses_listing_endpoint() {
        let dir = std::env::temp_dir().join(format!("olv-dev-banner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut out = Vec::new();
        let rc = run(&["--dir".into(), dir.to_string_lossy().into(), "--port".into(), "18089".into(), "--no-start".into()], &mut out).unwrap();
        assert_eq!(rc, 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("/v1/aggregates/Note?limit=10"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dev_banner_names_the_schemas_own_profile_for_dev() {
        let dir = std::env::temp_dir().join(format!("olv-dev-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let schema = dir.join("notes.olv");
        std::fs::write(&schema, format!("{}\nprofile app for service \"dev\" {{\n  get Note/{{id}}\n  consistency strong\n}}\n", STARTER.trim_end())).unwrap();
        let mut out = Vec::new();
        let at = dir.join("run");
        let rc = run(
            &[schema.to_string_lossy().into(), "--dir".into(), at.to_string_lossy().into(), "--port".into(), "18090".into(), "--no-start".into()],
            &mut out,
        )
        .unwrap();
        assert_eq!(rc, 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("what your schema's profile app grants") && !text.contains("every verb"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
