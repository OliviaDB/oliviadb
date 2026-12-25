// SPDX-License-Identifier: Apache-2.0
//! Every limit the `sql` section of the server documents (docs/sql.md) is taken and has its effect on the
//! PostgreSQL listener the server starts, as in `oliviadb-sql-server`, whose keys the section shares.
//! SQLSTATEs: PostgreSQL 16 documentation, Appendix A (53300 too_many_connections, 57014 query_canceled, 54000
//! program_limit_exceeded).
use oliviadb_mcp::Core;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::ProgramsConfig;
use oliviadb_server::sql::SqlConfig;
use oliviadb_server::{App, MemoryOnly};
use oliviadb_sql::server::{CONNECTION_KEYS, PSB_USER_KEYS};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

const DBD: &str = "         DBD   NAME=ADB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(K,SEQ,U),START=1,BYTES=8,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ADB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=VIEW
         ROWS  DBDNAME=ADB,ALL=YES
         END
";

struct Env {
    d: PathBuf,
    app: Arc<App>,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.d);
    }
}

fn env(tag: &str) -> Env {
    env_with(tag, |a| a)
}

fn env_with(tag: &str, more: impl FnOnce(App) -> App) -> Env {
    let d = std::env::temp_dir().join(format!("olv-sqlkeys-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    std::fs::write(d.join("library/ADB.dbd"), DBD).unwrap();
    std::fs::write(d.join("view.psb"), PSB).unwrap();
    let dli = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::EBCDIC,
        tenant_views: vec![],
        views: vec![],
        randomizers: vec![],
        mapping: None,
        programs: Some(ProgramsConfig { unix: None, lock_timeout: None, grants: HashMap::from([("batch".to_string(), vec![])]), ..Default::default() }),
    };
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-sqlkeys"))).unwrap());
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
    app.dli = Some(Arc::new(Dli::open(&dli).unwrap()));
    Env { d, app: Arc::new(more(app)) }
}

fn config(d: &Path, section: Value, user: Value) -> Result<SqlConfig, String> {
    let mut v = json!({"listen": "127.0.0.1:0", "writes": true});
    let mut u = json!({"name": "u", "password": "plain:change-me", "psb": "view.psb"});
    v.as_object_mut().unwrap().extend(section.as_object().unwrap().clone());
    u.as_object_mut().unwrap().extend(user.as_object().unwrap().clone());
    v["users"] = json!([u]);
    SqlConfig::from_json_at(&v, d)
}

fn listen(env: &Env, section: Value, user: Value) -> SocketAddr {
    oliviadb_server::sql::start(env.app.clone(), &config(&env.d, section, user).unwrap(), None).unwrap()
}

/// A sink that fails once `broken` is set.
struct Broken(Arc<std::sync::atomic::AtomicBool>);
impl std::io::Write for Broken {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) { Err(std::io::Error::other("injected")) } else { Ok(b.len()) }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn under_audit_fail_closed_statements_are_refused() {
    let broken = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sink = Broken(broken.clone());
    let e = env_with("audit", |a| a.with_audit(Box::new(sink)).with_audit_fail_closed(true));
    let c = connect(listen(&e, json!({}), json!({}))).await.unwrap();
    c.simple_query("SELECT 1").await.unwrap();
    broken.store(true, std::sync::atomic::Ordering::SeqCst);
    // The statement whose line is lost is answered; the next one is refused.
    let _ = c.simple_query("SELECT 1").await;
    assert_eq!(code(c.simple_query("SELECT 1").await.unwrap_err()), "57P03");
}

async fn connect(a: SocketAddr) -> Result<tokio_postgres::Client, tokio_postgres::Error> {
    let (client, conn) =
        tokio_postgres::connect(&format!("host=127.0.0.1 port={} user=u password=change-me dbname=db", a.port()), tokio_postgres::NoTls).await?;
    tokio::spawn(conn);
    Ok(client)
}

fn code(e: tokio_postgres::Error) -> String {
    e.code().map_or_else(|| e.to_string(), |c| c.code().to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn scan_rows_of_a_user_limits_a_scan() {
    let env = env("scan");
    let c = connect(listen(&env, json!({}), json!({}))).await.unwrap();
    c.batch_execute("INSERT INTO adb.root VALUES ('A'), ('B'), ('C')").await.unwrap();
    let c = connect(listen(&env, json!({}), json!({"scan_rows": 1}))).await.unwrap();
    assert_eq!(code(c.simple_query("SELECT k FROM adb.root").await.unwrap_err()), "54000");
}

#[tokio::test(flavor = "multi_thread")]
async fn timeout_ms_of_a_user_ends_a_statement() {
    let env = env("time");
    let c = connect(listen(&env, json!({}), json!({"timeout_ms": 100}))).await.unwrap();
    let values = (0..4_000).map(|i| format!("({i})")).collect::<Vec<_>>().join(", ");
    let cond = vec!["x >= 0"; 4_000].join(" AND ");
    let t = Instant::now();
    let e = c.simple_query(&format!("SELECT count(*) FROM (VALUES {values}) v(x) WHERE {cond}")).await.unwrap_err();
    assert_eq!(code(e), "57014");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connection_limits_hold() {
    let env = env("conn");
    for key in ["max_connections", "max_connections_per_address"] {
        let a = listen(&env, json!({ (key): 1 }), json!({}));
        let _first = connect(a).await.unwrap();
        // A peer that sends nothing gets the answer on every system: an ErrorResponse, then the end
        // of the connection.
        let mut peer = tokio::net::TcpStream::connect(a).await.unwrap();
        let mut answer = vec![];
        tokio::time::timeout(Duration::from_secs(10), peer.read_to_end(&mut answer)).await.expect("closed").unwrap();
        assert!(answer.first() == Some(&b'E') && String::from_utf8_lossy(&answer).contains("53300"), "{key}: {answer:?}");
        // A client sends its start-up message, which the server closes over without reading it.
        // Windows then resets the socket and the client may lose the text of the answer; it gets
        // no session all the same.
        let refused = code(connect(a).await.map(|_| ()).expect_err("no session over the limit"));
        let lost = cfg!(windows) && refused == "error communicating with the server";
        assert!(refused == "53300" || lost, "{key}: {refused}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_timeout_ms_closes_a_silent_connection() {
    let env = env("auth");
    let a = listen(&env, json!({"auth_timeout_ms": 300}), json!({}));
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let mut out = vec![];
    // Without the key the server waits 60 s for the start-up message.
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out)).await.expect("the server closed the connection").ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_timeout_ms_ends_an_idle_session() {
    let env = env("idle");
    let c = connect(listen(&env, json!({"idle_timeout_ms": 300}), json!({}))).await.unwrap();
    c.simple_query("SELECT 1").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(c.simple_query("SELECT 1").await.is_err());
}

/// The section takes every key `oliviadb-sql-server` takes for connections and for a user with a PSB, and a user
/// of native aggregates has the limits given to it.
#[test]
fn the_section_takes_the_keys_of_the_sql_server() {
    let d = std::env::temp_dir().join(format!("olv-sqlkeys-list-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("view.psb"), PSB).unwrap();
    for key in CONNECTION_KEYS {
        config(&d, json!({ (key): 5 }), json!({})).unwrap_or_else(|e| panic!("{key}: {e}"));
    }
    for key in PSB_USER_KEYS {
        let value = match key {
            "name" => json!("u"),
            "password" => json!("plain:change-me"),
            "psb" => json!("view.psb"),
            "attrs" => json!({"a": "b"}),
            "profile" => json!(false),
            _ => json!(5),
        };
        config(&d, json!({}), json!({ (key): value })).unwrap_or_else(|e| panic!("{key}: {e}"));
    }
    let native = json!({"listen": "127.0.0.1:0", "users": [{"name": "n", "password": "plain:change-me", "tenant": "t", "principal": "p", "scan_rows": 7, "timeout_ms": 9}]});
    let limits = &SqlConfig::from_json_at(&native, &d).unwrap().users["n"].limits;
    assert_eq!((limits.scan_rows, limits.timeout_ms), (Some(7), Some(9)));
    let _ = std::fs::remove_dir_all(d);
}

/// An Execute without a Describe of the portal (what tokio-postgres sends for `execute`) runs the
/// statement once: run twice, this insert would end with 23505.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_of_the_extended_protocol_runs_once() {
    let env = env("once");
    let c = connect(listen(&env, json!({}), json!({}))).await.unwrap();
    assert_eq!(c.execute("INSERT INTO adb.root VALUES ('A')", &[]).await.unwrap(), 1);
}
