// SPDX-License-Identifier: Apache-2.0
//! `OLIVIADB_AUTH=external` with the image's real entrypoint (`docker/entrypoint.sh`) and the
//! real server: the identities file is read anew at every reload, so that a key taken out of it
//! is refused. The file is reached through a symbolic link that is repointed, as a mounted
//! Kubernetes Secret changes (<https://kubernetes.io/docs/concepts/configuration/secret/>,
//! "Mounted Secrets are updated automatically").
#![cfg(unix)]

use oliviadb_server::auth::sha256;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    dir: PathBuf,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn key(id: &str, secret: &str, profiles: &[&str]) -> Value {
    let hex: String = sha256(secret.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    json!({"id": id, "sha256": hex, "tenant": "acme", "principal": id, "profiles": profiles})
}

/// Writes `text` as a new file and repoints `auth.json` at it.
fn mount(dir: &Path, version: &str, text: &str) {
    std::fs::write(dir.join(version), text).unwrap();
    let tmp = dir.join("auth.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(version, &tmp).unwrap();
    std::fs::rename(&tmp, dir.join("auth.json")).unwrap();
}

fn start(name: &str, identities: &str) -> Server {
    let dir = std::env::temp_dir().join(format!("oliviadb-external-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("tls")).unwrap();
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    std::fs::write(dir.join("tls/server.pem"), cert.cert.pem()).unwrap();
    std::fs::write(dir.join("tls/server.key"), cert.signing_key.serialize_pem()).unwrap();
    mount(&dir, "auth.v1", identities);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    // The script of the image, with its data directory and its port for this test.
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docker/entrypoint.sh");
    let script = std::fs::read_to_string(source).unwrap().replacen("D=/data\n", "D=\"$TEST_DATA\"\n", 1).replace("0.0.0.0:8443", &format!("127.0.0.1:{port}"));
    std::fs::write(dir.join("entrypoint.sh"), script).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_oliviadb-server"), dir.join("bin/oliviadb-server")).unwrap();
    let child = Command::new("sh")
        .arg(dir.join("entrypoint.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()))
        .env("TEST_DATA", &dir)
        .env("OLIVIADB_AUTH", "external")
        .env("OLIVIADB_AUTH_FILE", dir.join("auth.json"))
        .env("OLIVIADB_SQL", "0")
        .env("OLIVIADB_DEMO", "0")
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(dir.join("log")).unwrap())
        .spawn()
        .unwrap();
    let s = Server { child, dir, port };
    let until = Instant::now() + Duration::from_secs(60);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "the server did not start:\n{}", s.log());
        std::thread::sleep(Duration::from_millis(100));
    }
    s
}

impl Server {
    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }

    /// (status, body) over TLS with `curl`.
    fn post(&self, path: &str, key: &str) -> (u16, String) {
        let out = Command::new("curl")
            .args(["-sk", "-m", "20", "-X", "POST", "-w", "\n%{http_code}", "-H", "content-type: application/json"])
            .arg("-H")
            .arg(format!("authorization: Bearer {key}"))
            .args(["-d", r#"{"query": "x"}"#])
            .arg(format!("https://127.0.0.1:{}{path}", self.port))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (body, status) = text.rsplit_once('\n').unwrap();
        (status.parse().unwrap(), body.to_string())
    }

    fn recall(&self, key: &str) -> u16 {
        self.post("/v1/memory/recall", key).0
    }

    fn sighup(&self) {
        assert!(Command::new("kill").args(["-HUP", &self.child.id().to_string()]).status().unwrap().success());
    }
}

#[test]
fn a_key_taken_out_of_the_identities_file_is_refused_after_a_reload() {
    let v1 = json!({"api_keys": [key("ops", "ops-key", &["read", "admin"]), key("old", "old-key", &["read", "memory"])]}).to_string();
    let s = start("reload", &v1);
    assert_eq!(s.recall("old-key"), 200, "{}", s.log());
    assert_eq!(s.recall("new-key"), 401);

    let v2 = json!({"api_keys": [key("ops", "ops-key", &["read", "admin"]), key("new", "new-key", &["read", "memory"])]}).to_string();
    mount(&s.dir, "auth.v2", &v2);
    s.sighup();
    let until = Instant::now() + Duration::from_secs(20);
    while s.recall("new-key") != 200 {
        assert!(Instant::now() < until, "the new key is not taken after SIGHUP:\n{}", s.log());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(s.recall("old-key"), 401, "the removed key still works:\n{}", s.log());

    // A file that does not load is reported, and the keys stay as they were.
    for (n, bad) in ["{\"api_keys\": [", "{}", r#"{"api_keys": "none"}"#].iter().enumerate() {
        mount(&s.dir, &format!("auth.bad{n}"), bad);
        let (status, body) = s.post("/v1/admin/reload", "ops-key");
        assert_eq!(status, 422, "{bad}: {body}");
        assert_eq!((s.recall("new-key"), s.recall("old-key")), (200, 401), "{bad}");
    }

    // A "jwt" block is read at start only, and a reload says so instead of only "ok".
    let v3 = json!({"api_keys": [key("ops", "ops-key", &["read", "admin"])],
        "jwt": {"issuer": "https://login.example", "audience": "a", "jwks_url": "https://login.example/jwks"}})
    .to_string();
    mount(&s.dir, "auth.v3", &v3);
    let (status, body) = s.post("/v1/admin/reload", "ops-key");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""restart_needed":["jwt"]"#), "{body}");
    assert_eq!(s.recall("new-key"), 401);
}
