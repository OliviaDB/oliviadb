// SPDX-License-Identifier: Apache-2.0
//! Limits on a SQL statement, through every way in: every list and every nesting of the grammar, grown to the size of
//! a request body, gets an answer or an error with an SQLSTATE, and the server stays up. Over HTTP
//! (`/v1/memory/query`), the MCP tool `memory_query`, and the PostgreSQL listener of `oliviadb-sql-server`
//! and the one the server starts over its DL/I databases, with simple and prepared statements. Each form runs in a process of its
//! own: a stack overflow ends a process, not a test.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::ProgramsConfig;
use oliviadb_server::sql::SqlConfig;
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A statement this long fits in a request body of 1 MiB.
const BYTES: usize = 900_000;

/// `head`, `piece` `n` times (with `sep` between), `tail`.
struct Form {
    name: &'static str,
    head: &'static str,
    piece: &'static str,
    sep: &'static str,
    mid: &'static str,
    close: &'static str,
    tail: &'static str,
    /// Refused whatever its size (the projection does not have it).
    unsupported: bool,
}

const fn list(name: &'static str, head: &'static str, piece: &'static str, sep: &'static str, tail: &'static str) -> Form {
    Form { name, head, piece, sep, mid: "", close: "", tail, unsupported: false }
}

/// `head`, `piece` `n` times, `mid`, `close` `n` times, `tail`.
const fn nest(name: &'static str, head: &'static str, piece: &'static str, mid: &'static str, close: &'static str, tail: &'static str) -> Form {
    Form { name, head, piece, sep: "", mid, close, tail, unsupported: false }
}

const fn no(mut f: Form) -> Form {
    f.unsupported = true;
    f
}

const FORMS: &[Form] = &[
    list("join", "SELECT 1 FROM (SELECT 1 AS x) t", " JOIN (SELECT 1 AS x) t# ON true", "", ""),
    list("left-join", "SELECT 1 FROM (SELECT 1 AS x) t", " LEFT JOIN (SELECT 1 AS x) t# ON true", "", ""),
    list("cross-join", "SELECT 1 FROM (SELECT 1 AS x) t", " CROSS JOIN (SELECT 1 AS x) t#", "", ""),
    list("comma", "SELECT 1 FROM (SELECT 1 AS x) t", ", (SELECT 1 AS x) t#", "", ""),
    list("comma-values", "SELECT 1 FROM (VALUES (1)) t(x)", ", (VALUES (1)) t#(x)", "", ""),
    nest("join-groups", "SELECT 1 FROM ", "(", "(SELECT 1 AS x) a JOIN (SELECT 1 AS x) b ON true", " JOIN (SELECT 1 AS x) c# ON true)", ""),
    list("select-items", "SELECT ", "1 AS c#", ", ", ""),
    list("select-stars", "SELECT ", "*", ", ", " FROM (VALUES (1)) v(x)"),
    list("group-by", "SELECT count(*) FROM (VALUES (1)) v(x) GROUP BY ", "x", ", ", ""),
    list("order-by", "SELECT x FROM (VALUES (1)) v(x) ORDER BY ", "x", ", ", ""),
    list("window-order", "SELECT row_number() OVER (ORDER BY ", "x", ", ", ") FROM (VALUES (1)) v(x)"),
    list("window-partition", "SELECT row_number() OVER (PARTITION BY ", "x", ", ", " ORDER BY x) FROM (VALUES (1)) v(x)"),
    list("in-list", "SELECT 1 WHERE 1 IN (", "#", ", ", ")"),
    list("row-in-list", "SELECT 1 WHERE (1, 1) IN (", "(#, 1)", ", ", ")"),
    list("row-compare", "SELECT 1 WHERE ", "(1, 2) < (3, 4)", " AND ", ""),
    nest("long-row", "SELECT 1 WHERE (", "1, ", "1) = (", "1, ", "1)"),
    list("and", "SELECT 1 WHERE ", "1 = 1", " AND ", ""),
    list("or", "SELECT 1 WHERE ", "1 = #", " OR ", ""),
    list("and-or", "SELECT 1 WHERE ", "1 = 1 AND 2 = 2", " OR ", ""),
    list("between", "SELECT 1 WHERE ", "1 BETWEEN 0 AND 2", " AND ", ""),
    list("like", "SELECT 1 WHERE ", "'a' LIKE 'a'", " AND ", ""),
    list("is-null-list", "SELECT 1 WHERE ", "1 IS NOT NULL", " AND ", ""),
    list("any-array", "SELECT 1 WHERE ", "1 = ANY ('{1,2}')", " AND ", ""),
    list("case-arms", "SELECT CASE ", "WHEN 1 = # THEN 1 ", "", "END"),
    list("function-args", "SELECT coalesce(", "1", ", ", ")"),
    list("concat-args", "SELECT concat(", "'a'", ", ", ")"),
    list("values-rows", "SELECT count(*) FROM (VALUES ", "(#)", ", ", ") v(x)"),
    list("values-columns", "SELECT count(*) FROM (VALUES (", "#", ", ", ")) v"),
    nest("column-aliases", "SELECT 1 FROM (VALUES (", "1, ", "1)) v(", "c#, ", "z)"),
    // Refused in a simple query (no parameter values); prepared, more than the protocol counts.
    no(list("parameters", "SELECT 1 WHERE 1 IN (", "$#", ", ", ")")),
    list("plus", "SELECT 1", " + 1", "", ""),
    list("times", "SELECT 1", " * 1", "", ""),
    list("concat", "SELECT 'a'", " || 'a'", "", ""),
    list("casts", "SELECT 1", "::text", "", ""),
    list("subscripts", "SELECT '{1}'", "[1]", "", ""),
    list("collate", "SELECT 'a'", " COLLATE \"C\"", "", ""),
    no(list("is-null-chain", "SELECT 1", " IS NULL", "", "")),
    no(list("equals-chain", "SELECT 1", " = 1", "", "")),
    list("limits", "SELECT 1", " LIMIT 1", "", ""),
    list("offsets", "SELECT 1", " OFFSET 0", "", ""),
    no(list("union", "SELECT 1", " UNION SELECT 1", "", "")),
    no(list("qualified-name", "SELECT a", ".a", "", "")),
    no(list("explain", "", "EXPLAIN ", "", "SELECT 1")),
    nest("not", "SELECT ", "NOT ", "true", "", ""),
    nest("minus", "SELECT ", "- ", "1", "", ""),
    nest("plus-sign", "SELECT ", "+ ", "1", "", ""),
    nest("parens", "SELECT ", "(", "1", ")", ""),
    no(nest("row-parens", "SELECT 1 WHERE ", "(", "(1, 1)", ", 1)", " IS NULL")),
    nest("case", "SELECT ", "CASE WHEN true THEN ", "1", " END", ""),
    nest("case-operand", "SELECT ", "CASE ", "1", " WHEN 1 THEN 1 END", ""),
    nest("functions", "SELECT ", "coalesce(", "1", ")", ""),
    nest("in-nest", "SELECT ", "1 IN (", "1", ")", ""),
    nest("cast-nest", "SELECT ", "CAST(", "1", " AS text)", ""),
    nest("subscript-nest", "SELECT ", "'{1}'[", "1", "]", ""),
    nest("any-nest", "SELECT ", "1 = ANY (", "'{1}'", ")", ""),
    nest("scalar-subquery", "SELECT ", "(SELECT ", "1", ")", ""),
    nest("exists", "SELECT ", "EXISTS (SELECT ", "1", ")", ""),
    nest("in-subquery", "SELECT ", "1 IN (SELECT ", "1", ")", ""),
    nest("from-subquery", "SELECT 1 FROM ", "(SELECT * FROM ", "(VALUES (1)) v(x)", ") s", ""),
    nest("statement-parens", "", "(", "SELECT 1", ")", ""),
];

impl Form {
    /// The statement with the piece `n` times; `#` in a piece is its number.
    fn sql(&self, n: usize) -> String {
        let numbered = |t: &str, i: usize| t.replace('#', &i.to_string());
        let body: Vec<String> = (0..n).map(|i| numbered(self.piece, i + 1)).collect();
        let close: String = (0..n).map(|i| numbered(self.close, i + 1)).collect();
        format!("{}{}{}{}{}", self.head, body.join(self.sep), self.mid, close, self.tail)
    }

    fn most(&self) -> usize {
        BYTES / (self.piece.len() + self.sep.len() + self.close.len() + 4)
    }
}

/// Success, or an error that says why in an SQLSTATE: never a lost connection.
fn accept(f: &Form, small: bool, way: &str, code: Option<&str>) {
    let ok = match code {
        None => true,
        Some(c) if small => f.unsupported && !c.is_empty(),
        Some(c) => ["54001", "54000", "54011", "57014", "53200"].contains(&c) || f.unsupported,
    };
    assert!(ok, "{}: {way} ({}): {code:?}", f.name, if small { "small" } else { "large" });
}

fn sqlstate(text: &str) -> String {
    // A limit's message has a five-digit number of its own, so the limits' codes are looked for first.
    if let Some(c) = ["54001", "54000", "54011", "57014", "53200"].iter().find(|c| text.contains(*c)) {
        return c.to_string();
    }
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| {
            w.len() == 5
                && w.as_bytes()[0].is_ascii_digit()
                && w.bytes().filter(u8::is_ascii_digit).count() >= 3
                && w.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
        })
        .unwrap_or_else(|| panic!("no SQLSTATE in {}", &text[..text.len().min(400)]))
        .to_string()
}

async fn post(a: SocketAddr, path: &str, headers: &str, body: &Value) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    let r = format!(
        "POST {path} HTTP/1.1\r\nhost: {a}\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\n{headers}content-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.expect("the server closed the connection");
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").expect("an answer");
    (head.split(' ').nth(1).unwrap().parse().unwrap(), rest.to_string())
}

const DBD: &str = "         DBD   NAME=ADB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(K,SEQ,U),START=1,BYTES=8,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ADB,PROCOPT=G,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=VIEW
         ROWS  DBDNAME=ADB,ALL=YES
         END
";

/// The server's `dli` section: programs only, on an empty store.
fn with_dli(mut app: App, d: &Path) -> App {
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::EBCDIC,
        tenant_views: vec![],
        views: vec![],
        randomizers: vec![],
        mapping: None,
        programs: Some(ProgramsConfig {
            unix: None,
            lock_timeout: None,
            grants: HashMap::from([("batch".to_string(), vec!["VIEW".to_string()])]),
            ..Default::default()
        }),
    };
    // The programs' library takes no ROWS statements: those are the SQL profile's.
    std::fs::write(d.join("library/VIEW.psb"), PSB.replace("         ROWS  DBDNAME=ADB,ALL=YES\n", "")).unwrap();
    app.dli = Some(Arc::new(Dli::open(&cfg).unwrap()));
    app
}

/// The server's own SQL listener over its DL/I databases, started as the server starts it.
fn own_listener(app: &Arc<App>, d: &Path) -> SocketAddr {
    let users = json!([{"name": "u", "password": "plain:change-me", "psb": "view.psb"}]);
    let cfg = SqlConfig::from_json_at(&json!({"listen": "127.0.0.1:0", "users": users}), d).unwrap();
    oliviadb_server::sql::start(app.clone(), &cfg, None).unwrap()
}

/// The statement time holds on that listener while expressions are evaluated (SQLSTATE 57014, PostgreSQL 16
/// documentation, Appendix A), close to the limit: 16 million comparisons under 100 ms.
#[tokio::test(flavor = "multi_thread")]
async fn the_statement_time_holds_on_the_servers_own_listener() {
    let d = std::env::temp_dir().join(format!("oliviadb-limits-time-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    std::fs::write(d.join("library/ADB.dbd"), DBD).unwrap();
    std::fs::write(d.join("view.psb"), PSB).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-limits"))).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
    let app = Arc::new(with_dli(app, &d));
    let own = own_listener(&app, &d);
    let (pg, conn) =
        tokio_postgres::connect(&format!("host=127.0.0.1 port={} user=u password=change-me dbname=db", own.port()), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    // SHOW says the limit in force, with a unit as PostgreSQL writes it.
    let shown = async |q: &str| {
        pg.batch_execute(q).await.unwrap();
        match &pg.simple_query("SHOW statement_timeout").await.unwrap()[..] {
            [.., tokio_postgres::SimpleQueryMessage::Row(r), _] => r.get(0).unwrap().to_string(),
            other => panic!("{}", other.len()),
        }
    };
    let cap = shown("RESET statement_timeout").await;
    assert_eq!(cap, "30s", "the user's default timeout_ms");
    for q in ["SET statement_timeout = 0", "SET statement_timeout = 60000", "SET statement_timeout = '5min'"] {
        assert_eq!(shown(q).await, cap, "{q}: a session cannot raise the user's limit");
    }
    assert_eq!(shown("SET statement_timeout = 2500").await, "2500ms");
    let e = pg.batch_execute("SET statement_timeout = -1").await.unwrap_err();
    assert!(e.as_db_error().unwrap().message().contains("\"-1\""), "{e}");
    pg.batch_execute("SET statement_timeout = 100").await.unwrap();
    let values = (0..4_000).map(|i| format!("({i})")).collect::<Vec<_>>().join(", ");
    let cond = vec!["x >= 0"; 4_000].join(" AND ");
    let t = std::time::Instant::now();
    let e = pg.simple_query(&format!("SELECT count(*) FROM (VALUES {values}) v(x) WHERE {cond}")).await.unwrap_err();
    assert_eq!(e.code().map(|c| c.code()), Some("57014"), "{e}");
    assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
    let _ = std::fs::remove_dir_all(d);
}

async fn run_case(f: &Form) {
    let d = std::env::temp_dir().join(format!("oliviadb-limits-{}-{}", f.name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    std::fs::write(d.join("library/ADB.dbd"), DBD).unwrap();
    std::fs::write(d.join("view.psb"), PSB).unwrap();
    let cfg =
        json!({"replica": "replica", "library": "library", "users": [{"name": "u", "password": "plain:change-me", "psb": "view.psb", "timeout_ms": 10000}]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let (server, _) = oliviadb_sql::server::from_config(&d.join("sql.json"), oliviadb_sql::server::single()).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let sql_addr = l.local_addr().unwrap();
    std::thread::spawn(move || Arc::new(server).serve(l));

    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-limits"))).unwrap());
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key-a"),
        identity: Identity { tenant: "acme".into(), principal: "a".into(), teams: vec![], profiles: vec![Profile::Read] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly));
    app.memory_query.timeout_ms = Some(10_000);
    let app = Arc::new(with_dli(app, &d));
    let own = own_listener(&app, &d);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));

    let (pg, conn) =
        tokio_postgres::connect(&format!("host=127.0.0.1 port={} user=u password=change-me dbname=db", sql_addr.port()), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);

    let (own_pg, conn) =
        tokio_postgres::connect(&format!("host=127.0.0.1 port={} user=u password=change-me dbname=db", own.port()), tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(conn);
    own_pg.batch_execute("SET statement_timeout = 10000").await.unwrap();

    // Small (the generator writes the form right), what a stack of 2 MiB does not hold, and the body limit.
    for (n, small) in [(3, true), (3000.min(f.most()), false), (f.most(), false)] {
        let sql = f.sql(n);
        assert!(sql.len() < 1_000_000, "{}: {}", f.name, sql.len());

        let (st, body) = post(a, "/v1/memory/query", "", &json!({"sql": sql})).await;
        accept(f, small, "HTTP", (st != 200).then(|| sqlstate(&body)).as_deref());

        let v = "2026-07-28";
        let meta = json!({"io.modelcontextprotocol/protocolVersion": v, "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}});
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "memory_query", "arguments": {"sql": sql}, "_meta": meta}});
        let headers = format!("mcp-protocol-version: {v}\r\nmcp-method: tools/call\r\nmcp-name: memory_query\r\n");
        let (st, body) = post(a, "/mcp", &headers, &call).await;
        assert_eq!(st, 200, "{}: MCP: {}", f.name, &body[..body.len().min(400)]);
        let r: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let failed = r["result"]["isError"].as_bool() == Some(true) || !r["error"].is_null();
        accept(f, small, "MCP", failed.then(|| sqlstate(&body)).as_deref());

        let code = |e: tokio_postgres::Error| e.code().unwrap_or_else(|| panic!("{}: listener: {e}", f.name)).code().to_string();
        for (listener, pg) in [("sql-server", &pg), ("server", &own_pg)] {
            accept(f, small, &format!("{listener}, simple query"), pg.simple_query(&sql).await.err().map(code).as_deref());
            let prepared = match pg.prepare(&sql).await {
                Ok(st) if st.params().is_empty() => pg.query(&st, &[]).await.err(),
                Ok(_) => None,
                Err(e) => Some(e),
            };
            accept(f, small, &format!("{listener}, prepared"), prepared.map(code).as_deref());
        }
    }
    // The server answers after all of it.
    let (st, body) = post(a, "/v1/memory/query", "", &json!({"sql": "SELECT 1"})).await;
    assert_eq!(st, 200, "{body}");
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_list_and_nesting_of_the_grammar_is_answered_or_refused() {
    if let Ok(name) = std::env::var("OLIVIADB_LIMITS_CASE") {
        let f = FORMS.iter().find(|f| f.name == name).unwrap();
        run_case(f).await;
        return;
    }
    let me = std::env::current_exe().unwrap();
    let mut failed = vec![];
    // Only the forms named, while writing them (a space separated list).
    let only = std::env::var("OLIVIADB_LIMITS_ONLY").unwrap_or_default();
    for f in FORMS.iter().filter(|f| only.is_empty() || only.split(' ').any(|o| o == f.name)) {
        let out = std::process::Command::new(&me)
            .args(["--exact", "every_list_and_nesting_of_the_grammar_is_answered_or_refused", "--nocapture"])
            .env("OLIVIADB_LIMITS_CASE", f.name)
            .output()
            .unwrap();
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).into_owned();
            let lines: Vec<&str> = err.lines().filter(|l| l.contains("panicked") || l.contains("overflow") || l.starts_with(f.name)).collect();
            failed.push(format!("{} ({}): {}", f.name, out.status, lines.join(" | ").chars().take(500).collect::<String>()));
        }
    }
    assert!(failed.is_empty(), "{} forms failed:\n{}", failed.len(), failed.join("\n"));
}
