// SPDX-License-Identifier: Apache-2.0
//! Verifies every metric name referenced by the out-of-the-box monitoring assets
//! (`deploy/monitoring/` and `docs/monitoring/`, plus `docs/observability.md` and
//! `docs/runbooks/monitoring.md`) against a live `oliviadb-server` `/metrics` scrape,
//! and verifies every alert rule's `runbook_url` anchor and test coverage.
//!
//! Expected metric names come exclusively from the live server's `/metrics` endpoint
//! (Prometheus text exposition format 0.0.4:
//! https://prometheus.io/docs/instrumenting/exposition_formats/).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, JwtConfig, RemoteJwks, sha256};
use oliviadb_server::pitr::{ArchivePlan, spawn_archive};
use oliviadb_server::wire::{self, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "monitoring-assets-test-admin";
const SCHEMA: &str = r#"schema m version 1
aggregate Item {
    key id: string(16)
    1 label: string(32)
}
index item_by_label on Item(label) async
profile admin for service "ops" {
    get Item/{id}/**
    list Item limit 100
    insert Item
}
"#;

struct MonitoringManifest {
    expected_guides: Vec<String>,
    otel_collector_guides: Vec<String>,
    not_on_windows: Vec<String>,
    conditional_metrics: BTreeMap<String, String>,
}

fn manifest() -> MonitoringManifest {
    let v: Value = serde_json::from_str(include_str!("monitoring_assets.json")).expect("monitoring_assets.json invalid");
    let strings = |key: &str| {
        v[key]
            .as_array()
            .unwrap_or_else(|| panic!("monitoring_assets.json missing array `{key}`"))
            .iter()
            .map(|e| e.as_str().unwrap_or_else(|| panic!("non-string in `{key}`")).to_string())
            .collect::<Vec<_>>()
    };
    let conditional_metrics = v["conditional_metrics"]
        .as_object()
        .expect("monitoring_assets.json missing object `conditional_metrics`")
        .iter()
        .map(|(k, val)| (k.clone(), val.as_str().expect("conditional_metrics reason must be a string").to_string()))
        .collect();
    MonitoringManifest {
        expected_guides: strings("expected_guides"),
        otel_collector_guides: strings("otel_collector_guides"),
        not_on_windows: strings("not_on_windows"),
        conditional_metrics,
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().parent().unwrap().to_path_buf()
}

/// Extract every `oliviadb_<ident>` and `process_<ident>` token from `text`, skipping tokens
/// that end with a wildcard (such as `oliviadb_http_*` in prose) or CLI textfile collector
/// examples (`oliviadb_cli_backup_*`).
fn extract_oliviadb_tokens(text: &str) -> BTreeSet<String> {
    let bytes = text.as_bytes();
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < bytes.len() {
        let prefix = if bytes[i..].starts_with(b"oliviadb_") {
            Some("oliviadb_")
        } else if bytes[i..].starts_with(b"process_") {
            Some("process_")
        } else {
            None
        };
        if let Some(pfx) = prefix {
            // Ensure we are at an identifier boundary on the left.
            let prev_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_ident {
                let mut j = i + pfx.len();
                while j < bytes.len() && (bytes[j].is_ascii_lowercase() || bytes[j].is_ascii_digit() || bytes[j] == b'_') {
                    j += 1;
                }
                let tok = &text[i..j];
                // Skip prose wildcards like `oliviadb_tree_*` and external node_exporter textfile examples.
                let followed_by_star = j < bytes.len() && bytes[j] == b'*';
                let is_textfile_example = tok == "oliviadb_cli_backup" || tok.starts_with("oliviadb_cli_backup_");
                if tok.len() > pfx.len() && !tok.ends_with('_') && !followed_by_star && !is_textfile_example {
                    out.insert(tok.to_string());
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Parse all metric names declared (`# TYPE <name> <kind>`) or emitted as samples in
/// Prometheus text exposition output, expanding histogram suffixes (`_bucket`, `_sum`, `_count`).
fn parse_live_metrics(body: &str) -> BTreeSet<String> {
    let mut known = BTreeSet::new();
    for line in body.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let mut parts = rest.split_whitespace();
            if let (Some(name), Some(kind)) = (parts.next(), parts.next()) {
                known.insert(name.to_string());
                if kind == "histogram" {
                    known.insert(format!("{name}_bucket"));
                    known.insert(format!("{name}_sum"));
                    known.insert(format!("{name}_count"));
                }
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            let name = line.split(['{', ' ', '\t']).next().unwrap_or("");
            if !name.is_empty() {
                known.insert(name.to_string());
            }
        }
    }
    known
}

/// MkDocs / Python-Markdown TOC heading slug (lowercase, ASCII alphanumeric and `-`).
fn md_slug(heading: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in heading.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() || ch == '-' {
            dash = true;
        }
    }
    slug
}

fn markdown_anchors(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || !trimmed.starts_with('#') {
            continue;
        }
        let title = trimmed.trim_start_matches('#').trim();
        if !title.is_empty() {
            // Support explicit `{ #custom-id }` as well as generated slug.
            if let Some((_, rest)) = title.split_once("{ #")
                && let Some(id) = rest.strip_suffix('}')
            {
                out.insert(id.trim().to_string());
            } else {
                out.insert(md_slug(title));
            }
        }
    }
    out
}

async fn http_call(addr: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Bearer {TOKEN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

async fn read_frame(conn: &mut tokio::io::DuplexStream) -> wire::Frame {
    let head = conn.read_u32().await.unwrap();
    let mut bytes = vec![0; head as usize];
    conn.read_exact(&mut bytes).await.unwrap();
    let frame = [head.to_be_bytes().as_slice(), &bytes].concat();
    wire::parse(&frame, 1 << 24).unwrap().unwrap().0
}

#[tokio::test(flavor = "multi_thread")]
async fn monitoring_assets_match_live_server_metrics_and_runbooks() {
    let tmp = tempfile::tempdir().unwrap();
    let pitr_tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut cfg = Config::new(data_dir.join("memory"), oliviadb_testkit::key("monitoring-assets"));
    cfg.node = Some(oliviadb_core::node::Node::new(64 << 20, 256, 32 << 20));
    let mem = Arc::new(Memory::open(cfg).unwrap());

    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let key = ApiKey {
        id: Some("ops-1".into()),
        expires_ms: Some(now_ms + 30 * 86_400 * 1000),
        sha256: sha256(TOKEN.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let jwt = JwtConfig {
        issuer: "https://iss.invalid".into(),
        audience: "https://api.invalid".into(),
        tenant_claim: "oliviadb_tenant".into(),
        teams_claim: "groups".into(),
        jwks_remote: Some(Arc::new(RemoteJwks::new(
            "http://127.0.0.1:1/jwks.json".into(),
            None,
            Duration::from_secs(300),
            Duration::from_secs(60),
            Duration::from_secs(300),
            Duration::from_secs(3600),
        ))),
        ..Default::default()
    };
    // Attach a reloadable 2-cert TLS chain so TLS expiry metrics are live on `/metrics`.
    let (chain_pem, key_pem) = {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, date_time_ymd};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(vec!["Monitoring Test CA".into()]).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.not_before = date_time_ymd(2025, 1, 1);
        ca_params.not_after = date_time_ymd(2035, 1, 1);
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::from_params(&ca_params, &ca_key);
        let leaf_key = KeyPair::generate().unwrap();
        let mut leaf_params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        leaf_params.not_before = date_time_ymd(2025, 1, 1);
        leaf_params.not_after = date_time_ymd(2030, 1, 1);
        let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
        (format!("{}{}", leaf_cert.pem(), ca_cert.pem()), leaf_key.serialize_pem())
    };
    let (_, tls_reloader) = oliviadb_server::tls_config_reloadable(chain_pem.as_bytes(), key_pem.as_bytes()).unwrap();

    let audit = Box::new(std::io::sink());
    let app = Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: Some(jwt), api_keys: vec![key] }, Arc::new(MemoryOnly))
            .with_audit(audit)
            .with_tls(&tls_reloader)
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(oliviadb_server::serve(app.clone(), listener, None));

    // Seed one record, trigger type stats refresh, and enable PITR archive so every
    // optional metric family is live on `/metrics`.
    let (st, _) = http_call(addr, "POST", "/v1/aggregates/Item/i1", &json!({"fields": {"label": "alpha"}}).to_string()).await;
    assert_eq!(st, 201);
    let (st, _) = http_call(addr, "GET", "/v1/admin/stats/types?refresh=1", "").await;
    assert_eq!(st, 200);
    let base = pitr_tmp.path().join("pitr-base");
    let (st, body) = http_call(addr, "POST", "/v1/admin/pitr/begin", &json!({"out": base.to_str().unwrap()}).to_string()).await;
    assert_eq!(st, 200, "pitr begin failed: {body}");
    spawn_archive(&app, data_dir.clone(), ArchivePlan { baseline: base, out: pitr_tmp.path().join("pitr-out"), interval: Duration::from_secs(3600), s3: None })
        .unwrap();

    // Exercise one native wire GET so native request counter and histogram series emit.
    let (mut client, socket) = tokio::io::duplex(16 * 1024);
    let session = tokio::spawn(wire::session(app.clone(), socket, None, wire::Limits::default(), false));
    let mut hello = vec![0, 1, 0, 1];
    wire::put_map(&mut hello, &BTreeMap::new());
    client.write_all(&wire::frame(op::HELLO, 1, &hello)).await.unwrap();
    assert_eq!(read_frame(&mut client).await.op, op::READY);
    let mut auth = Vec::new();
    wire::put_lp(&mut auth, b"token");
    wire::put_lp(&mut auth, TOKEN.as_bytes());
    client.write_all(&wire::frame(op::AUTH, 1, &auth)).await.unwrap();
    assert_eq!(read_frame(&mut client).await.op, op::AUTH_OK);
    let mut req = vec![route::GET];
    wire::put_lp(&mut req, b"Item/i1");
    wire::put_map(&mut req, &BTreeMap::new());
    wire::put_lp(&mut req, &[]);
    client.write_all(&wire::frame(op::REQUEST, 2, &req)).await.unwrap();
    loop {
        let f = read_frame(&mut client).await;
        match f.op {
            op::ROWS if f.flags & wire::F_MORE == 0 => break,
            op::ROWS | op::DESCRIBE | op::UNDESCRIBE => {}
            other => panic!("unexpected native opcode {other}"),
        }
    }
    drop(client);
    session.await.unwrap();

    // Exercise one SQL (memory_query), one DL/I path, and one MCP tool call so their histograms
    // and counters emit on `/metrics`.
    let _ = http_call(addr, "POST", "/v1/memory/query", &json!({"sql": "SELECT id FROM memory.episodes"}).to_string()).await;
    let _ = http_call(addr, "GET", "/v1/dli/NOSUCH/SEG", "").await;
    let mut mcp_s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mcp_body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
        "name": "memory_remember", "arguments": {"text": "monitor check", "thread": "t", "step_id": "s"}
    }})
    .to_string();
    let mcp_req = format!(
        "POST /mcp HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Bearer {TOKEN}\r\nmcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: memory_remember\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{mcp_body}",
        oliviadb_server::mcp::PROTOCOL,
        mcp_body.len()
    );
    mcp_s.write_all(mcp_req.as_bytes()).await.unwrap();
    let mut _mcp_out = String::new();
    mcp_s.read_to_string(&mut _mcp_out).await.unwrap();

    let (st, metrics_body) = http_call(addr, "GET", "/metrics", "").await;
    assert_eq!(st, 200);
    server.abort();

    let manifest = manifest();
    let mut live_metrics = parse_live_metrics(&metrics_body);
    // Windows reports no disk and process series (docs/observability.md); the dashboard and the
    // alerts name them for the platforms that do.
    if cfg!(windows) {
        for name in &manifest.not_on_windows {
            assert!(!live_metrics.contains(name), "docs say Windows has no `{name}`");
            live_metrics.insert(name.clone());
        }
    }
    assert!(live_metrics.contains("oliviadb_http_requests_total"), "live /metrics missing core metric");
    assert!(live_metrics.contains("oliviadb_http_request_duration_seconds_bucket"), "live /metrics missing HTTP latency histogram");
    assert!(live_metrics.contains("oliviadb_storage_frozen"), "live /metrics missing freeze metric");
    assert!(live_metrics.contains("oliviadb_pitr_archive_lag_seconds"), "live /metrics missing pitr metric");
    for guide in &manifest.otel_collector_guides {
        assert!(manifest.expected_guides.contains(guide), "otel_collector_guides entry `{guide}` not in expected_guides");
    }
    for (name, reason) in &manifest.conditional_metrics {
        assert!(!reason.trim().is_empty(), "conditional_metrics entry `{name}` must document its condition");
        assert!(live_metrics.contains(name), "conditional_metrics entry `{name}` is not emitted even with all features enabled");
    }

    let root = repo_root();

    // 1. Grafana dashboard must exist, parse as JSON, and use only live metric names.
    let dash_path = root.join("deploy/monitoring/grafana/dashboards/oliviadb-node.json");
    let dash_text = std::fs::read_to_string(&dash_path).unwrap_or_else(|e| panic!("missing {}: {e}", dash_path.display()));
    let dash_json: Value = serde_json::from_str(&dash_text).expect("dashboard JSON invalid");
    let panels = dash_json["panels"].as_array().expect("dashboard must have panels array");
    assert!(panels.len() >= 10, "expected at least 10 panels, got {}", panels.len());
    let mut unknown = Vec::new();
    let mut check_metrics = |label: &str, text: &str| {
        for tok in extract_oliviadb_tokens(text) {
            if !live_metrics.contains(&tok) {
                unknown.push(format!("{label}: unknown metric `{tok}`"));
            }
        }
    };
    check_metrics("deploy/monitoring/grafana/dashboards/oliviadb-node.json", &dash_text);

    // 2. Prometheus alert rules: live metrics, valid runbook anchors, and unit test coverage.
    let alerts_path = root.join("deploy/monitoring/prometheus/alerts.yml");
    let alerts_text = std::fs::read_to_string(&alerts_path).unwrap_or_else(|e| panic!("missing {}: {e}", alerts_path.display()));
    check_metrics("deploy/monitoring/prometheus/alerts.yml", &alerts_text);

    let alerts_test_path = root.join("deploy/monitoring/prometheus/alerts_test.yml");
    let alerts_test_text = std::fs::read_to_string(&alerts_test_path).unwrap_or_else(|e| panic!("missing {}: {e}", alerts_test_path.display()));
    check_metrics("deploy/monitoring/prometheus/alerts_test.yml", &alerts_test_text);

    let mut alert_names = Vec::new();
    let mut runbook_urls = Vec::new();
    for line in alerts_text.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("- alert:") {
            alert_names.push(name.trim().trim_matches('"').to_string());
        } else if let Some(url) = trimmed.strip_prefix("runbook_url:") {
            runbook_urls.push(url.trim().trim_matches('"').trim_matches('\'').to_string());
        }
    }
    assert!(!alert_names.is_empty(), "alerts.yml must define alert rules");
    assert_eq!(alert_names.len(), runbook_urls.len(), "every alert rule in alerts.yml must have a runbook_url annotation");

    let mut anchor_cache: HashMap<String, BTreeSet<String>> = HashMap::new();
    for url in &runbook_urls {
        let rest = url
            .strip_prefix("https://docs.olivia-db.com/latest/runbooks/")
            .unwrap_or_else(|| panic!("runbook_url must link to docs.olivia-db.com/latest/runbooks/...: {url}"));
        let (page, anchor) = rest.split_once('#').unwrap_or_else(|| panic!("runbook_url must name a section anchor (#...): {url}"));
        let page = page.trim_end_matches('/');
        let anchors = anchor_cache.entry(page.to_string()).or_insert_with(|| {
            let p = root.join(format!("docs/runbooks/{page}.md"));
            let md = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("runbook page missing {}: {e}", p.display()));
            markdown_anchors(&md)
        });
        assert!(anchors.contains(anchor), "runbook anchor `#{anchor}` not found in docs/runbooks/{page}.md (have {anchors:?})");
    }
    for name in &alert_names {
        let needle = format!("alertname: {name}");
        assert!(alerts_test_text.contains(&needle), "alerts_test.yml does not test alert `{name}` (missing `{needle}`)");
    }

    // 3. Docker Compose stack must exist.
    let compose_path = root.join("deploy/monitoring/docker-compose.yml");
    assert!(compose_path.is_file(), "missing {}", compose_path.display());

    // 4. All 9 product guides + core observability/monitoring docs must reference only live metrics.
    for guide in &manifest.expected_guides {
        let p = root.join("docs/monitoring").join(guide);
        let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("missing guide {}: {e}", p.display()));
        check_metrics(&format!("docs/monitoring/{guide}"), &text);
    }
    for doc in ["docs/observability.md", "docs/runbooks/monitoring.md"] {
        let p = root.join(doc);
        let text = std::fs::read_to_string(&p).unwrap();
        check_metrics(doc, &text);
    }

    // HTTP request latency histogram IS live (`oliviadb_http_request_duration_seconds_bucket`);
    // neither the dashboard nor the monitoring runbook may claim it is absent.
    let rb_text = std::fs::read_to_string(root.join("docs/runbooks/monitoring.md")).unwrap();
    assert!(
        !dash_text.to_ascii_lowercase().contains("http request latency is not exposed as a histogram"),
        "deploy/monitoring/grafana/dashboards/oliviadb-node.json still claims HTTP request latency is not exposed as a histogram"
    );
    assert!(
        !rb_text.to_ascii_lowercase().contains("http request latency histograms are **not** server prometheus metrics"),
        "docs/runbooks/monitoring.md still claims HTTP request latency histograms are not server Prometheus metrics"
    );

    assert!(unknown.is_empty(), "unknown metric names found:\n{}", unknown.join("\n"));

    // 5. The Datadog package: the dashboard, the monitors and the metric list name only what the
    //    Agent's OpenMetrics check would submit from this server, and leave nothing out.
    check_datadog(&root.join("deploy/monitoring/datadog/oliviadb"), &metrics_body, &manifest.not_on_windows);
}

/// The names the Agent submits for a scrape, with `namespace: oliviadb` and
/// `raw_metric_prefix: oliviadb_`: a counter loses `_total` and gets `.count`, a histogram gives
/// `.bucket`, `.sum` and `.count`
/// (https://docs.datadoghq.com/integrations/guide/prometheus-metrics/).
fn datadog_names(body: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in body.lines() {
        let Some(rest) = line.strip_prefix("# TYPE ") else { continue };
        let mut parts = rest.split_whitespace();
        let (Some(name), Some(kind)) = (parts.next(), parts.next()) else { continue };
        let short = name.strip_prefix("oliviadb_").unwrap_or(name);
        match kind {
            "counter" => {
                out.insert(format!("oliviadb.{}.count", short.strip_suffix("_total").unwrap_or(short)));
            }
            "histogram" => {
                for part in ["bucket", "sum", "count"] {
                    out.insert(format!("oliviadb.{short}.{part}"));
                }
            }
            _ => {
                out.insert(format!("oliviadb.{short}"));
            }
        }
    }
    out
}

/// The `oliviadb.<name>` tokens of a text: metric and check names.
fn datadog_tokens(text: &str) -> BTreeSet<String> {
    let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.';
    text.match_indices("oliviadb.")
        .filter(|(i, _)| !text[..*i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '/'))
        .map(|(i, _)| text[i..].split(|c: char| !word(c)).next().unwrap().trim_end_matches('.').to_string())
        .filter(|t| t.len() > "oliviadb.".len())
        .collect()
}

fn check_datadog(package: &Path, metrics_body: &str, not_on_windows: &[String]) {
    let mut live = datadog_names(metrics_body);
    if cfg!(windows) {
        let types: String = not_on_windows
            .iter()
            .map(|n| format!("# TYPE {n} {}\n", if n.ends_with("_total") && n.starts_with("process_") { "counter" } else { "gauge" }))
            .collect();
        live.extend(datadog_names(&types));
    }
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("missing {}: {e}", p.display()));
    let mut files = vec![package.join("assets/dashboards/overview.json")];
    files.extend(std::fs::read_dir(package.join("assets/monitors")).unwrap().map(|e| e.unwrap().path()));
    assert!(files.len() > 7, "monitors are missing: {files:?}");
    let mut unknown = Vec::new();
    for file in &files {
        let text = read(file);
        let json: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        for name in datadog_tokens(&text) {
            // The service check of the OpenMetrics check itself.
            if name != "oliviadb.openmetrics.health" && !live.contains(&name) {
                unknown.push(format!("{}: {name}", file.display()));
            }
        }
        // A monitor names the section of a runbook that exists.
        if let Some(message) = json["definition"]["message"].as_str() {
            let url = message.split("Runbook: https://docs.olivia-db.com/latest/runbooks/").nth(1).unwrap_or_else(|| panic!("no runbook: {}", file.display()));
            let (page, anchor) = url.trim().split_once('#').unwrap();
            let doc = read(&repo_root().join(format!("docs/runbooks/{}.md", page.trim_end_matches('/'))));
            assert!(markdown_anchors(&doc).contains(anchor), "{}: no section #{anchor} in runbooks/{page}", file.display());
        }
    }
    let listed: BTreeSet<String> = read(&package.join("metadata.csv")).lines().skip(1).map(|l| l.split(',').next().unwrap().to_string()).collect();
    let extra: Vec<_> = listed.difference(&live).collect();
    let absent: Vec<_> = live.difference(&listed).collect();
    assert!(unknown.is_empty(), "unknown Datadog metric names:\n{}", unknown.join("\n"));
    assert!(absent.is_empty(), "metadata.csv misses what the server exports: {absent:?}");
    assert!(extra.is_empty(), "metadata.csv lists what this server did not export: {extra:?}");
}
