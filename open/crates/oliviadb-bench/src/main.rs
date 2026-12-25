// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-bench`: the same banking and agent-memory workloads against OliviaDB's network
//! API and against PostgreSQL, from outside both (docs/benchmarks.md, "OliviaDB and
//! PostgreSQL"; the containers: `bench/compose.yml`).
//!
//! ```text
//! oliviadb-bench load  --target pg|olivia [--customers N] [--accounts N] [--txns N] [--episodes N]
//! oliviadb-bench run   --target pg|olivia|olivia-native --workload W [--concurrency N] [--seconds S] [--rate R]
//! oliviadb-bench sweep --target pg|olivia --workload W [--concurrency N] [--seconds S] [--p99-ms 10,50]
//! ```
//!
//! Workloads: `dossier` (a customer, its accounts and the newest 100 transactions of each),
//! `payment` (insert a transaction and change the account's balance, one transaction;
//! OliviaDB: one request with a relative update), `payment-cas` (OliviaDB: read the
//! balance, then write it with an `unchanged` precondition, as before relative updates;
//! PostgreSQL: as `payment`),
//! `page` (a page of 50 customers after a random one), `lookup` (card number to customer
//! through a unique index), `range` (an account's transactions of one week), `counter`
//! (increments of 16 shared counters), `remember` and `recall` (agent memory), `cdc` (drain
//! the change stream; one consumer). `run` is a closed loop at fixed concurrency, or an open
//! loop at `--rate` requests per second (latency counted from the intended start, so a
//! server that falls behind is charged for the wait). `sweep` raises the rate until p99
//! passes each target and reports the highest rate that held it.
//!
//! Connections: `--pg "host=127.0.0.1 port=55432 ..."` and `--olivia 127.0.0.1:58443` with
//! `--key`, both over TLS (HTTP/1.1 with keep-alive; one connection per worker on either
//! side). The servers' certificates are self-signed and not verified: a benchmark on the
//! loopback interface, not a client to copy. `--container NAME` samples
//! `docker stats` during a run (CPU, memory, bytes written). Results are appended as JSON
//! lines to `--out` (default `bench-results.jsonl`).

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

mod dli;
mod native;
mod pgtext;
mod proto;
mod wire;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_postgres::{Client, Statement};

/// Accepts any server certificate (the benchmark's servers are self-signed, on loopback).
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn tls() -> Arc<rustls::ClientConfig> {
    static CFG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    CFG.get_or_init(|| {
        let p = Arc::new(rustls::crypto::ring::default_provider());
        let c = rustls::ClientConfig::builder_with_provider(p.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCert(p)))
            .with_no_client_auth();
        Arc::new(c)
    })
    .clone()
}

fn die(m: impl std::fmt::Display) -> ! {
    eprintln!("oliviadb-bench: {m}");
    std::process::exit(2)
}

#[derive(Clone)]
struct Args {
    target: String,
    workload: String,
    concurrency: usize,
    seconds: u64,
    rate: Option<f64>,
    pg: String,
    olivia: String,
    /// The native protocol's address (`--native`).
    native: String,
    /// The DL/I server's address (`--dli host:port` over TLS, or `unix:/path`) and the CA file
    /// of its certificate (`--ca`).
    dli: String,
    ca: Option<String>,
    /// The Redis facade's address (`--redis`).
    redis: String,
    /// The SQL projection's address on the OliviaDB server (`--sql host:port`): the user
    /// `bench` reads the data described by an OliviaDB schema (`--target olivia-sql`), the user
    /// `bench-dli` the data described by a DBD/PSB (`--target olivia-sql-dli`); the password is
    /// the key.
    sql: String,
    /// A server running as a process on this host (`--server-pid`): its CPU time per
    /// operation is reported (`server_cpu_us_per_op`).
    server_pid: Option<u32>,
    key: String,
    customers: u64,
    accounts: u64,
    txns: u64,
    days: u64,
    episodes: u64,
    container: Option<String>,
    out: String,
    p99: Vec<f64>,
}

fn args() -> (String, Args) {
    let a: Vec<String> = std::env::args().collect();
    let cmd = a.get(1).cloned().unwrap_or_else(|| die("usage: oliviadb-bench load|run|sweep --target pg|olivia ..."));
    let get = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let num = |k: &str, d: u64| get(k).map(|v| v.parse().unwrap_or_else(|_| die(format!("{k}: a number")))).unwrap_or(d);
    let target = get("--target").unwrap_or_else(|| die("--target pg|olivia|olivia-native"));
    const TARGETS: [&str; 8] = ["pg", "olivia", "olivia-native", "olivia-dli", "olivia-mcp", "olivia-redis", "olivia-sql", "olivia-sql-dli"];
    if !TARGETS.contains(&target.as_str()) {
        die(format!("--target {}", TARGETS.join("|")));
    }
    let args = Args {
        workload: get("--workload").unwrap_or_default(),
        concurrency: num("--concurrency", 16) as usize,
        seconds: num("--seconds", 30),
        rate: get("--rate").map(|r| r.parse().unwrap_or_else(|_| die("--rate: a number"))),
        pg: get("--pg").unwrap_or_else(|| "host=127.0.0.1 port=55432 user=bench password=bench dbname=bench sslmode=require".into()),
        olivia: get("--olivia").unwrap_or_else(|| "127.0.0.1:58443".into()),
        native: get("--native").unwrap_or_else(|| "127.0.0.1:57655".into()),
        dli: get("--dli").unwrap_or_else(|| "127.0.0.1:57656".into()),
        ca: get("--ca"),
        redis: get("--redis").unwrap_or_else(|| "127.0.0.1:6380".into()),
        sql: get("--sql").unwrap_or_else(|| "127.0.0.1:55433".into()),
        server_pid: get("--server-pid").map(|p| p.parse().unwrap_or_else(|_| die("--server-pid: a process id"))),
        key: get("--key").unwrap_or_else(|| "bench-only-key-0123456789".into()),
        customers: num("--customers", 10_000),
        accounts: num("--accounts", 2),
        txns: num("--txns", 100),
        days: num("--days", 90),
        episodes: num("--episodes", 20_000),
        container: get("--container"),
        out: get("--out").unwrap_or_else(|| "bench-results.jsonl".into()),
        p99: get("--p99-ms").unwrap_or_else(|| "10,50".into()).split(',').map(|v| v.parse().unwrap_or_else(|_| die("--p99-ms: numbers"))).collect(),
        target,
    };
    (cmd, args)
}

// ---- deterministic data ------------------------------------------------------------------

/// xorshift64*: the generator of every worker (seeded by its number).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn cust(i: u64) -> String {
    format!("C{i:011}")
}
fn acct(i: u64, j: u64) -> String {
    format!("A{i:011}-{j}")
}
fn pan(i: u64) -> String {
    format!("4{i:015}")
}
/// 2026-01-01T00:00:00Z in microseconds since the epoch.
const T0: i64 = 1_767_225_600_000_000;
const DAY: i64 = 86_400_000_000;

/// RFC 3339 with microseconds, UTC (days to civil date: H. Hinnant's algorithm).
fn ts(us: i64) -> String {
    let (days, rem) = (us.div_euclid(DAY), us.rem_euclid(DAY));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let s = rem / 1_000_000;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:06}Z", s / 3600, s / 60 % 60, s % 60, rem % 1_000_000)
}

/// Transaction k of an account: (posted, seq, amount, merchant, note).
fn txn(a: &Args, i: u64, j: u64, k: u64) -> (i64, i32, String, String, String) {
    let span = a.days as i64 * DAY;
    let posted = T0 + span * k as i64 / a.txns.max(1) as i64 + ((i * 7 + j * 3) % 1000) as i64 * 1000;
    let cents = (i * 31 + j * 17 + k * 13) % 50_000 + 100;
    (posted, k as i32, format!("{}.{:02}", cents / 100, cents % 100), format!("M{:06}", (i + k) % 5000), format!("payment {k}"))
}

const WORDS: &[&str] = &[
    "invoice",
    "refund",
    "travel",
    "card",
    "limit",
    "loan",
    "mortgage",
    "salary",
    "transfer",
    "branch",
    "address",
    "phone",
    "fraud",
    "dispute",
    "savings",
    "rate",
    "fee",
    "statement",
    "pension",
    "insurance",
    "deposit",
    "withdrawal",
    "currency",
    "budget",
];
fn episode(n: u64) -> (String, String, String) {
    let mut r = Rng(n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let ent = format!("P{:05}", n % 5000);
    let words: Vec<&str> = (0..12).map(|_| WORDS[r.below(WORDS.len() as u64) as usize]).collect();
    (ent.clone(), format!("{ent} asked about {}.", words.join(" ")), WORDS[r.below(WORDS.len() as u64) as usize].to_string())
}

// ---- connections -------------------------------------------------------------------------

struct Http {
    addr: String,
    /// Plain HTTP (`--olivia http://ADDR`: a server on loopback, for profiling).
    plain: bool,
    auth: String,
    send: Option<SendRequest<Full<Bytes>>>,
}

impl Http {
    fn new(addr: &str, key: &str) -> Http {
        let plain = addr.strip_prefix("http://");
        Http { addr: plain.unwrap_or(addr).into(), plain: plain.is_some(), auth: format!("Token {key}"), send: None }
    }

    async fn call(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        self.call_h(method, path, body, &[]).await
    }

    /// An MCP `tools/call` on `POST /mcp`: the tool's result.
    async fn mcp(&mut self, id: u64, name: &str, args: Value) -> Result<Value, String> {
        let (body, headers) = proto::mcp_call(id, name, args);
        let (s, v) = self.call_h("POST", "/mcp", Some(&body), &headers).await?;
        if s != 200 {
            return Err(format!("MCP {name}: {s} {v}"));
        }
        proto::mcp_result(v)
    }

    async fn call_h(&mut self, method: &str, path: &str, body: Option<&Value>, headers: &[(&'static str, String)]) -> Result<(u16, Value), String> {
        for attempt in 0..2 {
            if self.send.is_none() {
                let s = tokio::net::TcpStream::connect(&self.addr).await.map_err(|e| format!("connect {}: {e}", self.addr))?;
                s.set_nodelay(true).ok();
                let s = wire::Counted(s);
                let send = if self.plain {
                    let (send, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.map_err(|e| e.to_string())?;
                    tokio::spawn(conn);
                    send
                } else {
                    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
                    let s = tokio_rustls::TlsConnector::from(tls()).connect(name, s).await.map_err(|e| format!("TLS {}: {e}", self.addr))?;
                    let (send, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.map_err(|e| e.to_string())?;
                    tokio::spawn(conn);
                    send
                };
                self.send = Some(send);
            }
            let b = body.map(|v| Bytes::from(v.to_string())).unwrap_or_default();
            let mut req = hyper::Request::builder()
                .method(method)
                .uri(path)
                .header("host", &self.addr)
                .header("authorization", &self.auth)
                .header("content-type", "application/json");
            for (k, v) in headers {
                req = req.header(*k, v);
            }
            let req = req.body(Full::new(b)).map_err(|e| e.to_string())?;
            let send = self.send.as_mut().unwrap();
            if send.ready().await.is_err() {
                self.send = None;
                continue;
            }
            match send.send_request(req).await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let bytes = resp.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
                    let v = if bytes.is_empty() {
                        Value::Null
                    } else {
                        serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()))
                    };
                    return Ok((status, v));
                }
                Err(e) if attempt == 0 => {
                    self.send = None;
                    let _ = e;
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("no connection".into())
    }

    async fn ok(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let (s, v) = self.call(method, path, body).await?;
        if (200..300).contains(&s) { Ok(v) } else { Err(format!("{method} {path}: {s} {v}")) }
    }
}

struct Pg {
    c: Client,
    st: HashMap<&'static str, Statement>,
    /// The statements this connection prepares: PostgreSQL's tables, or OliviaDB's SQL
    /// projection of either schema kind.
    sql: &'static [(&'static str, &'static str)],
    /// The DL/I bank's keys (BANKDB through the projection) instead of the native ones.
    dli: bool,
}

impl Pg {
    async fn connect(url: &str) -> Result<Pg, String> {
        // As `tokio_postgres::connect` does, on a TCP stream whose traffic is counted (wire.rs).
        use tokio_postgres::tls::MakeTlsConnect;
        let cfg: tokio_postgres::Config = url.parse().map_err(|e| format!("postgres: {e}"))?;
        let host = match cfg.get_hosts().first() {
            Some(tokio_postgres::config::Host::Tcp(h)) => h.clone(),
            _ => return Err("postgres: a TCP host is needed".into()),
        };
        let port = cfg.get_ports().first().copied().unwrap_or(5432);
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(|e| format!("postgres {host}:{port}: {e}"))?;
        tcp.set_nodelay(true).ok();
        let mut mk = tokio_postgres_rustls::MakeRustlsConnect::new((*tls()).clone());
        let t = <_ as MakeTlsConnect<wire::Counted<tokio::net::TcpStream>>>::make_tls_connect(&mut mk, &host).map_err(|e| format!("postgres: {e}"))?;
        let (c, conn) = cfg.connect_raw(wire::Counted(tcp), t).await.map_err(|e| format!("postgres: {e}"))?;
        tokio::spawn(conn);
        Ok(Pg { c, st: HashMap::new(), sql: PG_SQL, dli: false })
    }

    async fn stmt(&mut self, name: &'static str) -> Result<Statement, String> {
        if let Some(s) = self.st.get(name) {
            return Ok(s.clone());
        }
        let sql = self.sql.iter().find(|(n, _)| *n == name).map(|(_, s)| *s).ok_or_else(|| format!("{name}: not an operation of this target"))?;
        let s = self
            .c
            .prepare(sql)
            .await
            .map_err(|e| format!("{name}: {}", e.as_db_error().map_or_else(|| e.to_string(), |d| format!("{}: {}", d.code().code(), d.message()))))?;
        self.st.insert(name, s.clone());
        Ok(s)
    }
}

/// The PostgreSQL statements (prepared once per connection).
const PG_SQL: &[(&str, &str)] = &[
    (
        // What OliviaDB's dossier returns (tree=true&each=100): the customer, at most 100 of
        // its accounts (by number), at most the newest 100 transactions of each, at most 100
        // of its cards (by pan). One statement, no cartesian product: transaction rows ('T',
        // each with its account and customer) and card rows ('C') under UNION ALL.
        "dossier_full",
        "SELECT 'T' AS kind, c.name, c.branch, a.number, a.currency, a.balance::text, t.posted::text, t.seq, t.amount::text, t.merchant, t.note, NULL::varchar AS pan \
         FROM customer c \
         CROSS JOIN LATERAL (SELECT number, currency, balance FROM account WHERE account.customer_id = c.id ORDER BY number LIMIT 100) a \
         LEFT JOIN LATERAL (SELECT posted, seq, amount, merchant, note FROM txn \
           WHERE txn.customer_id = c.id AND txn.number = a.number ORDER BY posted DESC, seq LIMIT 100) t ON true \
         WHERE c.id = $1 \
         UNION ALL \
         SELECT 'C', c.name, c.branch, k.number, NULL, NULL, NULL, NULL, NULL, NULL, NULL, k.pan \
         FROM customer c CROSS JOIN LATERAL (SELECT pan, number FROM card WHERE card.customer_id = c.id ORDER BY pan LIMIT 100) k \
         WHERE c.id = $1",
    ),
    (
        "dossier",
        "SELECT c.name, c.branch, a.number, a.currency, a.balance::text, t.posted::text, t.seq, t.amount::text, t.merchant, t.note \
         FROM customer c JOIN account a ON a.customer_id = c.id \
         CROSS JOIN LATERAL (SELECT posted, seq, amount, merchant, note FROM txn \
           WHERE txn.customer_id = a.customer_id AND txn.number = a.number ORDER BY posted DESC, seq LIMIT 100) t \
         WHERE c.id = $1 ORDER BY a.number, t.posted DESC, t.seq",
    ),
    ("pay_balance", "UPDATE account SET balance = balance - ($3::text)::numeric WHERE customer_id = $1 AND number = $2"),
    (
        "pay_txn",
        "INSERT INTO txn (customer_id, number, posted, seq, amount, merchant, note) VALUES ($1, $2, ($3::text)::timestamptz, $4, ($5::text)::numeric, $6, $7)",
    ),
    ("page", "SELECT id, name, branch FROM customer WHERE id > $1 ORDER BY id LIMIT 50"),
    ("lookup", "SELECT c.id, c.name, c.branch FROM card k JOIN customer c ON c.id = k.customer_id WHERE k.pan = $1"),
    (
        "range",
        "SELECT posted::text, seq, amount::text, merchant, note FROM txn WHERE customer_id = $1 AND number = $2 \
         AND posted >= ($3::text)::timestamptz AND posted < ($4::text)::timestamptz ORDER BY posted DESC, seq",
    ),
    ("counter", "INSERT INTO counter (name, n) VALUES ($1, 1) ON CONFLICT (name) DO UPDATE SET n = counter.n + 1"),
    ("episode", "INSERT INTO episode (thread, step_id, text) VALUES ($1, $2, $3) ON CONFLICT (step_id) DO NOTHING RETURNING id"),
    ("fact", "INSERT INTO fact (episode_id, entity, attr, value) VALUES ($1, $2, $3, $4)"),
    (
        "recall",
        "SELECT e.id, e.text, ts_rank(e.tsv, q) AS r FROM episode e, plainto_tsquery('english', $1) q \
         WHERE e.tsv @@ q ORDER BY r DESC, e.id DESC LIMIT 10",
    ),
    ("cdc", "SELECT count(*) FILTER (WHERE data LIKE 'table %') FROM pg_logical_slot_get_changes('bench', NULL, 1000)"),
];

/// The same operations through OliviaDB's SQL projection (`oliviadb-server`'s `sql` section,
/// docs/sql.md) over data described by an OliviaDB schema (`bench/bench.olv`: schema
/// `customer`, a table per node type): a customer by key, a page of 50 after a random one (as
/// the native listing `limit=50&after=`), a customer by card number (the unique index
/// `card_by_pan`).
const OLV_SQL: &[(&str, &str)] = &[
    ("get", "SELECT id, name, branch FROM customer.customer WHERE id = $1"),
    ("page", "SELECT id, name, branch FROM customer.customer WHERE id > $1 ORDER BY id LIMIT 50"),
    ("lookup", "SELECT c.id, c.name, c.branch FROM customer.card k JOIN customer.customer c ON c.id = k.customer_id WHERE k.pan = $1"),
];

/// ... and over data described by a DBD/PSB (BANKDB, schema `bankdb`, a table per segment
/// type): a customer by key (as GU), 50 customers from a random one (as GU and 49 GN).
/// BANKDB has no secondary index, so no unique lookup.
const OLV_DLI_SQL: &[(&str, &str)] =
    &[("get", "SELECT * FROM bankdb.customer WHERE custno = $1"), ("page", "SELECT * FROM bankdb.customer WHERE custno >= $1 ORDER BY custno LIMIT 50")];

enum Conn {
    Pg(Pg),
    Olv(Http),
    /// The native protocol (`--target olivia-native`, `--native ADDR`).
    Nat(native::Conn),
    /// DL/I programs through the DL/I server (`--target olivia-dli`, `--dli ADDR`).
    Dli(Box<dli::Dli>),
    /// MCP tool calls on `POST /mcp` (`--target olivia-mcp`, the HTTP address).
    Mcp(Http),
    /// The Redis facade (`--target olivia-redis`, `--redis ADDR`).
    Redis(proto::Resp),
}

async fn connect(a: &Args) -> Result<Conn, String> {
    match a.target.as_str() {
        "pg" => Ok(Conn::Pg(Pg::connect(&a.pg).await?)),
        "olivia-sql" | "olivia-sql-dli" => {
            let dli = a.target == "olivia-sql-dli";
            let (host, port) = a.sql.rsplit_once(':').ok_or("--sql: host:port")?;
            let user = if dli { "bench-dli" } else { "bench" };
            let url =
                format!("host={host} port={port} user={user} password='{}' dbname=bench sslmode=require", a.key.replace('\\', "\\\\").replace('\'', "\\'"));
            let mut p = Pg::connect(&url).await?;
            (p.sql, p.dli) = (if dli { OLV_DLI_SQL } else { OLV_SQL }, dli);
            Ok(Conn::Pg(p))
        }
        // TLS as the PostgreSQL client and the HTTP client use it.
        "olivia-native" => Ok(Conn::Nat(native::Conn::connect(&a.native, &a.key, Some(tls())).await?)),
        "olivia-mcp" => Ok(Conn::Mcp(Http::new(&a.olivia, &a.key))),
        "olivia-redis" => Ok(Conn::Redis(proto::Resp::connect(&a.redis, &a.key, tls()).await?)),
        "olivia-dli" => {
            let (addr, key, ca) = (a.dli.clone(), a.key.clone(), a.ca.clone());
            let d = tokio::task::spawn_blocking(move || dli::Dli::connect(&addr, &key, ca.as_deref())).await.map_err(|e| e.to_string())??;
            Ok(Conn::Dli(Box::new(d)))
        }
        _ => Ok(Conn::Olv(Http::new(&a.olivia, &a.key))),
    }
}

fn pct(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

// ---- workloads ---------------------------------------------------------------------------

/// Per-worker state carried between operations (the change stream position, sequence numbers).
struct Ctx {
    worker: u64,
    seq: u64,
    pos: String,
}

/// One operation; returns how many items it handled (change events for `cdc`, else 1).
async fn op(a: &Args, c: &mut Conn, w: &str, r: &mut Rng, x: &mut Ctx) -> Result<u64, String> {
    let i = r.below(a.customers);
    let j = r.below(a.accounts);
    match (c, w) {
        (Conn::Dli(d), w) => return tokio::task::block_in_place(|| dli_op(d, w, i, j, r)),
        // ---- the protocol benchmark's operations (bench/protocols) ----
        // A customer by key.
        (Conn::Nat(n), "get") => {
            if n.rows(1, &format!("Customer/{}", cust(i)), &[], b"").await?.is_empty() {
                return Err(format!("no customer {}", cust(i)));
            }
        }
        // MCP: the server's data tools (docs/mcp.md, "Data of the server"), the same reads as
        // the routes.
        (Conn::Mcp(h), "get") => {
            x.seq += 1;
            let v = h.mcp(x.seq, "aggregate_read", json!({"path": format!("Customer/{}", cust(i))})).await?;
            if v["structuredContent"]["key"].is_null() {
                return Err(format!("no customer {}: {v}", cust(i)));
            }
        }
        (Conn::Mcp(h), "page") => {
            x.seq += 1;
            h.mcp(x.seq, "aggregate_read", json!({"path": "Customer", "limit": 50, "after": cust(i)})).await?;
        }
        (Conn::Mcp(h), "lookup") => {
            x.seq += 1;
            let v = h.mcp(x.seq, "aggregate_lookup", json!({"index": "card_by_pan", "key": pan(i)})).await?;
            if v["structuredContent"]["results"].as_array().is_none_or(|n| n.is_empty()) {
                return Err(format!("no card {}: {v}", pan(i)));
            }
        }
        (Conn::Olv(h), "get") => {
            h.ok("GET", &format!("/v1/aggregates/Customer/{}", cust(i)), None).await?;
        }
        (Conn::Redis(c), "get") => match c.cmd(&[b"GET", format!("Customer/{}", cust(i)).as_bytes()]).await? {
            proto::Reply::Bulk(Some(_)) => {}
            o => return Err(format!("GET: {o:?}")),
        },
        // One account's balance changed, committed (a write of one node).
        (Conn::Nat(n), "write") => {
            let body = json!({"ops": [{"op": "update", "path": format!("Customer/{}/Account/{}", cust(i), acct(i, j)), "add": {"balance": "-1.25"}}]});
            let st = n.write(4, "", &[], body.to_string().as_bytes()).await?;
            if st != 200 {
                return Err(format!("write: {st}"));
            }
        }
        (Conn::Olv(h), "write") => {
            let body = json!({"ops": [{"op": "update", "path": format!("Customer/{}/Account/{}", cust(i), acct(i, j)), "add": {"balance": "-1.25"}}]});
            h.ok("POST", "/v1/txn", Some(&body)).await?;
        }
        (Conn::Redis(c), "write") => {
            let k = format!("Customer/{}/Account/{}", cust(i), acct(i, j));
            match c.cmd(&[b"SET", k.as_bytes(), br#"{"balance": "100.00"}"#, b"XX"]).await? {
                proto::Reply::Ok(_) => {}
                o => return Err(format!("SET: {o:?}")),
            }
        }
        // The payment as a Redis transaction: the account's fields and a new transaction.
        (Conn::Redis(c), "payment") => {
            x.seq += 1;
            let p = format!("Customer/{}/Account/{}", cust(i), acct(i, j));
            let posted = ts(T0 + a.days as i64 * DAY + now_us());
            let seq = (x.worker * 1_000_000 + x.seq % 1_000_000) as i32;
            c.cmd(&[b"MULTI"]).await?;
            c.cmd(&[b"SET", p.as_bytes(), br#"{"balance": "100.00"}"#, b"XX"]).await?;
            let t = format!("{p}/Txn/{posted},{seq}");
            c.cmd(&[b"SET", t.as_bytes(), br#"{"amount": "1.25", "merchant": "M000001", "note": "bench payment"}"#, b"NX"]).await?;
            match c.cmd(&[b"EXEC"]).await? {
                proto::Reply::Array(Some(v)) if v.iter().all(|r| matches!(r, proto::Reply::Ok(_))) => {}
                o => return Err(format!("EXEC: {o:?}")),
            }
        }
        // Agent state: one document written, one read (keys s0..s99 of the worker's
        // principal; `state-put` runs before `state-get` and writes each of them in its first
        // thousand operations).
        (Conn::Olv(h), "state-put") => {
            h.ok("POST", "/v1/state/put", Some(&json!({"namespace": ["bench"], "key": format!("s{}", i % 100), "value": {"step": i, "note": "bench state"}})))
                .await?;
        }
        (Conn::Mcp(h), "state-put") => {
            x.seq += 1;
            h.mcp(x.seq, "state_put", json!({"namespace": ["bench"], "key": format!("s{}", i % 100), "value": {"step": i, "note": "bench state"}})).await?;
        }
        (Conn::Olv(h), "state-get") => {
            h.ok("POST", "/v1/state/get", Some(&json!({"namespace": ["bench"], "key": format!("s{}", i % 100)}))).await?;
        }
        (Conn::Mcp(h), "state-get") => {
            x.seq += 1;
            h.mcp(x.seq, "state_get", json!({"namespace": ["bench"], "key": format!("s{}", i % 100)})).await?;
        }
        (Conn::Mcp(h), "counter") => {
            x.seq += 1;
            h.mcp(
                x.seq,
                "state_update",
                json!({"namespace": ["counters"], "key": format!("c{}", i % 16), "ops": [{"op": "inc", "path": "/n", "by": 1}], "create": true}),
            )
            .await?;
        }
        (Conn::Mcp(h), "recall") => {
            x.seq += 1;
            let q = format!("{} {}", WORDS[r.below(WORDS.len() as u64) as usize], WORDS[r.below(WORDS.len() as u64) as usize]);
            h.mcp(x.seq, "memory_recall", json!({"query": q, "budget": 500})).await?;
        }
        // Mem0-compatible routes: an add (one memory, no extraction) and a search.
        (Conn::Olv(h), "mem0-add") => {
            let (_, text, _) = episode(i);
            h.ok("POST", "/v3/memories/add/", Some(&json!({"messages": [{"role": "user", "content": text}], "user_id": format!("u{}", i % 100)}))).await?;
        }
        (Conn::Olv(h), "mem0-search") => {
            let q = format!("{} {}", WORDS[r.below(WORDS.len() as u64) as usize], WORDS[r.below(WORDS.len() as u64) as usize]);
            h.ok("POST", "/v3/memories/search/", Some(&json!({"query": q, "filters": {"user_id": format!("u{}", i % 100)}}))).await?;
        }
        (Conn::Pg(p), "dossier") => {
            let s = p.stmt("dossier_full").await?;
            let rows = pgtext::nodes(&p.c.query(&s, &[&cust(i)]).await.map_err(|e| e.to_string())?, "dossier")?;
            if rows.is_empty() {
                return Err(format!("no dossier for {}", cust(i)));
            }
        }
        (Conn::Pg(p), "dossier-calls") => {
            let s = p.stmt("dossier").await?;
            let rows = pgtext::nodes(&p.c.query(&s, &[&cust(i)]).await.map_err(|e| e.to_string())?, "dossier")?;
            if rows.is_empty() {
                return Err(format!("no dossier for {}", cust(i)));
            }
        }
        (Conn::Olv(h), "dossier") => {
            // The whole aggregate in one request: the customer with its subtree, at most the
            // newest 100 of each listing (an account's transactions are newest first by key;
            // the customer's card comes with it).
            let c = cust(i);
            let v = h.ok("GET", &format!("/v1/aggregates/Customer/{c}?tree=true&each=100"), None).await?;
            if v["children"]["Account"].as_array().is_none_or(|a| a.is_empty()) {
                return Err(format!("no accounts in the dossier of {c}"));
            }
        }
        (Conn::Olv(h), "dossier-calls") => {
            // The dossier as separate requests: the customer, its accounts, each account's
            // newest 100 transactions (the form of the results up to 2026-12-02).
            let c = cust(i);
            h.ok("GET", &format!("/v1/aggregates/Customer/{c}"), None).await?;
            let accts = h.ok("GET", &format!("/v1/aggregates/Customer/{c}/Account?limit=100"), None).await?;
            for n in accts["nodes"].as_array().cloned().unwrap_or_default() {
                let num = n["key"]["number"].as_str().map(String::from).or_else(|| n["key"].as_str().map(String::from)).ok_or("account key")?;
                h.ok("GET", &format!("/v1/aggregates/Customer/{c}/Account/{}/Txn?limit=100", pct(&num)), None).await?;
            }
        }
        (Conn::Pg(p), "payment" | "payment-cas") => {
            let (s1, s2) = (p.stmt("pay_balance").await?, p.stmt("pay_txn").await?);
            x.seq += 1;
            let (cu, ac) = (cust(i), acct(i, j));
            let posted = ts(T0 + a.days as i64 * DAY + now_us());
            let seq = (x.worker * 1_000_000 + x.seq % 1_000_000) as i32;
            let tx = p.c.transaction().await.map_err(|e| e.to_string())?;
            tx.execute(&s1, &[&cu, &ac, &"1.25"]).await.map_err(|e| e.to_string())?;
            tx.execute(&s2, &[&cu, &ac, &posted, &seq, &"1.25", &"M000001", &"bench payment"]).await.map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }
        (Conn::Olv(h), "payment") => {
            x.seq += 1;
            let p = format!("Customer/{}/Account/{}", cust(i), acct(i, j));
            let posted = ts(T0 + a.days as i64 * DAY + now_us());
            let seq = (x.worker * 1_000_000 + x.seq % 1_000_000) as i32;
            // The balance changed relatively, as PostgreSQL's `balance = balance - x`.
            let body = json!({"ops": [
                {"op": "update", "path": p, "add": {"balance": "-1.25"}},
                {"op": "insert", "path": format!("{p}/Txn/{},{seq}", pct(&posted)), "fields": {"amount": "1.25", "merchant": "M000001", "note": "bench payment"}},
            ]});
            h.ok("POST", "/v1/txn", Some(&body)).await?;
        }
        (Conn::Olv(h), "payment-cas") => {
            x.seq += 1;
            let path = format!("/v1/aggregates/Customer/{}/Account/{}", cust(i), acct(i, j));
            let posted = ts(T0 + a.days as i64 * DAY + now_us());
            let seq = (x.worker * 1_000_000 + x.seq % 1_000_000) as i32;
            // Read the balance, write it back changed with the new transaction, on the
            // condition that the account did not change since (412: read again).
            for _ in 0..50 {
                let acc = h.ok("GET", &path, None).await?;
                let bal = acc["fields"]["balance"].as_str().ok_or("balance")?;
                let ver = acc["version"].clone();
                let nb = cents_text(parse_cents(bal)? - 125);
                let p = path.trim_start_matches("/v1/aggregates/");
                let body = json!({"ops": [
                    {"op": "unchanged", "path": p, "since": ver},
                    {"op": "update", "path": p, "fields": {"balance": nb}},
                    {"op": "insert", "path": format!("{p}/Txn/{},{seq}", pct(&posted)), "fields": {"amount": "1.25", "merchant": "M000001", "note": "bench payment"}},
                ]});
                let (s, v) = h.call("POST", "/v1/txn", Some(&body)).await?;
                match s {
                    200..=299 => return Ok(1),
                    412 | 409 => continue,
                    _ => return Err(format!("payment: {s} {v}")),
                }
            }
            return Err("payment: 50 conflicts in a row".into());
        }
        (Conn::Pg(p), "get") => {
            let s = p.stmt("get").await?;
            let id = if p.dli { dli::cust(i) } else { cust(i) };
            if pgtext::nodes(&p.c.query(&s, &[&id]).await.map_err(|e| e.to_string())?, "customer")?.is_empty() {
                return Err(format!("no customer {id}"));
            }
        }
        (Conn::Pg(p), "page") => {
            let s = p.stmt("page").await?;
            let id = if p.dli { dli::cust(i) } else { cust(i) };
            pgtext::nodes(&p.c.query(&s, &[&id]).await.map_err(|e| e.to_string())?, "customer")?;
        }
        (Conn::Olv(h), "page") => {
            h.ok("GET", &format!("/v1/aggregates/Customer?limit=50&after={}", cust(i)), None).await?;
        }
        (Conn::Pg(p), "lookup") => {
            let s = p.stmt("lookup").await?;
            if pgtext::nodes(&p.c.query(&s, &[&pan(i)]).await.map_err(|e| e.to_string())?, "customer")?.is_empty() {
                return Err(format!("no card {}", pan(i)));
            }
        }
        (Conn::Olv(h), "lookup") => {
            let v = h.ok("GET", &format!("/v1/lookup/card_by_pan?key={}", pan(i)), None).await?;
            if v["results"].as_array().is_none_or(|n| n.is_empty()) {
                return Err(format!("no card {}: {v}", pan(i)));
            }
        }
        (Conn::Pg(p), "range") => {
            let s = p.stmt("range").await?;
            let from = T0 + r.below(a.days.saturating_sub(7).max(1)) as i64 * DAY;
            pgtext::nodes(&p.c.query(&s, &[&cust(i), &acct(i, j), &ts(from), &ts(from + 7 * DAY)]).await.map_err(|e| e.to_string())?, "txn")?;
        }
        (Conn::Olv(h), "range") => {
            // The week as a key range, as PostgreSQL's statement bounds it: newest first,
            // from after the end of the week (after its last possible key) through its first
            // day (`to`, the leading key part), the pages followed by `next` until the listing
            // ends. Pages of 16: a week holds about 8 of an account's 100 transactions over 90 days.
            let from = T0 + r.below(a.days.saturating_sub(7).max(1)) as i64 * DAY;
            let mut after = format!("{},2147483647", pct(&ts(from + 7 * DAY)));
            let to = pct(&ts(from));
            let base = format!("/v1/aggregates/Customer/{}/Account/{}/Txn", cust(i), acct(i, j));
            loop {
                let v = h.ok("GET", &format!("{base}?limit=16&after={after}&to={to}"), None).await?;
                match v["next"].as_str() {
                    Some(nx) => after = pct(nx),
                    None => break,
                }
            }
        }
        (Conn::Pg(p), "counter") => {
            let s = p.stmt("counter").await?;
            p.c.execute(&s, &[&format!("c{}", i % 16)]).await.map_err(|e| e.to_string())?;
        }
        (Conn::Olv(h), "counter") => {
            let body = json!({"namespace": ["counters"], "key": format!("c{}", i % 16), "ops": [{"op": "inc", "path": "/n", "by": 1}], "create": true});
            h.ok("POST", "/v1/state/update", Some(&body)).await?;
        }
        (c, "remember") => {
            x.seq += 1;
            let n = a.episodes + x.worker * 100_000_000 + x.seq + now_us() as u64 % 1000 * 1_000_000_000_000;
            remember(c, n).await?;
        }
        (Conn::Pg(p), "recall") => {
            let s = p.stmt("recall").await?;
            let q = format!("{} {}", WORDS[r.below(WORDS.len() as u64) as usize], WORDS[r.below(WORDS.len() as u64) as usize]);
            pgtext::nodes(&p.c.query(&s, &[&q]).await.map_err(|e| e.to_string())?, "episode")?;
        }
        (Conn::Olv(h), "recall") => {
            let q = format!("{} {}", WORDS[r.below(WORDS.len() as u64) as usize], WORDS[r.below(WORDS.len() as u64) as usize]);
            h.ok("POST", "/v1/memory/recall", Some(&json!({"query": q, "budget": 500}))).await?;
        }
        (Conn::Pg(p), "cdc") => {
            let s = p.stmt("cdc").await?;
            let n: i64 = p.c.query_one(&s, &[]).await.map_err(|e| e.to_string())?.get(0);
            return Ok(n as u64);
        }
        (Conn::Olv(h), "cdc") => {
            // From the start of the history kept, as PostgreSQL's slot holds every change since
            // its creation.
            let from = if x.pos.is_empty() { "start".to_string() } else { pct(&x.pos) };
            let v = h.ok("GET", &format!("/v1/changes?path=Customer&limit=1000&from={from}"), None).await?;
            let n = v["changes"].as_array().map_or(0, |e| e.len());
            if let Some(p) = v["position"].as_str() {
                x.pos = p.to_string();
            }
            return Ok(n as u64);
        }
        (Conn::Nat(n), "dossier") => {
            let c = cust(i);
            let nodes = n.rows(1, &format!("Customer/{c}"), &[("tree", "true"), ("each", "100")], b"").await?;
            if !nodes.iter().any(|x| x.type_name == "Account") {
                return Err(format!("no accounts in the dossier of {c}"));
            }
        }
        (Conn::Nat(n), "page") => {
            n.rows(1, "Customer", &[("limit", "50"), ("after", &cust(i))], b"").await?;
        }
        (Conn::Nat(n), "lookup") => {
            if n.rows(2, "card_by_pan", &[("key", &pan(i))], b"").await?.is_empty() {
                return Err(format!("no card {}", pan(i)));
            }
        }
        (Conn::Nat(n), "range") => {
            // As over HTTP: the week as a key range (`after` its end, `to` its first day),
            // pages of 16 followed by `next` until the listing ends.
            let from = T0 + r.below(a.days.saturating_sub(7).max(1)) as i64 * DAY;
            let mut after = format!("{},2147483647", pct(&ts(from + 7 * DAY)));
            let to = pct(&ts(from));
            let path = format!("Customer/{}/Account/{}/Txn", cust(i), acct(i, j));
            loop {
                n.rows(1, &path, &[("limit", "16"), ("after", &after), ("to", &to)], b"").await?;
                match n.next.take() {
                    Some(nx) => after = nx,
                    None => break,
                }
            }
        }
        (Conn::Nat(n), "payment") => {
            x.seq += 1;
            let p = format!("Customer/{}/Account/{}", cust(i), acct(i, j));
            let posted = ts(T0 + a.days as i64 * DAY + now_us());
            let seq = (x.worker * 1_000_000 + x.seq % 1_000_000) as i32;
            let body = json!({"ops": [
                {"op": "update", "path": p, "add": {"balance": "-1.25"}},
                {"op": "insert", "path": format!("{p}/Txn/{},{seq}", pct(&posted)), "fields": {"amount": "1.25", "merchant": "M000001", "note": "bench payment"}},
            ]});
            let st = n.write(4, "", &[], body.to_string().as_bytes()).await?;
            if st != 200 {
                return Err(format!("payment: {st}"));
            }
        }
        (Conn::Nat(n), "cdc") => {
            return n.changes("Customer", 1000, std::time::Duration::from_millis(50)).await;
        }
        (_, w) => return Err(format!("unknown workload {w}")),
    }
    Ok(1)
}

fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64 % (365 * DAY)
}

fn parse_cents(s: &str) -> Result<i64, String> {
    let neg = s.starts_with('-');
    let t = s.trim_start_matches('-');
    let (w, f) = t.split_once('.').unwrap_or((t, "0"));
    let v = w.parse::<i64>().map_err(|e| format!("{s}: {e}"))? * 100 + format!("{f:0<2}")[..2].parse::<i64>().map_err(|e| format!("{s}: {e}"))?;
    Ok(if neg { -v } else { v })
}

fn cents_text(c: i64) -> String {
    format!("{}{}.{:02}", if c < 0 { "-" } else { "" }, c.abs() / 100, c.abs() % 100)
}

async fn remember(c: &mut Conn, n: u64) -> Result<(), String> {
    let (ent, text, topic) = episode(n);
    let step = format!("s{n}");
    match c {
        Conn::Nat(_) | Conn::Dli(_) | Conn::Redis(_) => {
            return Err("remember: agent memory is served over HTTP and MCP, not this protocol (use --target olivia)".into());
        }
        Conn::Mcp(h) => {
            let args = json!({"step_id": step, "thread": format!("t{}", n % 100), "text": text, "entities": [ent],
                              "facts": [{"entity": ent, "attr": "topic", "value": topic}]});
            h.mcp(n, "memory_remember", args).await?;
        }
        Conn::Pg(p) => {
            let (s1, s2) = (p.stmt("episode").await?, p.stmt("fact").await?);
            let tx = p.c.transaction().await.map_err(|e| e.to_string())?;
            let rows = tx.query(&s1, &[&format!("t{}", n % 100), &step, &text]).await.map_err(|e| e.to_string())?;
            if let Some(row) = rows.first() {
                let id: i64 = row.get(0);
                tx.execute(&s2, &[&id, &ent, &"topic", &topic]).await.map_err(|e| e.to_string())?;
            }
            tx.commit().await.map_err(|e| e.to_string())?;
        }
        Conn::Olv(h) => {
            let body = json!({"step_id": step, "thread": format!("t{}", n % 100), "text": text, "entities": [ent],
                              "facts": [{"entity": ent, "attr": "topic", "value": topic}]});
            h.ok("POST", "/v1/memory/remember", Some(&body)).await?;
        }
    }
    Ok(())
}

// ---- loading -----------------------------------------------------------------------------

async fn load(a: &Args) -> Result<(), String> {
    let t = Instant::now();
    let par = a.concurrency.max(1) as u64;
    let a2 = Arc::new(a.clone());
    let mut hs = vec![];
    for w in 0..par {
        let a = a2.clone();
        hs.push(tokio::spawn(async move {
            let mut c = connect(&a).await?;
            let mut i = w;
            while i < a.customers {
                load_customer(&a, &mut c, i).await?;
                i += par;
            }
            let mut n = w;
            while n < a.episodes {
                remember(&mut c, n).await?;
                n += par;
            }
            Ok::<(), String>(())
        }));
    }
    for h in hs {
        h.await.map_err(|e| e.to_string())??;
    }
    eprintln!("loaded {} customers, {} episodes into {} in {:.1} s", a.customers, a.episodes, a.target, t.elapsed().as_secs_f64());
    Ok(())
}

/// One DL/I operation: `get` (GU of a customer by key), `page` (50 customers from a random one:
/// GU then GN), `write` (GHU and REPL of an account's balance, committed), `txn` (the balance
/// and a new transaction under it, committed).
fn dli_op(d: &mut dli::Dli, w: &str, i: u64, j: u64, r: &mut Rng) -> Result<u64, String> {
    let mut io = vec![0u8; 200];
    let cs = dli::ssa("CUSTOMER", "CUSTNO", &dli::cust(i));
    match w {
        "get" => d.ok("GU", &mut io, &[&cs])?,
        "page" => {
            d.ok("GU", &mut io, &[&format!("CUSTOMER(CUSTNO  >={})", dli::cust(i))])?;
            for _ in 1..50 {
                if d.call("GN", &mut io, &["CUSTOMER "])? != *b"  " {
                    break;
                }
            }
        }
        "write" | "txn" => {
            let a = dli::ssa("ACCOUNT", "ACCTNO", &dli::acct(i, j));
            d.ok("GHU", &mut io, &[&cs, &a])?;
            let bal: u64 = std::str::from_utf8(&io[12..27]).ok().and_then(|t| t.parse().ok()).ok_or("balance")?;
            io[12..27].copy_from_slice(format!("{:015}", bal + 1).as_bytes());
            d.ok("REPL", &mut io, &[])?;
            if w == "txn" {
                // A new transaction under the account, its number beyond the loaded ones.
                let k = dli::TXNS + 1 + r.below(1 << 40);
                let mut t = dli::txn_data(i, j, k);
                d.ok("ISRT", &mut t, &[&cs, &a, "TXN      "])?;
            }
            d.sync()?;
        }
        o => return Err(format!("workload {o}: not one of DL/I's (get, page, write, txn)")),
    }
    Ok(1)
}

async fn load_customer(a: &Args, c: &mut Conn, i: u64) -> Result<(), String> {
    let (cu, name, branch) = (cust(i), format!("Customer {i}"), format!("B{:03}", i % 200));
    match c {
        Conn::Nat(_) | Conn::Mcp(_) | Conn::Redis(_) => return Err("load with --target olivia (the same data serves every front end)".into()),
        Conn::Dli(d) => return tokio::task::block_in_place(|| d.load(i, i + 1)),
        Conn::Pg(p) => {
            let tx = p.c.transaction().await.map_err(|e| e.to_string())?;
            tx.execute("INSERT INTO customer (id, name, branch) VALUES ($1, $2, $3)", &[&cu, &name, &branch]).await.map_err(|e| e.to_string())?;
            let (mut cid, mut num, mut posted, mut seq, mut amt, mut mer, mut note) = (vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
            for j in 0..a.accounts {
                tx.execute("INSERT INTO account (customer_id, number, currency, balance) VALUES ($1, $2, 'EUR', 10000.00)", &[&cu, &acct(i, j)])
                    .await
                    .map_err(|e| e.to_string())?;
                for k in 0..a.txns {
                    let t = txn(a, i, j, k);
                    cid.push(cu.clone());
                    num.push(acct(i, j));
                    posted.push(ts(t.0));
                    seq.push(t.1);
                    amt.push(t.2);
                    mer.push(t.3);
                    note.push(t.4);
                }
            }
            tx.execute(
                "INSERT INTO txn (customer_id, number, posted, seq, amount, merchant, note) \
                 SELECT c, n, p::timestamptz, s, a::numeric, m, o FROM unnest($1::text[], $2::text[], $3::text[], $4::int4[], $5::text[], $6::text[], $7::text[]) AS u(c, n, p, s, a, m, o)",
                &[&cid, &num, &posted, &seq, &amt, &mer, &note],
            )
            .await
            .map_err(|e| e.to_string())?;
            tx.execute("INSERT INTO card (customer_id, pan, number) VALUES ($1, $2, $3)", &[&cu, &pan(i), &acct(i, 0)]).await.map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }
        Conn::Olv(h) => {
            let mut ops = vec![json!({"op": "insert", "path": format!("Customer/{cu}"), "fields": {"name": name, "branch": branch}})];
            for j in 0..a.accounts {
                let ap = format!("Customer/{cu}/Account/{}", acct(i, j));
                ops.push(json!({"op": "insert", "path": ap, "fields": {"currency": "EUR", "balance": "10000.00"}}));
                for k in 0..a.txns {
                    let t = txn(a, i, j, k);
                    ops.push(
                        json!({"op": "insert", "path": format!("{ap}/Txn/{},{}", pct(&ts(t.0)), t.1), "fields": {"amount": t.2, "merchant": t.3, "note": t.4}}),
                    );
                }
            }
            ops.push(json!({"op": "insert", "path": format!("Customer/{cu}/Card/{}", pan(i)), "fields": {"account": acct(i, 0)}}));
            h.ok("POST", "/v1/txn", Some(&json!({ "ops": ops }))).await?;
        }
    }
    Ok(())
}

// ---- running -----------------------------------------------------------------------------

struct Sample {
    cpu: Vec<f64>,
    mem_max: f64,
    written: (f64, f64),
}

/// `docker stats` of a container, sampled until `stop`.
fn sampler(name: String, stop: Arc<std::sync::atomic::AtomicBool>) -> std::thread::JoinHandle<Sample> {
    std::thread::spawn(move || {
        let read = || -> Option<(f64, f64, f64)> {
            let o = std::process::Command::new("docker")
                .args(["stats", "--no-stream", "--format", "{{.CPUPerc}}|{{.MemUsage}}|{{.BlockIO}}", &name])
                .output()
                .ok()?;
            let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let f: Vec<&str> = t.split('|').collect();
            let cpu = f.first()?.trim_end_matches('%').parse().ok()?;
            let mem = bytes_of(f.get(1)?.split('/').next()?.trim())?;
            let w = bytes_of(f.get(2)?.split('/').nth(1)?.trim())?;
            Some((cpu, mem, w))
        };
        let first = read();
        let mut s = Sample { cpu: vec![], mem_max: 0.0, written: (first.map_or(0.0, |f| f.2), 0.0) };
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some((c, m, w)) = read() {
                s.cpu.push(c);
                s.mem_max = s.mem_max.max(m);
                s.written.1 = w;
            }
        }
        s
    })
}

fn bytes_of(s: &str) -> Option<f64> {
    let i = s.find(|c: char| c.is_ascii_alphabetic())?;
    let (n, u) = s.split_at(i);
    let n: f64 = n.trim().parse().ok()?;
    let m = match u {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "KiB" => 1024.0,
        "MB" => 1e6,
        "MiB" => 1_048_576.0,
        "GB" => 1e9,
        "GiB" => 1_073_741_824.0,
        "TB" => 1e12,
        _ => return None,
    };
    Some(n * m)
}

struct Outcome {
    ops: u64,
    items: u64,
    errors: u64,
    first_error: Option<String>,
    lat: Vec<u32>,
    secs: f64,
    /// CPU seconds the client used during the run, and what it moved over its sockets
    /// (bytes received, bytes sent, reads, writes, native frames; wire.rs).
    client_cpu: Option<f64>,
    wire: [u64; 5],
}

async fn run(a: &Args, workload: &str, rate: Option<f64>) -> Result<Outcome, String> {
    let n = if workload == "cdc" { 1 } else { a.concurrency.max(1) };
    let dur = Duration::from_secs(a.seconds);
    let mut conns = vec![];
    for _ in 0..n {
        conns.push(connect(a).await?);
    }
    let start = Instant::now() + Duration::from_millis(200);
    let (cpu0, wire0) = (wire::own_cpu_secs(), wire::totals());
    let a2 = Arc::new(a.clone());
    let mut hs = vec![];
    for (w, mut c) in conns.into_iter().enumerate() {
        let a = a2.clone();
        let wl = workload.to_string();
        hs.push(tokio::spawn(async move {
            let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ ((w as u64 + 1) * 0x1234_5678_9ABC_DEF1) ^ now_us() as u64);
            let mut x = Ctx { worker: w as u64, seq: 0, pos: String::new() };
            let (mut lat, mut ops, mut items, mut errors, mut first_error) = (Vec::with_capacity(1 << 16), 0u64, 0u64, 0u64, None);
            tokio::time::sleep_until(start.into()).await;
            let mut k: u64 = 0;
            loop {
                // Open loop: this worker's k-th slot is the (k * n + w)-th request of the run.
                let intended = match rate {
                    Some(rt) => start + Duration::from_secs_f64((k * n as u64 + w as u64) as f64 / rt),
                    None => Instant::now(),
                };
                if intended >= start + dur {
                    break;
                }
                if intended > Instant::now() {
                    tokio::time::sleep_until(intended.into()).await;
                }
                k += 1;
                match op(&a, &mut c, &wl, &mut r, &mut x).await {
                    Ok(m) => {
                        items += m;
                        ops += 1;
                    }
                    Err(e) => {
                        errors += 1;
                        first_error.get_or_insert(e);
                    }
                }
                lat.push(intended.elapsed().as_micros().min(u32::MAX as u128) as u32);
            }
            (lat, ops, items, errors, first_error)
        }));
    }
    let mut out = Outcome { ops: 0, items: 0, errors: 0, first_error: None, lat: vec![], secs: 0.0, client_cpu: None, wire: [0; 5] };
    for h in hs {
        let (l, o, i, e, f) = h.await.map_err(|e| e.to_string())?;
        out.lat.extend(l);
        out.ops += o;
        out.items += i;
        out.errors += e;
        if out.first_error.is_none() {
            out.first_error = f;
        }
    }
    out.secs = start.elapsed().as_secs_f64();
    out.lat.sort_unstable();
    out.client_cpu = cpu0.zip(wire::own_cpu_secs()).map(|(a, b)| b - a);
    let w1 = wire::totals();
    out.wire = std::array::from_fn(|i| w1[i] - wire0[i]);
    Ok(out)
}

fn q(l: &[u32], p: f64) -> f64 {
    if l.is_empty() {
        return f64::NAN;
    }
    l[((l.len() as f64 * p).ceil() as usize).clamp(1, l.len()) - 1] as f64 / 1000.0
}

fn report(a: &Args, workload: &str, rate: Option<f64>, o: &Outcome, s: Option<Sample>) -> Value {
    let mut v = json!({
        "target": a.target, "workload": workload, "concurrency": if workload == "cdc" { 1 } else { a.concurrency },
        "rate": rate, "seconds": o.secs, "ops": o.ops, "items": o.items, "errors": o.errors,
        "throughput": o.ops as f64 / o.secs, "items_per_s": o.items as f64 / o.secs,
        "p50_ms": q(&o.lat, 0.50), "p99_ms": q(&o.lat, 0.99), "p999_ms": q(&o.lat, 0.999), "max_ms": q(&o.lat, 1.0),
        "customers": a.customers, "accounts": a.accounts, "txns": a.txns,
    });
    if let Some(e) = &o.first_error {
        v["first_error"] = json!(e);
    }
    let per = |x: f64| if o.ops > 0 { x / o.ops as f64 } else { f64::NAN };
    if let Some(c) = o.client_cpu {
        v["client_cpu_us_per_op"] = json!(per(c * 1e6));
    }
    v["wire_per_op"] = json!({"rx_bytes": per(o.wire[0] as f64), "tx_bytes": per(o.wire[1] as f64),
                              "reads": per(o.wire[2] as f64), "writes": per(o.wire[3] as f64)});
    if o.wire[4] > 0 {
        v["wire_per_op"]["native_frames"] = json!(per(o.wire[4] as f64));
    }
    if let Some(s) = s {
        let n = s.cpu.len().max(1) as f64;
        v["cpu_pct_avg"] = json!(s.cpu.iter().sum::<f64>() / n);
        v["mem_max_mib"] = json!(s.mem_max / 1_048_576.0);
        v["written_mib"] = json!((s.written.1 - s.written.0).max(0.0) / 1_048_576.0);
    }
    v
}

fn save(a: &Args, v: &Value) {
    use std::io::Write;
    println!("{v}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&a.out) {
        let _ = writeln!(f, "{v}");
    }
}

async fn measured(a: &Args, workload: &str, rate: Option<f64>) -> Result<Value, String> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let smp = a.container.clone().map(|c| sampler(c, stop.clone()));
    let cpu0 = a.server_pid.and_then(process_cpu_secs);
    let o = run(a, workload, rate).await?;
    let cpu1 = a.server_pid.and_then(process_cpu_secs);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let s = smp.map(|h| h.join().unwrap());
    let mut v = report(a, workload, rate, &o, s);
    if let (Some(c0), Some(c1)) = (cpu0, cpu1)
        && o.ops > 0
    {
        v["server_cpu_us_per_op"] = json!((c1 - c0) * 1e6 / o.ops as f64);
    }
    Ok(v)
}

/// User plus system CPU seconds of process `pid` (`ps -o cputime`, [[dd-]hh:]mm:ss[.ss]).
fn process_cpu_secs(pid: u32) -> Option<f64> {
    // Linux: utime and stime of /proc/PID/stat (fields 14 and 15, after the command's
    // parenthesis), in clock ticks of 1/100 s (proc(5); USER_HZ is 100 on Linux).
    if let Ok(st) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        let f: Vec<&str> = st.rsplit_once(')')?.1.split_whitespace().collect();
        return Some((f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?) / 100.0);
    }
    let out = std::process::Command::new("ps").args(["-o", "cputime=", "-p", &pid.to_string()]).output().ok()?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let (days, t) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r.to_string()),
        None => (0.0, t),
    };
    let mut secs = 0.0;
    for part in t.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(days * 86400.0 + secs)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let (cmd, a) = args();
    let r = match cmd.as_str() {
        "load" => load(&a).await,
        "run" => measured(&a, &a.workload, a.rate).await.map(|v| save(&a, &v)),
        "sweep" => sweep(&a).await,
        "check-dossier" => check_dossier(&a).await,
        "check-range" => check_range(&a).await,
        o => die(format!("unknown command {o}")),
    };
    if let Err(e) = r {
        die(e);
    }
}

/// Both sides' dossiers of a few customers hold the same data: per account the amounts of
/// the newest 100 transactions in order, and the cards' numbers. Prints the counts per
/// customer; an error names the first customer that differs. `--samples` customers spread
/// over `--customers` (default 5).
async fn check_dossier(a: &Args) -> Result<(), String> {
    let mut pg = Pg::connect(&a.pg).await?;
    let mut h = Http::new(&a.olivia, &a.key);
    let mut nat = if std::env::args().any(|x| x == "--native") { Some(native::Conn::connect(&a.native, &a.key, Some(tls())).await?) } else { None };
    let samples = std::env::args().collect::<Vec<_>>().windows(2).find(|w| w[0] == "--samples").and_then(|w| w[1].parse().ok()).unwrap_or(5u64);
    let s = pg.stmt("dossier_full").await?;
    for k in 0..samples {
        let i = k * a.customers / samples;
        let c = cust(i);
        // PostgreSQL: account -> amounts in row order; cards.
        let mut p_txns: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut p_cards: Vec<String> = vec![];
        for r in pg.c.query(&s, &[&c]).await.map_err(|e| e.to_string())? {
            let kind: String = r.get(0);
            if kind == "C" {
                p_cards.push(r.get(11));
            } else {
                let e = p_txns.entry(r.get(3)).or_default();
                if let Some(amt) = r.get::<_, Option<String>>(8) {
                    e.push(amt);
                }
            }
        }
        // OliviaDB: the tree.
        let v = h.ok("GET", &format!("/v1/aggregates/Customer/{c}?tree=true&each=100"), None).await?;
        let mut o_txns: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for acc in v["children"]["Account"].as_array().cloned().unwrap_or_default() {
            let num = acc["key"]["number"].as_str().unwrap_or_default().to_string();
            let amts = acc["children"]["Txn"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|t| t["fields"]["amount"].as_str().unwrap_or_default().to_string())
                .collect();
            o_txns.insert(num, amts);
        }
        let o_cards: Vec<String> =
            v["children"]["Card"].as_array().cloned().unwrap_or_default().iter().map(|n| n["key"]["pan"].as_str().unwrap_or_default().to_string()).collect();
        let count = |m: &BTreeMap<String, Vec<String>>| m.values().map(|x| x.len()).sum::<usize>();
        println!(
            "{c}: PostgreSQL {} accounts, {} transactions, {} cards; OliviaDB {} accounts, {} transactions, {} cards",
            p_txns.len(),
            count(&p_txns),
            p_cards.len(),
            o_txns.len(),
            count(&o_txns),
            o_cards.len()
        );
        if p_txns != o_txns || p_cards != o_cards {
            return Err(format!("{c}: the dossiers differ"));
        }
        // The same over the native protocol (`--native ADDR`), with the bytes each answer
        // took on the wire: the native frames, against the HTTP body.
        if let Some(n) = nat.as_mut() {
            let nodes = n.rows(1, &format!("Customer/{c}"), &[("tree", "true"), ("each", "100")], b"").await?;
            let (mut n_txns, mut n_cards): (BTreeMap<String, Vec<String>>, Vec<String>) = (BTreeMap::new(), vec![]);
            let mut acct = String::new();
            for x in &nodes {
                let f = |name: &str| x.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).unwrap_or_default();
                match x.type_name.as_str() {
                    "Account" => {
                        acct = x.key[0].clone();
                        n_txns.entry(acct.clone()).or_default();
                    }
                    "Txn" => n_txns.entry(acct.clone()).or_default().push(f("amount")),
                    "Card" => n_cards.push(x.key[0].clone()),
                    _ => {}
                }
            }
            let http_bytes = v.to_string().len();
            println!(
                "{c}: native {} accounts, {} transactions, {} cards; {} bytes native, {} bytes JSON",
                n_txns.len(),
                count(&n_txns),
                n_cards.len(),
                n.last_bytes,
                http_bytes
            );
            if n_txns != o_txns || n_cards != o_cards {
                return Err(format!("{c}: the native dossier differs"));
            }
        }
    }
    println!("dossiers equal for {samples} customers{}", if nat.is_some() { " (HTTP and native)" } else { "" });
    Ok(())
}

/// The range workload's reads checked against PostgreSQL's: for sampled accounts and weeks,
/// the transactions (sequence number and amount, in order) PostgreSQL's statement returns
/// and those OliviaDB returns for `after` the week's end `to` its first day, over HTTP and,
/// with `--native`, over the native protocol.
async fn check_range(a: &Args) -> Result<(), String> {
    let mut pg = Pg::connect(&a.pg).await?;
    let mut h = Http::new(&a.olivia, &a.key);
    let mut nat = if std::env::args().any(|x| x == "--native") { Some(native::Conn::connect(&a.native, &a.key, Some(tls())).await?) } else { None };
    let samples = std::env::args().collect::<Vec<_>>().windows(2).find(|w| w[0] == "--samples").and_then(|w| w[1].parse().ok()).unwrap_or(20u64);
    let s = pg.stmt("range").await?;
    let mut rows = 0usize;
    for k in 0..samples {
        let (i, j) = (k * a.customers / samples, k % a.accounts.max(1));
        let from = T0 + (k * 7 % a.days.saturating_sub(7).max(1)) as i64 * DAY;
        let want: Vec<(i64, String)> =
            pg.c.query(&s, &[&cust(i), &acct(i, j), &ts(from), &ts(from + 7 * DAY)])
                .await
                .map_err(|e| e.to_string())?
                .iter()
                .map(|r| (r.get::<_, i32>(1) as i64, r.get::<_, String>(2)))
                .collect();
        let base = format!("/v1/aggregates/Customer/{}/Account/{}/Txn", cust(i), acct(i, j));
        let (mut after, to) = (format!("{},2147483647", pct(&ts(from + 7 * DAY))), pct(&ts(from)));
        let mut got: Vec<(i64, String)> = vec![];
        loop {
            let v = h.ok("GET", &format!("{base}?limit=16&after={after}&to={to}"), None).await?;
            for n in v["nodes"].as_array().cloned().unwrap_or_default() {
                got.push((n["key"]["seq"].as_i64().unwrap_or(-1), n["fields"]["amount"].as_str().unwrap_or_default().to_string()));
            }
            match v["next"].as_str() {
                Some(nx) => after = pct(nx),
                None => break,
            }
        }
        if got != want {
            return Err(format!("{base} week from {}: PostgreSQL {want:?}, OliviaDB {got:?}", ts(from)));
        }
        if let Some(n) = nat.as_mut() {
            let path = format!("Customer/{}/Account/{}/Txn", cust(i), acct(i, j));
            let mut after = format!("{},2147483647", pct(&ts(from + 7 * DAY)));
            let mut ngot: Vec<(i64, String)> = vec![];
            loop {
                for x in n.rows(1, &path, &[("limit", "16"), ("after", &after), ("to", &to)], b"").await? {
                    let amount = x.fields.iter().find(|(k, _)| k == "amount").map(|(_, v)| v.clone()).unwrap_or_default();
                    ngot.push((x.key.get(1).and_then(|s| s.parse().ok()).unwrap_or(-1), amount));
                }
                match n.next.take() {
                    Some(nx) => after = nx,
                    None => break,
                }
            }
            if ngot != want {
                return Err(format!("{path} week from {} (native): PostgreSQL {want:?}, OliviaDB {ngot:?}", ts(from)));
            }
        }
        rows += want.len();
    }
    println!("ranges equal for {samples} account weeks ({rows} transactions){}", if nat.is_some() { " (HTTP and native)" } else { "" });
    Ok(())
}

/// Open-loop rates from a quarter of the closed loop's throughput up by half each step
/// until no p99 target holds; for each target, the highest rate whose p99 held it with
/// at least 95 % of the rate achieved and no errors.
async fn sweep(a: &Args) -> Result<(), String> {
    let closed = measured(a, &a.workload, None).await?;
    save(a, &closed);
    let mut best: Vec<Option<f64>> = vec![None; a.p99.len()];
    let holds = |v: &Value, t: f64, rate: f64| {
        v["p99_ms"].as_f64().is_some_and(|p| p <= t) && v["errors"] == 0 && v["throughput"].as_f64().is_some_and(|x| x >= 0.95 * rate)
    };
    let mut rate = (closed["throughput"].as_f64().unwrap_or(100.0) / 4.0).max(10.0);
    for _ in 0..8 {
        let mut v = measured(a, &a.workload, Some(rate)).await?;
        let mut any = false;
        for (i, &t) in a.p99.iter().enumerate() {
            if holds(&v, t, rate) {
                any = true;
                best[i] = Some(rate);
            }
        }
        v["sweep"] = json!(true);
        save(a, &v);
        if !any {
            break;
        }
        rate *= 1.5;
    }
    let s = json!({"target": a.target, "workload": a.workload, "concurrency": a.concurrency, "closed_throughput": closed["throughput"],
                   "max_rate_at_p99": a.p99.iter().zip(&best).map(|(t, b)| json!({"p99_ms": t, "rate": b})).collect::<Vec<_>>()});
    save(a, &s);
    Ok(())
}
