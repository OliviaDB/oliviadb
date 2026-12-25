// SPDX-License-Identifier: Apache-2.0
//! Shipping the continuous PITR archive to an S3-compatible object store (issue 293).
//!
//! No object store image was available to the author's machine (Docker could not pull one), so the
//! store is a small in-process HTTP server with the S3 behaviours the client relies on
//! (PutObject with If-None-Match, HeadObject, GetObject, ListObjectsV2 with continuation). What
//! it cannot prove is the signature: that is checked against signatures made by botocore 1.45.3
//! (`S3SigV4Auth`) for the same requests. A run against a real store (MinIO or S3) is listed as
//! open in the runbook.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use oliviadb_ops::pitr::{self, Inventory};
use oliviadb_ops::s3::{S3, S3Config, Sink, authorization};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[test]
fn signatures_equal_botocores() {
    // botocore 1.45.3, S3SigV4Auth, credentials AKIDEXAMPLE / wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY,
    // region eu-west-1, at 20261218T124844Z.
    let secret = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    let date = "20261218T124844Z";
    let body = b"hello wal";
    let sha = {
        use sha2::{Digest, Sha256};
        Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let h = |k: &str, v: &str| (k.to_string(), v.to_string());
    let put = authorization(
        "AKIDEXAMPLE",
        secret,
        "eu-west-1",
        "PUT",
        "/bkt/pre/0/wal-00000001.0000000000000000.part",
        &[],
        &[h("host", "127.0.0.1:9000"), h("x-amz-content-sha256", &sha), h("x-amz-date", date), h("if-none-match", "*"), h("x-amz-meta-sha256", "abc123")],
        &sha,
        date,
    );
    assert_eq!(
        put,
        "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261218/eu-west-1/s3/aws4_request, SignedHeaders=host;if-none-match;x-amz-content-sha256;x-amz-date;x-amz-meta-sha256, Signature=a90063f7850d9648d0bc0ee864662082bb3a018bb44f3728022bf94e8c588a9f"
    );
    let empty = {
        use sha2::{Digest, Sha256};
        Sha256::digest(b"").iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let list = authorization(
        "AKIDEXAMPLE",
        secret,
        "eu-west-1",
        "GET",
        "/bkt/",
        &[h("prefix", "pre/SHIP-"), h("list-type", "2")],
        &[h("host", "127.0.0.1:9000"), h("x-amz-content-sha256", &empty), h("x-amz-date", date)],
        &empty,
        date,
    );
    assert_eq!(
        list,
        "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261218/eu-west-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=0d4054605534b6227a679e54cf9e1947a4bccdd76f4a4f19b5a910f2fbfcef13"
    );
}

type Store = Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>>;

/// A path-style object store on 127.0.0.1: returns its port, its objects and the requests seen
/// (`METHOD path`, and whether the Authorization header was well formed).
fn fake_store(page: usize) -> (u16, Store, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let store: Store = Arc::default();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let (st, sn) = (store.clone(), seen.clone());
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let Ok(mut c) = c else { break };
            let mut raw = vec![];
            let mut buf = [0; 65536];
            let (head_end, len) = loop {
                let n = c.read(&mut buf).unwrap();
                raw.extend_from_slice(&buf[..n]);
                if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..at]).to_lowercase();
                    let len = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse::<usize>().unwrap());
                    if raw.len() >= at + 4 + len {
                        break (at, len);
                    }
                }
                assert!(n > 0, "request cut short");
            };
            let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
            let body = raw[head_end + 4..head_end + 4 + len].to_vec();
            let mut lines = head.lines();
            let mut first = lines.next().unwrap().split_whitespace();
            let (method, target) = (first.next().unwrap().to_string(), first.next().unwrap().to_string());
            let hdr = |n: &str| lines.clone().find_map(|l| l.to_lowercase().strip_prefix(&format!("{n}:")).map(|v| v.trim().to_string()));
            let auth_ok = hdr("authorization").is_some_and(|a| a.starts_with("aws4-hmac-sha256 credential=akid/"))
                && hdr("x-amz-date").is_some()
                && hdr("x-amz-content-sha256").is_some();
            sn.lock().unwrap().push(format!("{method} {target} auth={auth_ok}"));
            let (path, query) = target.split_once('?').unwrap_or((&target, ""));
            let key = path.strip_prefix("/bkt/").unwrap_or("").to_string();
            let mut s = st.lock().unwrap();
            let (status, extra, out): (&str, String, Vec<u8>) = if !auth_ok {
                ("403 Forbidden", String::new(), b"<Error><Code>AccessDenied</Code></Error>".to_vec())
            } else {
                match method.as_str() {
                    "PUT" if hdr("if-none-match").as_deref() == Some("*") && s.contains_key(&key) => {
                        ("412 Precondition Failed", String::new(), b"<Error><Code>PreconditionFailed</Code></Error>".to_vec())
                    }
                    "PUT" => {
                        s.insert(key, (body, hdr("x-amz-meta-sha256").unwrap_or_default()));
                        ("200 OK", String::new(), vec![])
                    }
                    "HEAD" | "GET" if !key.is_empty() => match s.get(&key) {
                        Some((b, sha)) => {
                            ("200 OK", format!("x-amz-meta-sha256: {sha}\r\nContent-Length: {}\r\n", b.len()), if method == "GET" { b.clone() } else { vec![] })
                        }
                        None => ("404 Not Found", String::new(), b"<Error><Code>NoSuchKey</Code></Error>".to_vec()),
                    },
                    "GET" => {
                        let q: BTreeMap<_, _> = query
                            .split('&')
                            .filter_map(|p| p.split_once('='))
                            .map(|(k, v)| (k.to_string(), v.replace("%2F", "/").replace("%2f", "/")))
                            .collect();
                        let prefix = q.get("prefix").cloned().unwrap_or_default();
                        let after = q.get("continuation-token").cloned().unwrap_or_default();
                        let all: Vec<&String> = s.keys().filter(|k| k.starts_with(&prefix) && **k > after).collect();
                        let shown = &all[..all.len().min(page)];
                        let mut x = String::from("<ListBucketResult>");
                        for k in shown {
                            x += &format!("<Contents><Key>{k}</Key></Contents>");
                        }
                        if all.len() > page {
                            x += &format!("<IsTruncated>true</IsTruncated><NextContinuationToken>{}</NextContinuationToken>", shown.last().unwrap());
                        } else {
                            x += "<IsTruncated>false</IsTruncated>";
                        }
                        x += "</ListBucketResult>";
                        ("200 OK", String::new(), x.into_bytes())
                    }
                    _ => ("400 Bad Request", String::new(), vec![]),
                }
            };
            let cl = if extra.contains("Content-Length") { String::new() } else { format!("Content-Length: {}\r\n", out.len()) };
            let _ = write!(c, "HTTP/1.1 {status}\r\n{extra}{cl}Connection: close\r\n\r\n");
            let _ = c.write_all(&out);
        }
    });
    (port, store, seen)
}

fn sink(port: u16) -> S3 {
    S3::new(S3Config {
        endpoint: format!("http://127.0.0.1:{port}"),
        region: "eu-west-1".into(),
        bucket: "bkt".into(),
        prefix: "arch".into(),
        access_key: "AKID".into(),
        secret_key: "secret".into(),
        session_token: None,
        ca: None,
    })
    .unwrap()
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        // The clock alone can repeat between two tests of one process (coarse on macOS).
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "oliviadb-s3-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(k: &[u8], v: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    (k.to_vec(), Some(v.to_vec()))
}

/// Ship twice, uploading after each; a second upload puts only what is new; the objects are
/// write-once (a changed object, a diverged store and a gap are refused); a fetch rebuilds the
/// archive and a restore from it holds the data the test committed.
#[test]
fn an_archive_in_an_object_store_is_write_once_chained_and_restorable() {
    let sc = Scratch::new();
    let (src, base, log, fetched) = (sc.0.join("src"), sc.0.join("base"), sc.0.join("log"), sc.0.join("fetched"));
    let inv = Inventory { store: Some(src.clone()), ..Inventory::default() };
    let open = |p: &std::path::Path| Db::open(OsVfs::arc(), p.to_str().unwrap(), Options::default(), Arc::new(ManualClock::new(12))).unwrap();
    open(&src).commit(&[put(b"k", b"base")]).unwrap();
    pitr::begin(&inv, &base).unwrap();
    let mut live = open(&src);
    let (port, objects, seen) = fake_store(2);
    let s = sink(port);
    let v1 = live.commit(&[put(b"k", b"one")]).unwrap();
    live.sync_log().unwrap();
    pitr::ship(&inv, &base, &log, v1).unwrap();
    let up = pitr::upload(&base, &log, &s).unwrap();
    assert_eq!((up.ships, up.objects), (1, 3), "BASE.json, one piece, one manifest");
    assert_eq!(pitr::upload(&base, &log, &s).unwrap().objects, 0, "nothing new, nothing put");
    let v2 = live.commit(&[put(b"k", b"two")]).unwrap();
    live.sync_log().unwrap();
    pitr::ship(&inv, &base, &log, v2).unwrap();
    let up = pitr::upload(&base, &log, &s).unwrap();
    assert_eq!((up.ships, up.objects), (2, 2));
    {
        let o = objects.lock().unwrap();
        assert!(o.keys().all(|k| k.starts_with("arch/")), "{:?}", o.keys().collect::<Vec<_>>());
        assert!(o.contains_key("arch/SHIP-00000002.json") && o.contains_key("arch/BASE.json"));
    }
    assert!(seen.lock().unwrap().iter().all(|r| r.ends_with("auth=true")));
    // Write-once: the store's piece differs from the local one.
    let key = objects.lock().unwrap().keys().filter(|k| k.contains("/0/wal-")).max().cloned().unwrap();
    let saved = objects.lock().unwrap().get(&key).cloned().unwrap();
    objects.lock().unwrap().get_mut(&key).unwrap().0.push(0);
    let e = pitr::upload(&base, &log, &s).unwrap_err();
    assert!(e.contains("different object"), "{e}");
    objects.lock().unwrap().insert(key, saved);
    // A store that has a manifest the local archive lacks has diverged.
    objects.lock().unwrap().insert("arch/SHIP-00000003.json".into(), (b"{}".to_vec(), String::new()));
    let e = pitr::upload(&base, &log, &s).unwrap_err();
    assert!(e.contains("diverged"), "{e}");
    objects.lock().unwrap().remove("arch/SHIP-00000003.json");
    // A gap in the store's manifests.
    let m1 = objects.lock().unwrap().remove("arch/SHIP-00000001.json").unwrap();
    assert!(pitr::upload(&base, &log, &s).unwrap_err().contains("gap"));
    objects.lock().unwrap().insert("arch/SHIP-00000001.json".into(), m1);
    // Fetch and restore.
    assert_eq!(pitr::download(&base, &s, &fetched).unwrap(), 2);
    let out = sc.0.join("restored");
    pitr::restore(&base, &fetched, &out, v1, None).unwrap();
    let db = open(&out.join("dli/0"));
    assert_eq!(db.get(b"k", u64::MAX).unwrap().as_deref(), Some(&b"one"[..]));
    drop(db);
    let out2 = sc.0.join("restored2");
    pitr::restore(&base, &fetched, &out2, v2, None).unwrap();
    assert_eq!(open(&out2.join("dli/0")).get(b"k", u64::MAX).unwrap().as_deref(), Some(&b"two"[..]));
    // A damaged piece in the store is found by the fetch, and nothing is left behind.
    let key = objects.lock().unwrap().keys().find(|k| k.contains("/0/wal-")).cloned().unwrap();
    objects.lock().unwrap().get_mut(&key).unwrap().0[0] ^= 1;
    let bad = sc.0.join("bad");
    assert!(pitr::download(&base, &s, &bad).unwrap_err().contains("differs from the manifest"));
    assert!(!bad.exists());
    // Another baseline's archive is refused.
    let other = sc.0.join("other");
    fs::create_dir(&other).unwrap();
    fs::copy(base.join("BASE.json"), other.join("BASE.json")).unwrap();
    let mut text = fs::read_to_string(other.join("BASE.json")).unwrap();
    text = text.replacen("\"id\": \"", "\"id\": \"0", 1);
    fs::write(other.join("BASE.json"), text).unwrap();
    assert!(pitr::download(&other, &s, &sc.0.join("o2")).unwrap_err().contains("another baseline"));
}

#[test]
fn a_refusal_of_the_store_is_reported_not_swallowed() {
    let (port, _, _) = fake_store(10);
    let mut cfg = S3Config::from_url("s3://bkt/arch", &format!("http://127.0.0.1:{port}"), "eu-west-1");
    // Credentials come from the environment in production; here they are set directly.
    if let Ok(c) = cfg.as_mut() {
        c.access_key = "WRONG".into();
    }
    let mut c = cfg.unwrap_or_else(|_| S3Config {
        endpoint: format!("http://127.0.0.1:{port}"),
        region: "eu-west-1".into(),
        bucket: "bkt".into(),
        prefix: "arch".into(),
        access_key: "WRONG".into(),
        secret_key: "s".into(),
        session_token: None,
        ca: None,
    });
    c.access_key = "WRONG".into();
    let e = S3::new(c).unwrap().put_new("x", b"y", "z").unwrap_err();
    assert!(e.contains("403") && e.contains("AccessDenied"), "{e}");
}

/// An upload that died after the pieces and before the manifest leaves objects no manifest
/// names; the next upload takes them as they are (same bytes) and adds the manifest last.
#[test]
fn an_upload_that_died_before_its_manifest_is_finished_by_the_next() {
    let sc = Scratch::new();
    let (src, base, log) = (sc.0.join("src"), sc.0.join("base"), sc.0.join("log"));
    let inv = Inventory { store: Some(src.clone()), ..Inventory::default() };
    let open = |p: &std::path::Path| Db::open(OsVfs::arc(), p.to_str().unwrap(), Options::default(), Arc::new(ManualClock::new(12))).unwrap();
    open(&src).commit(&[put(b"k", b"base")]).unwrap();
    pitr::begin(&inv, &base).unwrap();
    let mut live = open(&src);
    let v = live.commit(&[put(b"k", b"one")]).unwrap();
    live.sync_log().unwrap();
    pitr::ship(&inv, &base, &log, v).unwrap();
    let (port, objects, _) = fake_store(100);
    let s = sink(port);
    // The crash: BASE.json and the piece are in the store, the manifest is not.
    let piece = fs::read_dir(log.join("0")).unwrap().next().unwrap().unwrap();
    let body = fs::read(piece.path()).unwrap();
    let sha = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    s.put_new(&format!("0/{}", piece.file_name().to_string_lossy()), &body, &sha).unwrap();
    let up = pitr::upload(&base, &log, &s).unwrap();
    assert_eq!(up.ships, 1);
    assert_eq!(up.objects, 2, "BASE.json and the manifest; the piece was there");
    assert!(objects.lock().unwrap().contains_key("arch/SHIP-00000001.json"));
}

/// Plain HTTP is for this host; elsewhere it takes `--s3-allow-http`.
#[test]
fn plain_http_is_only_for_the_loopback() {
    use oliviadb_ops::s3::plain_http_elsewhere as elsewhere;
    for u in ["http://127.0.0.1:9000", "http://localhost:9000", "http://[::1]:9000", "http://127.1.2.3", "https://minio.example:9000", ""] {
        assert!(!elsewhere(u), "{u}");
    }
    for u in ["http://minio:9000", "http://10.0.0.1", "http://[2001:db8::1]:9000", "http://localhost.example:9000"] {
        assert!(elsewhere(u), "{u}");
    }
    let (mut out, mut err) = (vec![], vec![]);
    let args: Vec<String> = ["pitr", "fetch", "--backup", "b", "--out", "o", "--s3", "s3://bkt", "--s3-endpoint", "http://minio:9000"].map(String::from).into();
    let code = oliviadb_ops::cli::run_capturing(&args, &mut out, &mut err);
    let e = String::from_utf8_lossy(&err);
    assert!(code != 0 && e.contains("--s3-allow-http"), "{code} {e}");
}
