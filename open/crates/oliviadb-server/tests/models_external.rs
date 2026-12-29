// SPDX-License-Identifier: Apache-2.0
//! Models behind a network service (src/models_external.rs, docs/models.md "Your own models"),
//! against an in-process service that answers as the OpenAI embeddings API and the Cohere
//! rerank API do (request and answer shapes: platform.openai.com/docs/api-reference/embeddings,
//! docs.cohere.com/reference/rerank):
//!
//! * success, in batches of `batch` texts, answers out of order put back in order;
//! * a service slower than `timeout_ms`, tried again `retries` times, then refused;
//! * `429` with `Retry-After` tried again and then answered;
//! * an answer with another number of dimensions refused (and the start probe refuses);
//! * the key: sent as a bearer token, never in an error, a log line or a `Debug` form, even
//!   when the service repeats it;
//! * `send_masked`: what reaches the service is the masked text;
//! * at most `concurrency` requests at a time;
//! * the server: remember and recall through the service, `503` retryable while it is down,
//!   the key not in the server's log, and a store written with another model refused at start
//!   naming `memory-index reindex`.

use oliviadb_memory::text::{Embedder, Reranker, TextMasker};
use oliviadb_server::models_external::{CohereReranker, ExternalModel, OpenAiEmbedder};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A request the service received.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    authorization: Option<String>,
    body: Value,
}

/// What the service does with the n-th request (from 0): status, extra headers, body (`None`:
/// the normal answer), delay before answering.
type Plan = dyn Fn(usize, &Seen) -> (u16, Vec<(String, String)>, Option<String>, Duration) + Send + Sync;

struct Mock {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    max_open: Arc<AtomicUsize>,
}

/// Deterministic vectors of `dims` components: feature hashing of the words (the same
/// texts give the same vectors; texts sharing words are close).
fn vector(text: &str, dims: usize) -> Vec<f32> {
    let mut v = vec![0f32; dims];
    for w in oliviadb_memory::text::terms(text) {
        let h = oliviadb_memory::text::fnv(w.as_bytes());
        v[(h % dims as u64) as usize] += 1.0;
    }
    v[0] += 0.01;
    v
}

impl Mock {
    /// Answers embeddings with `dims` components (answer order reversed, with indexes) and
    /// rerank requests with the share of query words in each document.
    fn start(dims: usize, plan: Arc<Plan>) -> Mock {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(vec![]));
        let (open, max_open) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let n = Arc::new(AtomicUsize::new(0));
        let s2 = seen.clone();
        let mo = max_open.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { continue };
                let (seen, plan, n, open, max_open) = (s2.clone(), plan.clone(), n.clone(), open.clone(), mo.clone());
                std::thread::spawn(move || {
                    let now = open.fetch_add(1, Ordering::SeqCst) + 1;
                    max_open.fetch_max(now, Ordering::SeqCst);
                    let mut r = BufReader::new(c.try_clone().unwrap());
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let path = line.split(' ').nth(1).unwrap_or("").to_string();
                    let (mut len, mut auth) = (0, None);
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        if h.trim().is_empty() {
                            break;
                        }
                        let (k, v) = h.split_once(':').unwrap();
                        match k.to_ascii_lowercase().as_str() {
                            "content-length" => len = v.trim().parse().unwrap(),
                            "authorization" => auth = Some(v.trim().to_string()),
                            _ => {}
                        }
                    }
                    let mut b = vec![0; len];
                    r.read_exact(&mut b).unwrap();
                    let s = Seen { path, authorization: auth, body: serde_json::from_slice(&b).unwrap() };
                    seen.lock().unwrap().push(s.clone());
                    let i = n.fetch_add(1, Ordering::SeqCst);
                    let (status, headers, body, delay) = plan(i, &s);
                    std::thread::sleep(delay);
                    let body = body.unwrap_or_else(|| {
                        if let Some(input) = s.body["input"].as_array() {
                            let data: Vec<Value> = input
                                .iter()
                                .enumerate()
                                .rev()
                                .map(|(i, t)| json!({"object": "embedding", "index": i, "embedding": vector(t.as_str().unwrap(), dims)}))
                                .collect();
                            json!({"object": "list", "data": data, "model": s.body["model"]}).to_string()
                        } else {
                            let q = oliviadb_memory::text::terms(s.body["query"].as_str().unwrap());
                            let results: Vec<Value> = s.body["documents"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .enumerate()
                                .map(|(i, d)| {
                                    let t = oliviadb_memory::text::terms(d.as_str().unwrap());
                                    json!({"index": i, "relevance_score": t.iter().filter(|w| q.contains(w)).count() as f64 / (q.len().max(1) as f64)})
                                })
                                .collect();
                            json!({"id": "x", "results": results}).to_string()
                        }
                    });
                    let mut head = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                    for (k, v) in headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    // Before the answer: a client that has it may send the next request at once.
                    open.fetch_sub(1, Ordering::SeqCst);
                    let _ = c.write_all(format!("{head}\r\n{body}").as_bytes());
                });
            }
        });
        Mock { port, seen, max_open }
    }

    fn ok(dims: usize) -> Mock {
        Mock::start(dims, Arc::new(|_, _| (200, vec![], None, Duration::ZERO)))
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn embedder_cfg(port: u16, extra: Value) -> ExternalModel {
    let mut v = json!({"provider": "openai", "url": format!("http://127.0.0.1:{port}/v1/embeddings"), "model": "test-embed", "dims": 8});
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    ExternalModel::parse("embedder", v.as_object().unwrap(), Path::new("/")).unwrap()
}

#[test]
fn embeddings_in_batches_in_order_and_unit_length() {
    let m = Mock::ok(8);
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"batch": 64})), None).unwrap();
    let texts: Vec<String> = (0..150).map(|i| format!("note {i} about topic {}", i % 7)).collect();
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let vs = e.try_embed_batch(&refs).unwrap();
    assert_eq!(vs.len(), 150);
    let seen = m.seen();
    assert_eq!(seen.iter().map(|s| s.body["input"].as_array().unwrap().len()).collect::<Vec<_>>(), [64, 64, 22]);
    assert_eq!(seen[0].path, "/v1/embeddings");
    assert_eq!((seen[0].body["model"].as_str(), seen[0].body["encoding_format"].as_str()), (Some("test-embed"), Some("float")));
    assert_eq!(seen[0].authorization, None, "no api_key_env: no Authorization");
    for (t, v) in texts.iter().zip(&vs) {
        let mut want = vector(t, 8);
        oliviadb_memory::text::unit(&mut want);
        assert_eq!(v, &want, "{t}: in the order sent, at unit length");
    }
    assert_eq!((e.model_id(), e.dims(), e.stored()), ("openai:test-embed", 8, true));
}

/// A service with a context limit (OpenAI embeddings API: an input over the model's context
/// is answered 400, platform.openai.com/docs/api-reference/embeddings; the limit is 8,191
/// tokens for OpenAI's models): a long text is embedded by parts, not refused (#607, #547).
fn limited(chars: usize) -> Mock {
    Mock::start(
        8,
        Arc::new(move |_, s| {
            let too_long = s.body["input"].as_array().unwrap().iter().any(|t| t.as_str().unwrap().chars().count() > chars);
            if too_long {
                (400, vec![], Some(r#"{"error":{"message":"input is too large for the context"}}"#.to_string()), Duration::ZERO)
            } else {
                (200, vec![], None, Duration::ZERO)
            }
        }),
    )
}

#[test]
fn a_text_over_the_service_limit_is_embedded_by_parts() {
    let m = limited(1000);
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"max_input_chars": 800})), None).unwrap();
    let text: String = (0..3000).map(|i| format!("line {i} alpha beta gamma\n")).collect();
    assert!(text.len() > 50_000);
    let v = e.try_embed(&text).expect("a long text is kept, not refused");
    assert_eq!(v.len(), 8);
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-4, "unit length: {norm}");
    for s in m.seen() {
        for t in s.body["input"].as_array().unwrap() {
            assert!(t.as_str().unwrap().chars().count() <= 800);
        }
    }
    // a short text is one request, one input, as before
    let m2 = Mock::ok(8);
    let e2 = OpenAiEmbedder::new(&embedder_cfg(m2.port, json!({})), None).unwrap();
    e2.try_embed("short").unwrap();
    assert_eq!(m2.seen().len(), 1);
}

#[test]
fn a_service_with_a_smaller_context_than_the_setting_is_asked_again_with_smaller_parts() {
    // The default part size is above this service's limit: its 400 makes the embedder halve.
    let m = limited(300);
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({})), None).unwrap();
    let text = "word ".repeat(6000);
    let v = e.try_embed(&text).expect("the 400 of a context limit is answered by smaller parts");
    assert_eq!(v.len(), 8);
    // a text no part size can make fit is still refused as not retryable
    let m3 = Mock::start(8, Arc::new(|_, _| (400, vec![], None, Duration::ZERO)));
    let e3 = OpenAiEmbedder::new(&embedder_cfg(m3.port, json!({})), None).unwrap();
    let err = e3.try_embed(&"word ".repeat(6000)).unwrap_err();
    assert!(err.starts_with(oliviadb_memory::text::MODEL_REFUSED), "{err}");
}

/// A service that does not answer within any limit a test here sets.
fn hung() -> Mock {
    Mock::start(8, Arc::new(|_, _| (200, vec![], None, Duration::from_secs(120))))
}

/// The wide bound of the timing tests: far above any limit they set, so that a loaded machine
/// passes, and far below what a call takes when its limit is ignored (the default budget of
/// 20 s, or the service's 120 s).
const LIMITED: Duration = Duration::from_secs(10);

#[test]
fn a_slow_service_times_out_after_its_retries() {
    let m = hung();
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"timeout_ms": 200, "retries": 1})), None).unwrap();
    let t0 = Instant::now();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.contains("did not answer within 200 ms") && err.contains("after 2 tries"), "{err}");
    assert!(t0.elapsed() < LIMITED, "two tries of 200 ms and a backoff: {:?}", t0.elapsed());
    assert_eq!(m.seen().len(), 2);
}

#[test]
fn too_many_requests_is_tried_again() {
    let m = Mock::start(
        8,
        Arc::new(|i, _| {
            if i < 2 {
                (429, vec![("Retry-After".into(), "0".into())], Some(r#"{"error":"rate limited"}"#.into()), Duration::ZERO)
            } else {
                (200, vec![], None, Duration::ZERO)
            }
        }),
    );
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 2})), None).unwrap();
    assert_eq!(e.try_embed("hello").unwrap().len(), 8);
    assert_eq!(m.seen().len(), 3);
    // With one retry the third answer is never reached: refused, naming the status.
    let m = Mock::start(8, Arc::new(|_, _| (503, vec![], Some("overloaded".into()), Duration::ZERO)));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 1})), None).unwrap();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.contains("answered 503") && err.contains("after 2 tries") && !err.contains("overloaded"), "the status, not the answer: {err}");
    // A refusal that will not change is not tried again.
    let m = Mock::start(8, Arc::new(|_, _| (400, vec![], Some(r#"{"error":"no such model"}"#.into()), Duration::ZERO)));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 3})), None).unwrap();
    assert!(e.try_embed("hello").unwrap_err().contains("answered 400"));
    assert_eq!(m.seen().len(), 1);
}

#[test]
fn another_number_of_dimensions_is_refused() {
    let m = Mock::ok(6);
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({})), None).unwrap();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.contains("returned vectors of 6 dimensions; models.embedder.dims says 8"), "{err}");
    // At start: refused (not a passing outage).
    assert!(e.probe().unwrap_err().contains("6 dimensions"));
    // A service that is not there yet is only reported.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let e = OpenAiEmbedder::new(&embedder_cfg(gone, json!({"retries": 0})), None).unwrap();
    assert!(e.probe().unwrap().is_some());
}

#[test]
fn the_key_is_sent_and_never_shown() {
    const KEY: &str = "sk-test-0123456789abcdef";
    // SAFETY of the test: a variable of its own, set before any thread of this test reads it.
    unsafe { std::env::set_var("OLIVIADB_TEST_MODELS_KEY", KEY) };
    // A service that refuses, repeating the Authorization header it got.
    let m = Mock::start(8, Arc::new(|_, s| (401, vec![], Some(format!("invalid key {}", s.authorization.clone().unwrap_or_default())), Duration::ZERO)));
    let cfg = embedder_cfg(m.port, json!({"api_key_env": "OLIVIADB_TEST_MODELS_KEY"}));
    let e = OpenAiEmbedder::new(&cfg, None).unwrap();
    let err = e.try_embed("hello").unwrap_err();
    assert_eq!(m.seen()[0].authorization.as_deref(), Some(format!("Bearer {KEY}").as_str()));
    // The answer (which echoed the key) is not in the error at all; it is scrubbed in the log.
    assert!(err.contains("answered 401") && !err.contains("invalid key"), "{err}");
    let shown = [err, e.probe().unwrap_err(), format!("{cfg:?}"), cfg.summary()];
    for s in shown {
        assert!(!s.contains(KEY) && !s.contains("0123456789abcdef"), "the key shown: {s}");
    }
}

/// Masks e-mail addresses (the role of the personal-data detector in the test).
struct Emails;
impl TextMasker for Emails {
    fn spans(&self, text: &str) -> Vec<(usize, usize, String)> {
        let mut out = vec![];
        let mut at = 0;
        for w in text.split(' ') {
            if w.contains('@') {
                out.push((at, at + w.len(), "EMAIL".into()));
            }
            at += w.len() + 1;
        }
        out
    }
}

#[test]
fn send_masked_sends_the_masked_text() {
    let m = Mock::ok(8);
    let cfg = embedder_cfg(m.port, json!({"send_masked": true}));
    assert!(OpenAiEmbedder::new(&cfg, None).err().unwrap().contains("needs the personal-data masker"));
    let e = OpenAiEmbedder::new(&cfg, Some(Arc::new(Emails))).unwrap();
    assert_eq!(e.model_id(), "openai:test-embed+masked");
    e.try_embed_batch(&["write to ann@example.com today", "no address here"]).unwrap();
    let r = CohereReranker::new(
        &ExternalModel::parse(
            "reranker",
            json!({"provider": "cohere", "url": format!("http://127.0.0.1:{}/v1/rerank", m.port), "model": "test-rerank", "send_masked": true})
                .as_object()
                .unwrap(),
            Path::new("/"),
        )
        .unwrap(),
        Some(Arc::new(Emails)),
    )
    .unwrap();
    r.try_score("mail bob@example.org", &["from bob@example.org", "other"]).unwrap();
    let sent = m.seen().iter().map(|s| s.body.to_string()).collect::<String>();
    assert!(!sent.contains("example.com") && !sent.contains("example.org"), "{sent}");
    assert!(sent.contains("write to [EMAIL] today") && sent.contains("no address here"), "{sent}");
}

#[test]
fn at_most_concurrency_requests_at_a_time() {
    let m = Mock::start(8, Arc::new(|_, _| (200, vec![], None, Duration::from_millis(150))));
    let e = Arc::new(OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"concurrency": 2, "timeout_ms": 5000})), None).unwrap());
    let hs: Vec<_> = (0..6)
        .map(|i| {
            let e = e.clone();
            std::thread::spawn(move || e.try_embed(&format!("text {i}")).unwrap())
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(m.seen().len(), 6);
    assert!(m.max_open.load(Ordering::SeqCst) <= 2, "{} at once", m.max_open.load(Ordering::SeqCst));
}

#[test]
fn rerank_scores_in_passage_order_in_batches() {
    let m = Mock::ok(8);
    let cfg = ExternalModel::parse(
        "reranker",
        json!({"provider": "cohere", "url": format!("http://127.0.0.1:{}/v2/rerank", m.port), "model": "test-rerank", "batch": 2}).as_object().unwrap(),
        Path::new("/"),
    )
    .unwrap();
    let r = CohereReranker::new(&cfg, None).unwrap();
    let s = r.try_score("lisbon office", &["the Lisbon office", "a cat", "office party", "Lisbon"]).unwrap();
    assert_eq!(s, [1.0, 0.0, 0.5, 0.5]);
    let seen = m.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].body["top_n"], 2);
    assert_eq!(seen[0].body["model"], "test-rerank");
}

/// Over TLS, the service's certificate trusted through `ca_file` (a private CA); without it
/// the certificate is refused.
#[test]
fn https_with_a_private_ca() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(c) = c else { continue };
            let conn = rustls::ServerConnection::new(tls.clone()).unwrap();
            let mut s = rustls::StreamOwned::new(conn, c);
            let mut buf = vec![0u8; 65536];
            let mut got = vec![];
            // The head and a body of Content-Length bytes.
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got);
                if let Some((h, b)) = t.split_once("\r\n\r\n") {
                    let len: usize =
                        h.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if b.len() >= len {
                        break;
                    }
                }
            }
            let body = json!({"data": [{"index": 0, "embedding": [3.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]}]}).to_string();
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = s.flush();
            s.conn.send_close_notify();
            let _ = s.flush();
        }
    });
    let d = tmp("tls");
    std::fs::write(d.join("ca.pem"), cert.cert.pem()).unwrap();
    let url = format!("https://localhost:{port}/v1/embeddings");
    let cfg = |ca: bool| {
        let mut v = json!({"provider": "openai", "url": url, "model": "m", "dims": 8, "retries": 0});
        if ca {
            v["ca_file"] = json!("ca.pem");
        }
        ExternalModel::parse("embedder", v.as_object().unwrap(), &d).unwrap()
    };
    let e = OpenAiEmbedder::new(&cfg(true), None).unwrap();
    assert_eq!(e.try_embed("hello").unwrap()[..2], [0.6, 0.8]);
    let e = OpenAiEmbedder::new(&cfg(false), None).unwrap();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.to_lowercase().contains("certificate"), "{err}");
    let _ = std::fs::remove_dir_all(&d);
}

// ---- the server ---------------------------------------------------------------------------

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-models-ext-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("data")).unwrap();
    d
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Proc(std::process::Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http(port: u16, method: &str, path: &str, body: Option<&Value>) -> std::io::Result<(u16, Value)> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port))?;
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Token k\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len()
    )?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    let status = out.get(9..12).and_then(|x| x.parse().ok()).unwrap_or(0);
    let body = out.split_once("\r\n\r\n").map_or("", |x| x.1);
    let json = body.find('{').map_or("null", |i| &body[i..body.rfind('}').map_or(body.len(), |j| j + 1)]);
    Ok((status, serde_json::from_str(json).unwrap_or(Value::Null)))
}

/// The server with a `models` block whose embedder and reranker are at `mock` (model names
/// `embed`, `rerank`), the key in `OLIVIADB_TEST_SERVER_KEY`; `Err` with its log when it ends.
fn start(d: &Path, port: &mut u16, mock: u16, embed: &str) -> Result<Proc, String> {
    start_with(d, port, mock, embed, r#""retries": 0, "timeout_ms": 2000"#)
}

/// [`start`] with the embedder's own settings (the members after its `api_key_env`).
/// The port from [`free_port`] is released before the server binds it, so another
/// process can take it in between: then the server is started again on a new port.
fn start_with(d: &Path, port: &mut u16, mock: u16, embed: &str, embedder: &str) -> Result<Proc, String> {
    for _ in 0..5 {
        match start_on(d, *port, mock, embed, embedder) {
            Err(e) if e.contains("Address already in use") => *port = free_port(),
            r => return r,
        }
    }
    start_on(d, *port, mock, embed, embedder)
}

fn start_on(d: &Path, port: u16, mock: u16, embed: &str, embedder: &str) -> Result<Proc, String> {
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    let c = format!(
        r#"{{"listen": "127.0.0.1:{port}", "dir": "data",
 "models": {{"guard": false, "masker": false,
   "embedder": {{"provider": "openai", "url": "http://127.0.0.1:{mock}/v1/embeddings", "model": "{embed}", "dims": 8,
                "api_key_env": "OLIVIADB_TEST_SERVER_KEY", {embedder}}},
   "reranker": {{"provider": "cohere", "url": "http://127.0.0.1:{mock}/v1/rerank", "model": "rerank",
                "api_key_env": "OLIVIADB_TEST_SERVER_KEY", "retries": 0}}}},
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
    );
    std::fs::write(d.join("config.json"), c).unwrap();
    let log = d.join("server.log");
    let _ = std::fs::remove_file(&log);
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
        .args(["--config", "config.json"])
        .env("OLIVIADB_TEST_SERVER_KEY", "sk-server-secret-42")
        .current_dir(d)
        .stderr(std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap())
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            return Err(format!("{st}: {}", std::fs::read_to_string(&log).unwrap_or_default()));
        }
        if http(port, "GET", "/healthz", None).is_ok_and(|(s, _)| s == 200) {
            return Ok(Proc(child));
        }
        assert!(t0.elapsed() < Duration::from_secs(120), "the server did not start: {}", std::fs::read_to_string(&log).unwrap_or_default());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_server_remembers_and_recalls_through_the_service_and_answers_503_without_it() {
    let down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = down.clone();
    let m = Mock::start(
        8,
        Arc::new(move |_, s| {
            if d2.load(Ordering::SeqCst) {
                (503, vec![], Some(format!("down; you sent {}", s.authorization.clone().unwrap_or_default())), Duration::ZERO)
            } else {
                (200, vec![], None, Duration::ZERO)
            }
        }),
    );
    let d = tmp("server");
    let mut port = free_port();
    let srv = start(&d, &mut port, m.port, "embed").unwrap();
    let (st, v) = http(
        port,
        "POST",
        "/v1/memory/remember",
        Some(&json!({"thread": "t1", "step_id": "s1", "text": "Caroline works at the Lisbon office of Acme.", "entities": ["Caroline"]})),
    )
    .unwrap();
    assert_eq!(st, 200, "{v}");
    let (st, v) = http(port, "POST", "/v1/memory/recall", Some(&json!({"query": "Where does Caroline work?", "budget": 500}))).unwrap();
    assert_eq!(st, 200, "{v}");
    assert!(v["text"].as_str().unwrap().contains("Lisbon"), "{v}");
    let paths: Vec<String> = m.seen().iter().map(|s| s.path.clone()).collect();
    assert!(paths.contains(&"/v1/embeddings".to_string()) && paths.contains(&"/v1/rerank".to_string()), "{paths:?}");
    assert!(m.seen().iter().all(|s| s.authorization.as_deref() == Some("Bearer sk-server-secret-42")));

    down.store(true, Ordering::SeqCst);
    for (path, body) in [
        ("/v1/memory/remember", json!({"thread": "t1", "step_id": "s2", "text": "Caroline moved to Porto.", "entities": ["Caroline"]})),
        ("/v1/memory/recall", json!({"query": "Where does Caroline work?", "budget": 500})),
    ] {
        let (st, v) = http(port, "POST", path, Some(&body)).unwrap();
        assert_eq!(st, 503, "{path}: {v}");
        assert_eq!(v["retryable"], true, "{v}");
        assert!(!v.to_string().contains("sk-server-secret-42"), "{v}");
    }
    down.store(false, Ordering::SeqCst);
    drop(srv);
    // Another model of the same service: the store's vectors are not its own, refused at
    // start naming the command that moves the store.
    let e = start(&d, &mut port, m.port, "other-embed").err().expect("refused");
    assert!(e.contains("was written with embedder openai:embed (8 dimensions)") && e.contains("memory-index reindex"), "{e}");
    let log = std::fs::read_to_string(d.join("server.log")).unwrap();
    assert!(log.contains("key from $OLIVIADB_TEST_SERVER_KEY"), "{log}");
    assert!(!log.contains("sk-server-secret-42"), "the key in the server's log: {log}");
    let _ = std::fs::remove_dir_all(&d);
}

// ---- the time budget, lasting refusals and health (issue 163) ---------------------------------

#[test]
fn a_request_stops_at_its_total_budget() {
    // 503 at once, ten retries allowed: without a budget the waits (250 ms, 500 ms, 1 s, 2 s ...)
    // run for many seconds; the budget of 1 s ends it after the waits that fit.
    let m = Mock::start(8, Arc::new(|_, _| (503, vec![], Some("down".into()), Duration::ZERO)));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 10, "budget_ms": 1000})), None).unwrap();
    let t0 = Instant::now();
    let err = e.try_embed("hello").unwrap_err();
    assert!(t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
    assert!(err.contains("budget of 1000 ms") && err.contains("models.embedder.budget_ms"), "{err}");
    assert!(!err.contains(oliviadb_memory::text::MODEL_REFUSED), "a spent budget is retryable: {err}");
    // The default sits below the 30 s of common HTTP clients.
    assert_eq!(embedder_cfg(m.port, json!({})).budget, Duration::from_secs(20));
}

#[test]
fn a_4xx_answer_is_not_retryable_but_408_is_tried_again() {
    let m = Mock::start(8, Arc::new(|_, _| (400, vec![], Some("bad model".into()), Duration::ZERO)));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 2})), None).unwrap();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.starts_with(oliviadb_memory::text::MODEL_REFUSED) && err.contains("answered 400"), "{err}");
    assert!(!err.contains("127.0.0.1") && !err.contains("bad model"), "the error names neither the address nor the answer: {err}");
    assert_eq!(m.seen().len(), 1, "a 400 is not tried again");
    let h = e.health().unwrap();
    assert_eq!((h.calls, h.failures, h.consecutive_failures), (1, 1, 1));
    // A wrong number of dimensions is lasting too.
    let m = Mock::start(4, Arc::new(|_, _| (200, vec![], None, Duration::ZERO)));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({})), None).unwrap();
    assert!(e.try_embed("x").unwrap_err().starts_with(oliviadb_memory::text::MODEL_REFUSED));
    // 408 is a timeout the service reports: tried again, then answered.
    let m = Mock::start(8, Arc::new(|n, _| if n == 0 { (408, vec![], Some("slow".into()), Duration::ZERO) } else { (200, vec![], None, Duration::ZERO) }));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 1})), None).unwrap();
    assert!(e.try_embed("x").is_ok());
    assert_eq!(m.seen().len(), 2);
    assert_eq!(e.health().unwrap().consecutive_failures, 0);
}

#[test]
fn the_server_answers_a_refusing_service_as_not_retryable_and_reports_it() {
    let mode = Arc::new(AtomicUsize::new(0));
    let m2 = mode.clone();
    let m = Mock::start(
        8,
        Arc::new(move |_, _| match m2.load(Ordering::SeqCst) {
            0 => (200, vec![], None, Duration::ZERO),
            _ => (400, vec![], Some("unknown model".into()), Duration::ZERO),
        }),
    );
    let d = tmp("refused");
    let mut port = free_port();
    let _srv = start(&d, &mut port, m.port, "embed").unwrap();
    mode.store(1, Ordering::SeqCst);
    for i in 0..3 {
        let (st, v) =
            http(port, "POST", "/v1/memory/remember", Some(&json!({"thread": "t1", "step_id": format!("s{i}"), "text": "Caroline moved to Porto."}))).unwrap();
        assert_eq!(st, 502, "{v}");
        assert_eq!(v["retryable"], false, "{v}");
        assert!(v["type"].as_str().unwrap().ends_with("/model-refused"), "{v}");
        assert!(v["detail"].as_str().unwrap().contains("answered 400"), "{v}");
        // What the caller reads names neither the service's address nor its answer.
        let detail = v["detail"].as_str().unwrap();
        assert!(!detail.contains("127.0.0.1") && !detail.contains(&m.port.to_string()) && !detail.contains("unknown model"), "{v}");
    }
    let (st, v) = http(port, "GET", "/healthz", None).unwrap();
    assert_eq!(st, 200);
    assert_eq!(v["models_failing"][0]["model"], "embedder", "{v}");
    // The probes answer without authentication: only the role, the id and the count.
    assert!(v["models_failing"][0].get("last_error").is_none(), "{v}");
    assert!(!v.to_string().contains("127.0.0.1"), "{v}");
    let (_, v) = http(port, "GET", "/readyz", None).unwrap();
    assert_eq!(v["models_failing"][0]["consecutive_failures"], 3, "{v}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 163: a service that answers, but too slowly, with many retries allowed. Through the
/// whole server: the request ends at the model's total budget, answered 503 and retryable, naming
/// the setting, instead of after every try (11 tries of 300 ms and the waits between: over 10 s).
#[test]
fn a_slow_service_ends_the_request_at_the_budget_through_the_server() {
    let m = hung();
    let d = tmp("slow-budget");
    let mut port = free_port();
    let _srv = start_with(&d, &mut port, m.port, "embed", r#""retries": 10, "timeout_ms": 300, "budget_ms": 1000"#).unwrap();
    let t0 = Instant::now();
    let (st, v) = http(port, "POST", "/v1/memory/remember", Some(&json!({"thread": "t1", "step_id": "s1", "text": "Caroline works in Lisbon."}))).unwrap();
    let took = t0.elapsed();
    assert_eq!(st, 503, "{v}");
    assert_eq!(v["retryable"], true, "{v}");
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains("budget of 1000 ms") && detail.contains("models.embedder.budget_ms"), "{v}");
    assert!(took < LIMITED, "the request took {took:?}, the budget is 1 s");
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 275: `budget_ms` is a limit on the whole request, the tries, the waits between them and
/// the batches of one call together (docs/models.md "never later than").
#[test]
fn a_call_never_runs_past_its_budget() {
    // One try whose own timeout is far beyond the budget: the budget ends it.
    let m = hung();
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"timeout_ms": 120_000, "budget_ms": 1000})), None).unwrap();
    let t0 = Instant::now();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.contains("budget of 1000 ms"), "{err}");
    assert!(t0.elapsed() < LIMITED, "one try: {:?}", t0.elapsed());
    // Short tries and many retries: the call ends at the budget, not after the eleventh try.
    let m = hung();
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"retries": 10, "timeout_ms": 300, "budget_ms": 1000})), None).unwrap();
    let t0 = Instant::now();
    let err = e.try_embed("hello").unwrap_err();
    assert!(err.contains("budget of 1000 ms"), "{err}");
    assert!(m.seen().len() < 11, "{} tries", m.seen().len());
    assert!(t0.elapsed() < LIMITED, "slow service: {:?}", t0.elapsed());
    // Several batches of one call, each answered in 400 ms: they share one budget, so not all of
    // the five are answered.
    let m = Mock::start(8, Arc::new(|_, _| (200, vec![], None, Duration::from_millis(400))));
    let e = OpenAiEmbedder::new(&embedder_cfg(m.port, json!({"batch": 1, "budget_ms": 1000})), None).unwrap();
    let r = e.try_embed_batch(&["a", "b", "c", "d", "e"]);
    assert!(r.unwrap_err().contains("budget of 1000 ms"));
    assert!(m.seen().len() < 5, "{} batches sent", m.seen().len());
}
