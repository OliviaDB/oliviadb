// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Models behind a network service: an embedder that speaks the OpenAI embeddings API
//! (OpenAI, a LiteLLM proxy in front of Amazon Bedrock, Azure or Vertex, Ollama, vLLM, text
//! embeddings inference) and a reranker that speaks the Cohere rerank API (Cohere, a LiteLLM
//! proxy, Jina, text embeddings inference), chosen in the `models` block (docs/models.md,
//! "Your own models"):
//!
//! ```json
//! "models": {"guard": false, "masker": false,
//!   "embedder": {"provider": "openai", "url": "https://api.openai.com/v1/embeddings",
//!                "model": "text-embedding-3-small", "dims": 1536, "api_key_env": "OPENAI_API_KEY"},
//!   "reranker": {"provider": "cohere", "url": "https://api.cohere.com/v2/rerank",
//!                "model": "rerank-v3.5", "api_key_env": "COHERE_API_KEY"}}
//! ```
//!
//! * The key is read from the environment variable `api_key_env` names, once at start, and
//!   sent as `Authorization: Bearer`; it is never written to the log, to an error or to a
//!   `Debug` form, and an answer of the service that repeats it has it replaced. Without
//!   `api_key_env` no `Authorization` is sent (Ollama, a proxy on the same host).
//! * A key goes over plain `http://` only to a loopback address, or with `"insecure_http":
//!   true`; otherwise the start is refused.
//! * `send_masked`: the text goes through the memory's personal-data masker before it leaves
//!   the server (needs `"masker": true`); the vectors are then those of the masked text, and
//!   the embedder's id says so (a store written without it is refused at start).
//! * Each request has `timeout_ms` (default 10 000) for connecting, sending and reading
//!   together; a refused connection, a timeout, `429` and `500`, `502`, `503`, `504` are tried
//!   again up to `retries` times (default 2) after 250 ms, 500 ms, 1 s ... (at most 4 s; a
//!   `Retry-After` of up to 10 s is waited instead); other answers are not.
//! * `batch` texts to a request (default 64 for the embedder, 100 passages for the
//!   reranker); `concurrency` requests at a time per model (default 4), a request waits for a
//!   free one for at most `timeout_ms`.
//! * Every vector must have `dims` components (an answer with another number is an error,
//!   and a probe at start refuses the start); vectors are scaled to unit length.
//!
//! A request the service cannot answer fails the memory call that needed it as unavailable
//! (`503`, retryable; nothing written), never with a vector made up in its place.
//!
//! The embedder's id, recorded in the recall index's marker (spec memory-index.md), is
//! `<provider>:<model>` (with `+masked` under `send_masked`), and the marker records `dims`:
//! a store written with another provider, model, number of dimensions or masking is refused
//! at start, naming `oliviadb-server memory-index reindex`.

use oliviadb_memory::text::{Embedder, Reranker, TextMasker, apply_mask, unit};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Which API a model block speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// `POST {"model", "input": [texts], "encoding_format": "float"}` answered with
    /// `{"data": [{"index", "embedding"}]}` (OpenAI embeddings API).
    OpenAi,
    /// `POST {"model", "query", "documents", "top_n"}` answered with
    /// `{"results": [{"index", "relevance_score"}]}` (Cohere rerank API).
    Cohere,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Provider::OpenAi => "openai",
            Provider::Cohere => "cohere",
        }
    }
}

/// A key read from the environment: never shown.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

/// An embedder or reranker block with a `provider`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalModel {
    pub provider: Provider,
    pub url: String,
    pub model: String,
    /// The vector's components (embedder only).
    pub dims: usize,
    /// The environment variable holding the key (none: no `Authorization`).
    pub api_key_env: Option<String>,
    pub batch: usize,
    pub timeout: Duration,
    pub retries: u32,
    pub concurrency: usize,
    pub send_masked: bool,
    pub insecure_http: bool,
    /// Certificates (PEM) trusted besides the system's, for a service with a private CA.
    pub ca_file: Option<std::path::PathBuf>,
}

impl ExternalModel {
    /// The block `v` of `models.<what>` (`embedder` or `reranker`); `base`: the
    /// configuration file's directory.
    pub fn parse(what: &str, v: &serde_json::Map<String, Value>, base: &std::path::Path) -> Result<ExternalModel, String> {
        let embedder = what == "embedder";
        let keys: &[&str] =
            &["provider", "url", "model", "dims", "api_key_env", "batch", "timeout_ms", "retries", "concurrency", "send_masked", "insecure_http", "ca_file"];
        for k in v.keys() {
            if !keys.contains(&k.as_str()) || (!embedder && k == "dims") {
                return Err(format!(
                    "models.{what}.{k}: not a setting ({})",
                    keys.iter().filter(|x| embedder || **x != "dims").copied().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        let s = |k: &str| -> Result<Option<String>, String> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(x)) if !x.is_empty() => Ok(Some(x.clone())),
                Some(_) => Err(format!("models.{what}.{k}: a non-empty string")),
            }
        };
        let n = |k: &str, def: u64, lo: u64, hi: u64| -> Result<u64, String> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(def),
                Some(x) => x.as_u64().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!("models.{what}.{k}: a whole number from {lo} to {hi}")),
            }
        };
        let flag = |k: &str| -> Result<bool, String> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(false),
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(format!("models.{what}.{k}: true or false")),
            }
        };
        let provider = match s("provider")?.as_deref() {
            Some("openai") if embedder => Provider::OpenAi,
            Some("cohere") if !embedder => Provider::Cohere,
            Some(p) => {
                return Err(format!(
                    "models.{what}.provider {p:?}: {}",
                    if embedder { "openai (the OpenAI embeddings API)" } else { "cohere (the Cohere rerank API)" }
                ));
            }
            None => return Err(format!("models.{what}.provider: required")),
        };
        let url = s("url")?.ok_or_else(|| format!("models.{what}.url: required"))?;
        Url::parse(&url).map_err(|e| format!("models.{what}.url: {e}"))?;
        let model = s("model")?.ok_or_else(|| format!("models.{what}.model: required"))?;
        let dims = if embedder {
            match v.get("dims") {
                None | Some(Value::Null) => return Err(format!("models.{what}.dims: required (the number of components of the model's vectors)")),
                Some(_) => n("dims", 0, 1, 16384)? as usize,
            }
        } else {
            0
        };
        let ca_file = s("ca_file")?.map(|f| if std::path::Path::new(&f).is_absolute() { f.into() } else { base.join(f) });
        Ok(ExternalModel {
            provider,
            url,
            model,
            dims,
            api_key_env: s("api_key_env")?,
            batch: n("batch", if embedder { 64 } else { 100 }, 1, 2048)? as usize,
            timeout: Duration::from_millis(n("timeout_ms", 10_000, 100, 600_000)?),
            retries: n("retries", 2, 0, 10)? as u32,
            concurrency: n("concurrency", 4, 1, 256)? as usize,
            send_masked: flag("send_masked")?,
            insecure_http: flag("insecure_http")?,
            ca_file,
        })
    }

    /// The id recorded with the vectors: `<provider>:<model>`, `+masked` under `send_masked`.
    pub fn id(&self) -> String {
        format!("{}:{}{}", self.provider.name(), self.model, if self.send_masked { "+masked" } else { "" })
    }

    /// One line for the start-up log (no key: only the variable's name).
    pub fn summary(&self) -> String {
        let key = self.api_key_env.as_deref().map_or("no key".to_string(), |e| format!("key from ${e}"));
        let dims = if self.dims > 0 { format!(", {} dimensions", self.dims) } else { String::new() };
        format!(
            "{} at {} ({key}{dims}, batch {}, {} at a time, timeout {} ms, {} retries{})",
            self.id(),
            self.url,
            self.batch,
            self.concurrency,
            self.timeout.as_millis(),
            self.retries,
            if self.send_masked { ", text masked before it is sent" } else { "" }
        )
    }
}

/// An `http`/`https` URL: what a request needs of it.
#[derive(Debug, Clone)]
struct Url {
    tls: bool,
    host: String,
    port: u16,
    /// Path and query, from the `/`.
    path: String,
}

impl Url {
    fn parse(u: &str) -> Result<Url, String> {
        let (tls, rest) = if let Some(r) = u.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = u.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(format!("{u:?}: an http:// or https:// URL"));
        };
        let (auth, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, "/".to_string()),
        };
        if auth.contains('@') {
            return Err(format!("{u:?}: no user or password in the URL (the key comes from api_key_env)"));
        }
        let (host, port) = if let Some(h) = auth.strip_prefix('[') {
            let end = h.find(']').ok_or_else(|| format!("{u:?}: an IPv6 address in brackets"))?;
            let port = h[end + 1..].strip_prefix(':').map(|p| p.parse::<u16>().map_err(|_| format!("{u:?}: a port number"))).transpose()?;
            (h[..end].to_string(), port)
        } else {
            match auth.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p.parse::<u16>().map_err(|_| format!("{u:?}: a port number"))?)),
                None => (auth.to_string(), None),
            }
        };
        if host.is_empty() {
            return Err(format!("{u:?}: a host"));
        }
        Ok(Url { tls, port: port.unwrap_or(if tls { 443 } else { 80 }), host, path })
    }

    fn loopback(&self) -> bool {
        self.host == "localhost" || self.host.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
    }

    fn host_header(&self) -> String {
        let h = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == if self.tls { 443 } else { 80 } { h } else { format!("{h}:{}", self.port) }
    }
}

/// At most `n` requests at a time.
struct Limiter {
    free: Mutex<usize>,
    cv: Condvar,
}

impl Limiter {
    fn take(&self, until: Instant) -> Result<LimitGuard<'_>, String> {
        let mut f = self.free.lock().unwrap();
        while *f == 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("every connection to the service is busy (models block `concurrency`); retry".into());
            }
            f = self.cv.wait_timeout(f, left).unwrap().0;
        }
        *f -= 1;
        Ok(LimitGuard(self))
    }
}

struct LimitGuard<'a>(&'a Limiter);

impl Drop for LimitGuard<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.cv.notify_one();
    }
}

/// The client of one model block: its URL, key, TLS roots, limiter.
pub struct Client {
    cfg: ExternalModel,
    url: Url,
    key: Option<Secret>,
    tls: Option<Arc<rustls::ClientConfig>>,
    limit: Limiter,
    masker: Option<Arc<dyn TextMasker>>,
    what: &'static str,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("cfg", &self.cfg).field("key", &self.key).finish_non_exhaustive()
    }
}

/// The largest answer read (an embeddings answer of 2048 vectors of 4096 floats as JSON).
const MAX_ANSWER: usize = 256 << 20;

impl Client {
    /// The client of `cfg` (`what`: "embedder" or "reranker"), its key read from the
    /// environment now; `masker`: the memory's personal-data masker, required by
    /// `send_masked`.
    pub fn new(what: &'static str, cfg: &ExternalModel, masker: Option<Arc<dyn TextMasker>>) -> Result<Client, String> {
        let url = Url::parse(&cfg.url).map_err(|e| format!("models.{what}.url: {e}"))?;
        let key = match &cfg.api_key_env {
            None => None,
            Some(var) => match std::env::var(var) {
                Ok(k) if !k.trim().is_empty() => Some(Secret(k.trim().to_string())),
                _ => return Err(format!("models.{what}.api_key_env: the environment variable {var} is not set (it holds the service's key)")),
            },
        };
        if key.is_some() && !url.tls && !url.loopback() && !cfg.insecure_http {
            return Err(format!(
                "models.{what}.url {}: the key would go over plain http to another host; use https, or set \"insecure_http\": true for a network you trust",
                cfg.url
            ));
        }
        if cfg.send_masked && masker.is_none() {
            return Err(format!("models.{what}.send_masked: needs the personal-data masker (\"masker\": true in the models block)"));
        }
        let tls = if url.tls { Some(client_tls(cfg.ca_file.as_deref()).map_err(|e| format!("models.{what}: {e}"))?) } else { None };
        Ok(Client { cfg: cfg.clone(), url, key, tls, limit: Limiter { free: Mutex::new(cfg.concurrency), cv: Condvar::new() }, masker, what })
    }

    /// The text as it is sent: masked under `send_masked`.
    fn outgoing(&self, s: &str) -> String {
        match (&self.masker, self.cfg.send_masked) {
            (Some(m), true) => apply_mask(s, &m.spans(s)),
            _ => s.to_string(),
        }
    }

    /// Text of the service with the key, wherever it appears, replaced.
    fn scrub(&self, s: &str) -> String {
        match &self.key {
            Some(k) => s.replace(&k.0, "[redacted]"),
            None => s.to_string(),
        }
    }

    /// POST `body`, tried again as the block says; the answer's JSON.
    fn post(&self, body: &Value) -> Result<Value, Failure> {
        let bytes = serde_json::to_vec(body).unwrap();
        let mut attempt = 0;
        loop {
            let started = Instant::now();
            let r = {
                let _slot = self.limit.take(started + self.cfg.timeout).map_err(Failure::transient)?;
                self.once(&bytes, started + self.cfg.timeout)
            };
            let (retry, wait, err) = match r {
                Ok((200..=299, _, b)) => {
                    return serde_json::from_slice(&b).map_err(|e| Failure::lasting(format!("{} answered with JSON that does not parse: {e}", self.cfg.url)));
                }
                Ok((status, retry_after, b)) => {
                    let text = self.scrub(&String::from_utf8_lossy(&b[..b.len().min(300)]));
                    let again = matches!(status, 429 | 500 | 502 | 503 | 504);
                    (again, retry_after, format!("{} answered {status}: {}", self.cfg.url, text.trim()))
                }
                Err(e) => (true, None, self.scrub(&e)),
            };
            if !retry || attempt >= self.cfg.retries {
                let tries = if attempt > 0 { format!(" (after {} tries)", attempt + 1) } else { String::new() };
                return Err(Failure { transient: retry, msg: format!("{err}{tries}") });
            }
            let backoff = Duration::from_millis(250u64 << attempt.min(4)).min(Duration::from_secs(4));
            let wait = wait.map(|w| w.min(Duration::from_secs(10))).unwrap_or(backoff + jitter(backoff));
            attempt += 1;
            eprintln!("oliviadb-server: models.{}: {err}; try {} of {} in {} ms", self.what, attempt + 1, self.cfg.retries + 1, wait.as_millis());
            std::thread::sleep(wait);
        }
    }

    /// One request: status, `Retry-After`, body.
    fn once(&self, body: &[u8], until: Instant) -> Result<(u16, Option<Duration>, Vec<u8>), String> {
        let u = &self.url;
        let left = || until.saturating_duration_since(Instant::now());
        let timeout = || format!("{} did not answer within {} ms", self.cfg.url, self.cfg.timeout.as_millis());
        let addrs: Vec<SocketAddr> = (u.host.as_str(), u.port).to_socket_addrs().map_err(|e| format!("{}: {e}", self.cfg.url))?.collect();
        let mut tcp = None;
        let mut last = format!("{}: no address", self.cfg.url);
        for a in addrs {
            if left().is_zero() {
                return Err(timeout());
            }
            match TcpStream::connect_timeout(&a, left()) {
                Ok(s) => {
                    tcp = Some(s);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => last = timeout(),
                Err(e) => last = format!("{}: {e}", self.cfg.url),
            }
        }
        let tcp = tcp.ok_or(last)?;
        let _ = tcp.set_nodelay(true);
        let mut head = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: oliviadb-server/{}\r\n",
            u.path,
            u.host_header(),
            body.len(),
            env!("CARGO_PKG_VERSION")
        );
        if let Some(k) = &self.key {
            head.push_str(&format!("Authorization: Bearer {}\r\n", k.0));
        }
        head.push_str("\r\n");
        let io = |e: std::io::Error| {
            if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) { timeout() } else { format!("{}: {e}", self.cfg.url) }
        };
        let mut stream: Box<dyn ReadWrite> = match &self.tls {
            Some(cfg) => {
                let name = rustls::pki_types::ServerName::try_from(u.host.clone()).map_err(|e| format!("{}: {e}", self.cfg.url))?;
                let conn = rustls::ClientConnection::new(cfg.clone(), name).map_err(|e| format!("{}: {e}", self.cfg.url))?;
                Box::new(Deadline { inner: rustls::StreamOwned::new(conn, tcp), until })
            }
            None => Box::new(Deadline { inner: tcp, until }),
        };
        stream.write_all(head.as_bytes()).map_err(io)?;
        stream.write_all(body).map_err(io)?;
        stream.flush().map_err(io)?;
        read_answer(&mut *stream, &self.cfg.url).map_err(|e| match e {
            Answer::Io(e) => io(e),
            Answer::Bad(m) => m,
        })
    }
}

/// Why a request failed; `transient`: the service may answer later (no connection, a
/// timeout, 429, 5xx), else it answered something that will not change by itself (a refused
/// key, a wrong model or number of dimensions).
#[derive(Debug)]
pub struct Failure {
    pub transient: bool,
    pub msg: String,
}

impl Failure {
    fn transient(msg: String) -> Failure {
        Failure { transient: true, msg }
    }
    fn lasting(msg: String) -> Failure {
        Failure { transient: false, msg }
    }
}

/// Up to a quarter of `d` more, from the clock (spreads the retries of many requests).
fn jitter(d: Duration) -> Duration {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.subsec_nanos()).unwrap_or(0) as u64;
    Duration::from_millis(n % (d.as_millis() as u64 / 4 + 1))
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// The socket of a stream.
trait Socket {
    fn socket(&self) -> &TcpStream;
}

impl Socket for TcpStream {
    fn socket(&self) -> &TcpStream {
        self
    }
}

impl Socket for rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    fn socket(&self) -> &TcpStream {
        &self.sock
    }
}

/// A stream whose every read and write ends by `until` (socket timeouts set to what is left).
/// The timeouts are set on the very handle the stream reads and writes through: on Windows a
/// duplicated socket handle does not carry the timeout set on another handle of the socket.
struct Deadline<S> {
    inner: S,
    until: Instant,
}

impl<S: Socket> Deadline<S> {
    fn arm(&self) -> std::io::Result<()> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.inner.socket().set_read_timeout(Some(left))?;
        self.inner.socket().set_write_timeout(Some(left))
    }
}

impl<S: Read + Socket> Read for Deadline<S> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.inner.read(b)
    }
}

impl<S: Write + Socket> Write for Deadline<S> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.inner.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.arm()?;
        self.inner.flush()
    }
}

enum Answer {
    Io(std::io::Error),
    Bad(String),
}

impl From<std::io::Error> for Answer {
    fn from(e: std::io::Error) -> Answer {
        Answer::Io(e)
    }
}

/// An HTTP/1.1 answer: status, `Retry-After` (seconds), body (by `Content-Length`, chunked,
/// or to the end of the connection).
fn read_answer(s: &mut dyn Read, url: &str) -> Result<(u16, Option<Duration>, Vec<u8>), Answer> {
    let bad = |m: &str| Answer::Bad(format!("{url}: {m}"));
    let mut buf = Vec::with_capacity(8192);
    let mut chunk = [0u8; 16384];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 65536 {
            return Err(bad("an answer head of more than 64 KiB"));
        }
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(bad("the connection closed before an answer"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut rest = buf[head_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line.split(' ').nth(1).and_then(|x| x.parse().ok()).ok_or_else(|| bad("not an HTTP answer"))?;
    let (mut len, mut chunked, mut retry_after) = (None, false, None);
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => len = Some(v.parse::<usize>().map_err(|_| bad("a bad Content-Length"))?),
            "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
            "retry-after" => retry_after = v.parse::<u64>().ok().map(Duration::from_secs),
            _ => {}
        }
    }
    let mut more = |rest: &mut Vec<u8>, at_least: usize| -> Result<bool, Answer> {
        while rest.len() < at_least {
            if rest.len() > MAX_ANSWER {
                return Err(bad("an answer of more than 256 MiB"));
            }
            let n = s.read(&mut chunk)?;
            if n == 0 {
                return Ok(false);
            }
            rest.extend_from_slice(&chunk[..n]);
        }
        Ok(true)
    };
    let body = if chunked {
        let mut out = vec![];
        let mut at = 0;
        loop {
            let line_end = loop {
                if let Some(i) = rest[at..].windows(2).position(|w| w == b"\r\n") {
                    break at + i;
                }
                let want = rest.len() + 1;
                if !more(&mut rest, want)? {
                    return Err(bad("the connection closed inside a chunk"));
                }
            };
            let size_text = String::from_utf8_lossy(&rest[at..line_end]).to_string();
            let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).map_err(|_| bad("a bad chunk size"))?;
            if size > MAX_ANSWER || out.len() + size > MAX_ANSWER {
                return Err(bad("an answer of more than 256 MiB"));
            }
            let data = line_end + 2;
            if size == 0 {
                break;
            }
            if !more(&mut rest, data + size + 2)? {
                return Err(bad("the connection closed inside a chunk"));
            }
            out.extend_from_slice(&rest[data..data + size]);
            at = data + size + 2;
        }
        out
    } else if let Some(n) = len {
        if n > MAX_ANSWER {
            return Err(bad("an answer of more than 256 MiB"));
        }
        if !more(&mut rest, n)? {
            return Err(bad("the connection closed before the whole answer"));
        }
        rest.truncate(n);
        rest
    } else {
        more(&mut rest, usize::MAX)?;
        rest
    };
    Ok((status, retry_after, body))
}

/// TLS of the clients: the system's trusted certificates (`SSL_CERT_FILE`, `SSL_CERT_DIR`
/// as OpenSSL reads them), and those of `ca_file`.
fn client_tls(ca_file: Option<&std::path::Path>) -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    for c in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(c);
    }
    if let Some(f) = ca_file {
        let pem = std::fs::read(f).map_err(|e| format!("ca_file {}: {e}", f.display()))?;
        for c in CertificateDer::pem_slice_iter(&pem) {
            roots.add(c.map_err(|e| format!("ca_file {}: {e:?}", f.display()))?).map_err(|e| format!("ca_file {}: {e}", f.display()))?;
        }
    }
    if roots.is_empty() {
        return Err("no trusted certificates (none in the system's store, no ca_file)".into());
    }
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// The embedder of an OpenAI-compatible embeddings API.
pub struct OpenAiEmbedder {
    client: Client,
    id: String,
}

impl OpenAiEmbedder {
    pub fn new(cfg: &ExternalModel, masker: Option<Arc<dyn TextMasker>>) -> Result<OpenAiEmbedder, String> {
        Ok(OpenAiEmbedder { client: Client::new("embedder", cfg, masker)?, id: cfg.id() })
    }

    /// One request of the texts (at most `batch`).
    fn request(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, Failure> {
        let c = &self.client;
        let input: Vec<String> = texts.iter().map(|t| c.outgoing(t)).collect();
        let v = c.post(&json!({"model": c.cfg.model, "input": input, "encoding_format": "float"}))?;
        self.vectors(&v, texts.len()).map_err(Failure::lasting)
    }

    /// The vectors of an answer to `n` texts, in their order.
    fn vectors(&self, v: &Value, n: usize) -> Result<Vec<Vec<f32>>, String> {
        let c = &self.client;
        let data = v["data"].as_array().ok_or_else(|| format!("{}: no \"data\" in the answer", c.cfg.url))?;
        let mut out: Vec<Option<Vec<f32>>> = vec![None; n];
        for (pos, d) in data.iter().enumerate() {
            let i = d["index"].as_u64().map_or(pos, |i| i as usize);
            let e = d["embedding"].as_array().ok_or_else(|| format!("{}: an entry without an \"embedding\" array", c.cfg.url))?;
            let mut x: Vec<f32> = e
                .iter()
                .map(|n| n.as_f64().map(|f| f as f32))
                .collect::<Option<_>>()
                .ok_or_else(|| format!("{}: an embedding with a component that is not a number", c.cfg.url))?;
            if x.len() != c.cfg.dims {
                return Err(format!(
                    "{} returned vectors of {} dimensions; models.embedder.dims says {} (set dims to the model's, or ask the service for {})",
                    c.cfg.url,
                    x.len(),
                    c.cfg.dims,
                    c.cfg.dims
                ));
            }
            unit(&mut x);
            match out.get_mut(i) {
                Some(slot @ None) => *slot = Some(x),
                _ => return Err(format!("{}: an answer whose indexes do not match the {n} texts sent", c.cfg.url)),
            }
        }
        out.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| format!("{}: {n} texts sent, {} vectors returned", c.cfg.url, data.len()))
    }

    /// A probe at start: one vector of the right size. `Err`: the service answered and the
    /// answer will not change by itself (a refused key, another number of dimensions);
    /// `Ok(Some(why))`: it did not answer now.
    pub fn probe(&self) -> Result<Option<String>, String> {
        match self.request(&["OliviaDB embedder check"]) {
            Ok(_) => Ok(None),
            Err(f) if f.transient => Ok(Some(f.msg)),
            Err(f) => Err(f.msg),
        }
    }
}

impl Embedder for OpenAiEmbedder {
    /// Never called by the agent memory for this embedder (it calls the `try_` forms); a
    /// failure here is a broken caller.
    fn embed(&self, s: &str) -> Vec<f32> {
        self.try_embed(s).unwrap_or_else(|e| panic!("embedder {}: {e}", self.id))
    }
    fn model_id(&self) -> &str {
        &self.id
    }
    fn dims(&self) -> usize {
        self.client.cfg.dims
    }
    fn try_embed(&self, s: &str) -> Result<Vec<f32>, String> {
        self.request(&[s]).map(|mut v| v.remove(0)).map_err(|f| f.msg)
    }
    fn try_embed_query(&self, s: &str) -> Result<Vec<f32>, String> {
        self.try_embed(s)
    }
    fn try_embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let mut out = Vec::with_capacity(texts.len());
        for c in texts.chunks(self.client.cfg.batch) {
            out.extend(self.request(c).map_err(|f| f.msg)?);
        }
        Ok(out)
    }
}

/// The reranker of a Cohere-compatible rerank API.
pub struct CohereReranker {
    client: Client,
    id: String,
}

impl CohereReranker {
    pub fn new(cfg: &ExternalModel, masker: Option<Arc<dyn TextMasker>>) -> Result<CohereReranker, String> {
        Ok(CohereReranker { client: Client::new("reranker", cfg, masker)?, id: cfg.id() })
    }

    fn request(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        let c = &self.client;
        let docs: Vec<String> = passages.iter().map(|p| c.outgoing(p)).collect();
        let v = c
            .post(&json!({"model": c.cfg.model, "query": c.outgoing(query), "documents": docs, "top_n": passages.len(), "return_documents": false}))
            .map_err(|f| f.msg)?;
        let results = v["results"].as_array().ok_or_else(|| format!("{}: no \"results\" in the answer", c.cfg.url))?;
        let mut out: Vec<Option<f32>> = vec![None; passages.len()];
        for r in results {
            let (Some(i), Some(s)) = (r["index"].as_u64(), r["relevance_score"].as_f64()) else {
                return Err(format!("{}: a result without \"index\" and \"relevance_score\"", c.cfg.url));
            };
            match out.get_mut(i as usize) {
                Some(slot @ None) => *slot = Some(s as f32),
                _ => return Err(format!("{}: an answer whose indexes do not match the {} passages sent", c.cfg.url, passages.len())),
            }
        }
        out.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| format!("{}: {} passages sent, {} scores returned", c.cfg.url, passages.len(), results.len()))
    }
}

impl Reranker for CohereReranker {
    /// Never called by the agent memory for this reranker (it calls `try_score`).
    fn score(&self, query: &str, passages: &[&str]) -> Vec<f32> {
        self.try_score(query, passages).unwrap_or_else(|e| panic!("reranker {}: {e}", self.id))
    }
    fn model_id(&self) -> &str {
        &self.id
    }
    fn try_score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        let mut out = Vec::with_capacity(passages.len());
        for c in passages.chunks(self.client.cfg.batch) {
            out.extend(self.request(query, c)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn parse(what: &str, v: Value) -> Result<ExternalModel, String> {
        ExternalModel::parse(what, v.as_object().unwrap(), Path::new("/etc/oliviadb"))
    }

    #[test]
    fn blocks_and_their_defaults() {
        let e = parse(
            "embedder",
            json!({"provider": "openai", "url": "https://api.openai.com/v1/embeddings", "model": "text-embedding-3-small", "dims": 1536, "api_key_env": "K"}),
        )
        .unwrap();
        assert_eq!((e.batch, e.timeout, e.retries, e.concurrency, e.send_masked), (64, Duration::from_secs(10), 2, 4, false));
        assert_eq!(e.id(), "openai:text-embedding-3-small");
        assert!(!e.summary().contains("sk-"), "{}", e.summary());
        let r = parse(
            "reranker",
            json!({"provider": "cohere", "url": "http://localhost:4000/v1/rerank", "model": "rerank-v3.5", "batch": 50, "ca_file": "ca.pem"}),
        )
        .unwrap();
        assert_eq!((r.batch, r.ca_file.clone()), (50, Some("/etc/oliviadb/ca.pem".into())));
        for (what, bad, says) in [
            ("embedder", json!({"provider": "openai", "url": "https://x/v1", "model": "m"}), "dims: required"),
            ("embedder", json!({"provider": "cohere", "url": "https://x/v1", "model": "m", "dims": 3}), "provider \"cohere\""),
            ("reranker", json!({"provider": "cohere", "url": "https://x", "model": "m", "dims": 3}), "reranker.dims: not a setting"),
            ("embedder", json!({"provider": "openai", "url": "ftp://x", "model": "m", "dims": 3}), "an http:// or https:// URL"),
            ("embedder", json!({"provider": "openai", "url": "https://u:p@x/", "model": "m", "dims": 3}), "no user or password"),
            ("embedder", json!({"provider": "openai", "url": "https://x/", "model": "m", "dims": 3, "batch": 0}), "batch: a whole number from 1"),
            ("embedder", json!({"provider": "openai", "url": "https://x/", "model": "m", "dims": 3, "api_key": "sk-1"}), "api_key: not a setting"),
        ] {
            let e = parse(what, bad).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    #[test]
    fn urls() {
        let u = Url::parse("https://api.openai.com/v1/embeddings").unwrap();
        assert_eq!(
            (u.tls, u.host.as_str(), u.port, u.path.as_str(), u.host_header()),
            (true, "api.openai.com", 443, "/v1/embeddings", "api.openai.com".to_string())
        );
        let u = Url::parse("http://[::1]:4000").unwrap();
        assert_eq!((u.host.as_str(), u.port, u.path.as_str(), u.loopback(), u.host_header()), ("::1", 4000, "/", true, "[::1]:4000".to_string()));
        assert!(Url::parse("http://localhost:11434/v1/embeddings").unwrap().loopback());
        assert!(!Url::parse("http://litellm:4000/v1/embeddings").unwrap().loopback());
    }

    #[test]
    fn a_key_never_goes_over_plain_http_to_another_host() {
        // SAFETY of the test: a variable name of its own; no other test reads it.
        unsafe { std::env::set_var("OLIVIADB_TEST_KEY_PLAIN", "sk-plain-1") };
        let e = parse(
            "embedder",
            json!({"provider": "openai", "url": "http://litellm:4000/v1/embeddings", "model": "m", "dims": 3, "api_key_env": "OLIVIADB_TEST_KEY_PLAIN"}),
        )
        .unwrap();
        let err = OpenAiEmbedder::new(&e, None).err().unwrap();
        assert!(err.contains("insecure_http") && !err.contains("sk-plain-1"), "{err}");
        let ok = ExternalModel { insecure_http: true, ..e.clone() };
        assert!(OpenAiEmbedder::new(&ok, None).is_ok());
        let missing = ExternalModel { api_key_env: Some("OLIVIADB_TEST_KEY_UNSET".into()), ..e };
        assert!(OpenAiEmbedder::new(&missing, None).err().unwrap().contains("OLIVIADB_TEST_KEY_UNSET is not set"));
    }

    #[test]
    fn answers_by_length_chunked_and_to_the_end() {
        let read = |raw: &[u8]| {
            read_answer(&mut &raw[..], "u").map_err(|e| match e {
                Answer::Io(e) => e.to_string(),
                Answer::Bad(m) => m,
            })
        };
        assert_eq!(read(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}xx").unwrap().2, b"{}");
        let (s, ra, b) = read(b"HTTP/1.1 429 Too Many\r\nRetry-After: 3\r\nTransfer-Encoding: chunked\r\n\r\n4;x=1\r\nabcd\r\n2\r\nef\r\n0\r\n\r\n").unwrap();
        assert_eq!((s, ra, b.as_slice()), (429, Some(Duration::from_secs(3)), &b"abcdef"[..]));
        assert_eq!(read(b"HTTP/1.0 500 X\r\n\r\nall of it").unwrap().2, b"all of it");
        assert!(read(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort").unwrap_err().contains("before the whole answer"));
        assert!(read(b"garbage\r\n\r\n").unwrap_err().contains("not an HTTP answer"));
    }
}
