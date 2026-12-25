// SPDX-License-Identifier: Apache-2.0
//! Credit-controlled change streams (spec/native-protocol.md 3, "Flow control of change streams",
//! issues 310 and 333): a CHANGES request with `credit=N` gets at most N CHANGE frames until the
//! client grants more with CREDIT; a paused stream keeps its position only, and one paused past
//! `credit_timeout` ends with a resumable ERROR 503 `stream-paused` that names the position.
//! Expected counts follow from the documents written and the credit granted.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SCHEMA: &str = r#"schema w version 1
aggregate Doc {
  key id: string(4)
  1 title: string(20)
}
profile w for service "svc" {
  get Doc/{id}/**
  list Doc limit 100
  insert Doc
  update Doc/{id}
  watch Doc/**
}
"#;

fn app(name: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-credit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap());
    let key = ApiKey {
        id: Some("k".into()),
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    app.watch_interval = Duration::from_millis(20);
    Arc::new(app)
}

fn caller() -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    }
}

fn write(app: &App, id: &str) {
    let body = json!({"fields": {"title": id}}).to_string();
    oliviadb_server::native::handle(app, &caller(), "POST", &format!("/v1/aggregates/Doc/{id}"), &BTreeMap::new(), body.as_bytes()).unwrap().unwrap();
}

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn recv(&mut self) -> Option<Frame> {
        loop {
            if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                self.buf.drain(..n);
                return Some(f);
            }
            let mut c = [0u8; 8192];
            match self.s.read(&mut c).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&c[..n]),
            }
        }
    }
    /// The next frame within `d`, `Err` when none came.
    async fn within(&mut self, d: Duration) -> Result<Option<Frame>, ()> {
        tokio::time::timeout(d, self.recv()).await.map_err(|_| ())
    }
    async fn send(&mut self, op: u8, stream: u32, body: &[u8]) {
        let _ = self.s.write_all(&wire::frame(op, stream, body)).await;
    }
    async fn ready(a: std::net::SocketAddr) -> Client {
        Client::ready_with(a, &[]).await
    }
    async fn ready_with(a: std::net::SocketAddr, options: &[(&str, &str)]) -> Client {
        let mut c = Client { s: TcpStream::connect(a).await.unwrap(), buf: vec![] };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &options.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        c.send(op::HELLO, 1, &b).await;
        assert_eq!(c.recv().await.unwrap().op, op::READY);
        let mut b = vec![];
        wire::put_lp(&mut b, b"token");
        wire::put_lp(&mut b, b"k");
        c.send(op::AUTH, 1, &b).await;
        assert_eq!(c.recv().await.unwrap().op, op::AUTH_OK);
        c
    }
    async fn changes(&mut self, stream: u32, q: &[(&str, &str)]) {
        let mut b = vec![route::CHANGES];
        wire::put_lp(&mut b, b"");
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, b"");
        self.send(op::REQUEST, stream, &b).await;
    }
    async fn credit(&mut self, stream: u32, n: u64) {
        let mut b = vec![];
        wire::put_varint(&mut b, n);
        self.send(op::CREDIT, stream, &b).await;
    }
    /// CHANGE frames of `stream` until `n` have come; other frames of it are returned apart.
    async fn take_changes(&mut self, stream: u32, n: usize) -> Vec<Frame> {
        let mut got = vec![];
        let mut other = vec![];
        while got.len() < n {
            let f = tokio::time::timeout(Duration::from_secs(20), self.recv()).await.expect("a frame").expect("the connection stays");
            if f.stream != stream {
                continue;
            }
            if f.op == op::CHANGE {
                got.push(f);
            } else if f.op == op::ERROR || f.op == op::END {
                other.push(f);
                break;
            }
        }
        assert!(other.is_empty(), "the stream ended: {:?}", other.iter().map(|f| (f.op, String::from_utf8_lossy(&f.body).to_string())).collect::<Vec<_>>());
        got
    }
    /// No CHANGE frame of `stream` arrives within `d`.
    async fn silent(&mut self, stream: u32, d: Duration) {
        let end = tokio::time::Instant::now() + d;
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            match self.within(left).await {
                Err(()) => return,
                Ok(Some(f)) if f.stream == stream && f.op == op::CHANGE => panic!("a CHANGE frame came without credit"),
                Ok(Some(_)) => {}
                Ok(None) => panic!("the connection closed"),
            }
        }
    }
}

async fn serve(app: Arc<App>, limits: Limits) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, limits, false));
    a
}

fn error_problem(f: &Frame) -> (u16, Value) {
    let mut r = wire::Rd::new(&f.body);
    let status = r.u16().unwrap();
    (status, serde_json::from_slice(r.lp().unwrap()).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_credit_controlled_stream_sends_what_the_client_grants() {
    let app = app("grants");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    c.changes(3, &[("path", "Doc/*"), ("from", "start"), ("credit", "2")]).await;
    for id in ["d1", "d2", "d3", "d4", "d5"] {
        write(&app, id);
    }
    // Two frames, then nothing: the other three records wait in the log.
    assert_eq!(c.take_changes(3, 2).await.len(), 2);
    c.silent(3, Duration::from_millis(400)).await;
    // Credit for two more, then silence again.
    c.credit(3, 2).await;
    assert_eq!(c.take_changes(3, 2).await.len(), 2);
    c.silent(3, Duration::from_millis(300)).await;
    // More than is left: the last one comes, and a later write comes too.
    c.credit(3, 10).await;
    assert_eq!(c.take_changes(3, 1).await.len(), 1);
    write(&app, "d6");
    assert_eq!(c.take_changes(3, 1).await.len(), 1);
    c.silent(3, Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_opened_with_no_credit_waits_and_a_stray_credit_is_ignored() {
    let app = app("zero");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    write(&app, "d1");
    c.changes(3, &[("path", "Doc/*"), ("from", "start"), ("credit", "0")]).await;
    c.silent(3, Duration::from_millis(400)).await;
    // A CREDIT for a stream that does not exist (or has ended) is ignored; the connection stays.
    c.credit(9, 5).await;
    c.send(op::PING, 0, b"").await;
    let mut pong = false;
    while !pong {
        pong = c.recv().await.expect("the connection stays").op == op::PONG;
    }
    c.credit(3, 1).await;
    assert_eq!(c.take_changes(3, 1).await.len(), 1);
    // A stream without `credit` is not controlled: a CREDIT for it changes nothing.
    c.changes(5, &[("path", "Doc/*"), ("from", "start")]).await;
    assert_eq!(c.take_changes(5, 1).await.len(), 1);
    c.credit(5, 1).await;
    write(&app, "d2");
    assert_eq!(c.take_changes(5, 1).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_paused_too_long_ends_with_the_position_to_resume_from() {
    let app = app("timeout");
    let limits = Limits { credit_timeout: Duration::from_millis(300), ..Limits::default() };
    let a = serve(app.clone(), limits).await;
    let mut c = Client::ready(a).await;
    for id in ["d1", "d2", "d3", "d4", "d5"] {
        write(&app, id);
    }
    c.changes(3, &[("path", "Doc/*"), ("from", "start"), ("credit", "2")]).await;
    assert_eq!(c.take_changes(3, 2).await.len(), 2);
    // No credit for longer than the server's limit: a resumable error, not a silent drop.
    let end = loop {
        let f = tokio::time::timeout(Duration::from_secs(20), c.recv()).await.expect("an end").expect("the connection stays");
        if f.stream == 3 && f.op == op::ERROR {
            break f;
        }
    };
    let (status, problem) = error_problem(&end);
    assert_eq!(status, 503, "{problem}");
    assert!(problem["type"].as_str().unwrap().ends_with("/stream-paused"), "{problem}");
    assert_eq!(problem["retryable"], true);
    let position = problem["position"].as_str().expect("the position to resume from").to_string();
    // From that position the stream gives the three records it had not sent: none twice, none lost.
    c.changes(5, &[("path", "Doc/*"), ("from", &position), ("credit", "10")]).await;
    assert_eq!(c.take_changes(5, 3).await.len(), 3);
    c.silent(5, Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_credit_is_refused_and_a_malformed_credit_frame_is_a_protocol_error() {
    let app = app("bad");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    c.changes(3, &[("path", "Doc/*"), ("credit", "many")]).await;
    let f = loop {
        let f = c.recv().await.unwrap();
        if f.stream == 3 && f.op == op::ERROR {
            break f;
        }
    };
    assert_eq!(error_problem(&f).0, 400);
    c.changes(5, &[("path", "Doc/*"), ("credit", "4294967296")]).await;
    let f = loop {
        let f = c.recv().await.unwrap();
        if f.stream == 5 && f.op == op::ERROR {
            break f;
        }
    };
    assert_eq!(error_problem(&f).0, 400, "above the largest credit");
    // CREDIT whose body is not one varint: P01, and the connection closes.
    c.send(op::CREDIT, 3, &[0x01, 0x02]).await;
    let mut closed = false;
    while let Some(f) = c.recv().await {
        if f.op == op::ERROR {
            let (st, p) = error_problem(&f);
            assert_eq!((st, p["code"].as_str()), (400, Some("P01")), "{p}");
            closed = true;
        }
    }
    assert!(closed, "an ERROR, then the connection closes");
}

/// Issue 585: STARTED is "the first frame of the stream, sent when the server has fixed the stream's
/// start" (spec/native-protocol.md); only CHANGE frames count against credit. A stream opened with
/// `credit=0` therefore gets STARTED at once, and what is written after it is on the stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn started_is_sent_whatever_the_credit() {
    let app = app("started-zero");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready_with(a, &[("change_started", "1")]).await;
    write(&app, "d0");
    c.changes(3, &[("path", "Doc/*"), ("from", "now"), ("credit", "0")]).await;
    let f = c.within(Duration::from_secs(5)).await.expect("STARTED within 5 s with credit 0").unwrap();
    assert_eq!((f.stream, f.op), (3, op::STARTED));
    // d0 was written before the start: not on the stream. d1 is, once credit comes.
    write(&app, "d1");
    c.silent(3, Duration::from_millis(300)).await;
    c.credit(3, 1).await;
    let got = c.take_changes(3, 1).await;
    assert!(String::from_utf8_lossy(&got[0].body).contains("d1"), "{:?}", String::from_utf8_lossy(&got[0].body));
}

/// OliviaDB/oliviadb#597 (spec/native-protocol.md 3, `limit`): on a CHANGES stream `limit` is the size of one
/// read of the log, as the batch of `GET /v1/changes`; it neither ends nor bounds the stream. Five documents
/// were written, `limit=2` without credit: all five frames come (and a later write too); a value outside 1 to
/// 1000 is refused with 422, as over HTTP. The counts are the documents the test wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limit_is_the_size_of_a_read_and_does_not_bound_the_stream() {
    let app = app("limit");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    for id in ["d1", "d2", "d3", "d4", "d5"] {
        write(&app, id);
    }
    c.changes(3, &[("path", "Doc/*"), ("from", "start"), ("limit", "2")]).await;
    assert_eq!(c.take_changes(3, 5).await.len(), 5, "limit=2 did not bound the stream");
    write(&app, "d6");
    assert_eq!(c.take_changes(3, 1).await.len(), 1, "the stream goes on after limit frames");
    for bad in ["0", "1001", "x"] {
        c.changes(5, &[("path", "Doc/*"), ("from", "start"), ("limit", bad)]).await;
        let f = loop {
            let f = c.recv().await.expect("an answer");
            if f.stream == 5 {
                break f;
            }
        };
        assert_eq!(f.op, op::ERROR, "limit={bad}");
        let (status, p) = error_problem(&f);
        assert_eq!(status, 422, "limit={bad}: {p}");
    }
}

/// The `position` of a CHANGE frame body (`cflags:u8 position:str ...`, spec/native-protocol.md 6.2).
fn change_position(body: &[u8]) -> String {
    // A position is a few bytes: its length is one varint byte.
    let len = body[1] as usize;
    assert!(len < 0x80);
    String::from_utf8(body[2..2 + len].to_vec()).unwrap()
}

/// `from` as a position starts the stream after it (spec/native-protocol.md 4, "Starting a change stream": STARTED
/// carries "the position the stream starts after"): the change whose position is given is not delivered again, so a
/// consumer that resumes from the position of the last change it handled sees each change once (issue 577).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn from_a_position_starts_after_the_change_at_that_position() {
    let app = app("exclusive");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    for id in ["e1", "e2", "e3", "e4"] {
        write(&app, id);
    }
    c.changes(3, &[("path", "Doc/*"), ("from", "start"), ("credit", "10")]).await;
    let all = c.take_changes(3, 4).await;
    let positions: Vec<String> = all.iter().map(|f| change_position(&f.body)).collect();
    c.changes(5, &[("path", "Doc/*"), ("from", &positions[1]), ("credit", "10")]).await;
    let rest = c.take_changes(5, 2).await;
    assert_eq!(rest.iter().map(|f| change_position(&f.body)).collect::<Vec<_>>(), positions[2..], "the change at the position is not sent again");
    c.silent(5, Duration::from_millis(200)).await;
}

/// Spec native-protocol.md 3, "CANCEL frees the event-stream slot": at the per-principal limit
/// (8, server-limits.md 2) a client cancels one stream and opens another on the same connection
/// at once, without waiting for END, and is not refused (OliviaDB/oliviadb#333).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_stream_frees_its_slot_before_the_next_request() {
    let mut app = app("slot");
    // A long poll interval: the old stream's task has not ended when the new request arrives.
    Arc::get_mut(&mut app).unwrap().watch_interval = Duration::from_secs(10);
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready_with(a, &[("change_started", "1")]).await;
    let q = [("path", "Doc/*"), ("from", "now")];
    for s in 0..8u32 {
        c.changes(3 + s, &q).await;
        let f = c.recv().await.unwrap();
        assert_eq!((f.op, f.stream), (op::STARTED, 3 + s));
    }
    // The limit is real: a ninth is refused.
    c.changes(20, &q).await;
    let f = c.recv().await.unwrap();
    assert_eq!((f.op, f.stream), (op::ERROR, 20));
    assert_eq!(error_problem(&f).0, 429);
    let mut b = vec![];
    b.extend_from_slice(&3u32.to_be_bytes());
    c.send(op::CANCEL, 1, &b).await;
    c.changes(21, &q).await;
    loop {
        let f = c.within(Duration::from_secs(20)).await.expect("an answer").expect("the connection stays");
        if f.stream != 21 {
            continue;
        }
        assert_eq!(f.op, op::STARTED, "{}", String::from_utf8_lossy(&f.body));
        break;
    }
}

/// Spec native-protocol.md 4, "A position that is too old": 410 `gone` with `reason`
/// `position-expired`, the refused `position` and `oldest_position`, which the server accepts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_position_older_than_the_history_names_the_oldest_accepted_one() {
    let app = app("expired");
    let a = serve(app.clone(), Limits::default()).await;
    write(&app, "d1");
    let native = app.native.as_ref().unwrap();
    native.min_history_ms.store(0, std::sync::atomic::Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(20)).await;
    native.maintain().unwrap();
    let mut c = Client::ready(a).await;
    c.changes(3, &[("path", "Doc/*"), ("from", "agg_1")]).await;
    let f = c.recv().await.unwrap();
    assert_eq!(f.op, op::ERROR);
    let (status, p) = error_problem(&f);
    assert_eq!(status, 410);
    assert!(p["type"].as_str().unwrap().ends_with("gone"), "{p}");
    assert_eq!(p["reason"], "position-expired", "{p}");
    assert_eq!(p["position"], "agg_1", "{p}");
    let oldest = p["oldest_position"].as_str().expect("oldest_position").to_string();
    // The position it names is accepted, and a later write is delivered from it.
    c.changes(5, &[("path", "Doc/*"), ("from", &oldest)]).await;
    write(&app, "d2");
    assert_eq!(c.take_changes(5, 1).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_aggregate_or_a_position_ahead_ends_the_stream_with_its_reason() {
    let app = app("ahead");
    write(&app, "d1");
    let a = serve(app.clone(), Limits::default()).await;
    let mut c = Client::ready(a).await;
    let mut refused = vec![];
    for (stream, q) in [(3, [("path", "Nope/*"), ("from", "start")]), (5, [("path", "Doc/*"), ("from", "agg_18000000000000000000")])] {
        c.changes(stream, &q).await;
        // Bounded: a server that accepts the request sends no error and the test must fail, not wait.
        let f = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let f = c.recv().await.unwrap();
                if f.stream == stream && f.op == op::ERROR {
                    break f;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("stream {stream} was not refused"));
        refused.push(error_problem(&f));
    }
    assert_eq!(refused[0].0, 422, "{}", refused[0].1);
    assert_eq!(refused[0].1["detail"], "no aggregate \"Nope\" (this server streams: Doc/..., MEMORY)");
    assert_eq!(refused[1].0, 400, "{}", refused[1].1);
    assert_eq!(refused[1].1["reason"], "position-ahead", "{}", refused[1].1);
}
