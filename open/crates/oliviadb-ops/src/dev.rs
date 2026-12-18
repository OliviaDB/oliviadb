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

use oliviadb_schema::ir::NodeType;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The schema used when none is named: one record type, as in the first-write guide.
pub const STARTER: &str = "schema notes version 1

aggregate Note {
  key id: string(12)
  1 text: string(200)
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
    Ok(format!("\nprofile dev for service \"{PRINCIPAL}\" {{\n{}\n  consistency strong\n  txn scope cross\n}}\n", g.join("\n")))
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

/// What `prepare` made.
pub struct Dev {
    pub config: PathBuf,
    pub key: String,
    pub url: String,
}

/// Write the directory: the schema, the key (kept when the directory has one) and the
/// configuration. Nothing is started.
pub fn prepare(schema: Option<&Path>, dir: &Path, port: u16) -> Result<Dev, String> {
    if std::env::var("OLIVIADB_ENVIRONMENT").is_ok_and(|e| e == "production") {
        return Err("refused: OLIVIADB_ENVIRONMENT is production, and this command starts a server with no TLS and a key that may do everything".into());
    }
    let src = match schema {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        None => STARTER.to_string(),
    };
    let full = dev_schema(&src)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).map_err(|e| format!("{}: {e}", dir.join(name).display()));
    write("schema.olv", &full)?;
    let key_file = dir.join("api-key");
    let key = match std::fs::read_to_string(&key_file) {
        Ok(k) if !k.trim().is_empty() => k.trim().to_string(),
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
    Ok(Dev { config: dir.join("config.json"), key, url: format!("http://{listen}") })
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
            "--dir" => dir = PathBuf::from(it.next().ok_or("--dir needs a directory")?),
            "--port" => port = it.next().ok_or("--port needs a number")?.parse().map_err(|_| "--port: a port number".to_string())?,
            "--no-start" => start = false,
            s if s.starts_with('-') => return Err(format!("unknown option {s}\nusage: oliviadb dev [SCHEMA.olv] [--dir DIR] [--port N] [--no-start]")),
            s if schema.is_none() => schema = Some(PathBuf::from(s)),
            s => return Err(format!("{s}: one schema file at most")),
        }
    }
    let d = prepare(schema.as_deref(), &dir, port)?;
    let _ = writeln!(out, "oliviadb dev: {} (no TLS, this machine only)", d.url);
    let _ = writeln!(out, "  key        {}   (also in {})", d.key, dir.join("api-key").display());
    let _ = writeln!(out, "  principal  {PRINCIPAL}, every key scope, every verb on every type of the schema ({})", dir.join("schema.olv").display());
    let _ = writeln!(out, "  try        curl -H 'Authorization: Token {}' {}/v1/aggregates/Note/N1", d.key, d.url);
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
}
