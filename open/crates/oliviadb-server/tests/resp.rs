// SPDX-License-Identifier: Apache-2.0
//! The Redis-protocol facade (`oliviadb_server::resp`, docs/facades.md) over the native
//! aggregates of `spec/schema/examples/bank.olv`: RESP2 and RESP3 replies byte for byte,
//! authentication, nodes as hashes, `GET`/`JSON.GET`, `SET` with NX/XX, `SCAN` over a
//! listing, `DEL`, `MULTI`/`EXEC` as one transaction (all or none, within the profile's
//! transaction scope), `WATCH` as a precondition, and the caller's access profile (the
//! example's `teller`). Then the real `redis-cli` (from the `redis:7-alpine` image) over
//! TLS. Expected replies are worked out by hand from the RESP specification
//! (redis.io/docs/latest/develop/reference/protocol-spec), the example's profiles, and
//! the native API's value forms (decimals at their scale, fields in name order).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::resp::Reply;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

const APP: &str = r#"
profile app for service "app" {
  txn scope aggregate
  get    Customer/{id}/**
  list   Customer
  insert Customer
  update Customer/{id}
  insert Customer/{id}/Account
  update Customer/{id}/Account/{n}
  delete Customer/{id}/Account/{n}
  get    Merchant/{id}
  list   Merchant
  insert Merchant
  update Merchant/{id}
  delete Merchant/{id}
}
profile small for service "small" {
  get    Merchant/{id}
  list   Merchant limit 2
  insert Merchant
  update Merchant/{id}
}
profile masked for service "masked" {
  get Customer/{id} fields(name, tax_id)
  mask Customer.tax_id partial(4)
}
"#;

const C1: &str = r#"{"name": "Ada Lovelace", "tax_id": "123456789012", "branch": "B1", "kind": "retail", "birth_date": "1815-12-10"}"#;
const C2: &str = r#"{"name": "Bo Corp", "tax_id": "DE987654321", "branch": "B2", "kind": "corporate", "reg_no": "HRB 1"}"#;

fn key(k: &str, principal: &str, attrs: &[(&str, &str)]) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "bank".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
        act_for: vec![],
    }
}

struct Server {
    rt: tokio::runtime::Runtime,
    app: Arc<App>,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn server(tag: &str) -> Server {
    let dir = std::env::temp_dir().join(format!("oliviadb-server-resp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-9"))).unwrap());
    let text = format!("{}{APP}", include_str!("../../../../spec/schema/examples/bank.olv"));
    let schema = oliviadb_schema::load(&text).unwrap();
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-app", "app", &[]),
            key("k-teller", "teller-ui", &[("branch", "B1")]),
            key("k-masked", "masked", &[]),
            key("k-small", "small", &[]),
            ApiKey {
                identity: Identity { tenant: "bank".into(), principal: "app".into(), teams: vec![], profiles: vec![Profile::Read] },
                ..key("k-read", "app", &[])
            },
        ],
    };
    let app =
        Arc::new(App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    Server { rt, app, dir }
}

impl Server {
    fn listen(&self, addr: &str, tls: Option<Arc<rustls::ServerConfig>>) -> std::net::SocketAddr {
        let l = self.rt.block_on(tokio::net::TcpListener::bind(addr)).unwrap();
        let a = l.local_addr().unwrap();
        self.rt.spawn(oliviadb_server::resp::serve(self.app.clone(), l, tls));
        a
    }
}

/// A plain RESP client: commands as arrays of bulk strings, replies parsed.
struct Cli {
    r: BufReader<TcpStream>,
    w: TcpStream,
}

fn connect(a: std::net::SocketAddr) -> Cli {
    let s = TcpStream::connect(a).unwrap();
    Cli { r: BufReader::new(s.try_clone().unwrap()), w: s }
}

impl Cli {
    fn raw(&mut self, args: &[&str]) -> Vec<u8> {
        let mut b = format!("*{}\r\n", args.len()).into_bytes();
        for a in args {
            b.extend_from_slice(format!("${}\r\n{a}\r\n", a.len()).as_bytes());
        }
        self.w.write_all(&b).unwrap();
        let mut out = vec![];
        self.read_raw(&mut out);
        out
    }

    fn read_raw(&mut self, out: &mut Vec<u8>) {
        let mut line = vec![];
        self.r.read_until(b'\n', &mut line).unwrap();
        out.extend_from_slice(&line);
        let n = || std::str::from_utf8(&line[1..line.len() - 2]).unwrap().parse::<i64>().unwrap();
        match line[0] {
            b'$' if n() >= 0 => {
                let mut b = vec![0u8; n() as usize + 2];
                self.r.read_exact(&mut b).unwrap();
                out.extend_from_slice(&b);
            }
            b'*' => {
                for _ in 0..n().max(0) {
                    self.read_raw(out);
                }
            }
            b'%' => {
                for _ in 0..2 * n() {
                    self.read_raw(out);
                }
            }
            _ => {}
        }
    }

    fn cmd(&mut self, args: &[&str]) -> Reply {
        parse(&mut &self.raw(args)[..])
    }
}

fn parse(b: &mut &[u8]) -> Reply {
    let end = b.windows(2).position(|w| w == b"\r\n").unwrap();
    let (head, rest) = (std::str::from_utf8(&b[1..end]).unwrap().to_string(), &b[end + 2..]);
    let t = b[0];
    *b = rest;
    match t {
        b'+' => Reply::Simple(head),
        b'-' => Reply::Error(head),
        b':' => Reply::Int(head.parse().unwrap()),
        b'_' => Reply::Nil,
        b'$' if head == "-1" => Reply::Nil,
        b'*' if head == "-1" => Reply::NilArray,
        b'$' => {
            let n: usize = head.parse().unwrap();
            let v = b[..n].to_vec();
            *b = &b[n + 2..];
            Reply::Bulk(v)
        }
        b'*' => Reply::Array((0..head.parse::<usize>().unwrap()).map(|_| parse(b)).collect()),
        b'%' => Reply::Map((0..head.parse::<usize>().unwrap()).map(|_| (parse(b), parse(b))).collect()),
        x => panic!("reply type {}", x as char),
    }
}

fn bulk(s: &str) -> Reply {
    Reply::Bulk(s.as_bytes().to_vec())
}

fn bulks(v: &[&str]) -> Reply {
    Reply::Array(v.iter().map(|s| bulk(s)).collect())
}

fn ok() -> Reply {
    Reply::Simple("OK".into())
}

fn err_starts(r: &Reply, prefix: &str) {
    match r {
        Reply::Error(e) if e.starts_with(prefix) => {}
        r => panic!("an error starting {prefix:?}, not {r:?}"),
    }
}

fn json_of(r: &Reply) -> serde_json::Value {
    match r {
        Reply::Bulk(b) => serde_json::from_slice(b).unwrap(),
        r => panic!("a bulk string, not {r:?}"),
    }
}

#[test]
fn a_masked_field_stays_masked_in_hash_and_json_reads() {
    let s = server("masked");
    let a = s.listen("127.0.0.1:0", None);
    let mut writer = connect(a);
    assert_eq!(writer.cmd(&["AUTH", "k-app"]), ok());
    assert_eq!(writer.cmd(&["SET", "Customer/C1", C1, "NX"]), ok());
    assert_eq!(writer.cmd(&["HGET", "Customer/C1", "tax_id"]), bulk("123456789012"));

    let mut reader = connect(a);
    assert_eq!(reader.cmd(&["AUTH", "k-masked"]), ok());
    assert_eq!(reader.cmd(&["HGET", "Customer/C1", "tax_id"]), bulk("********9012"));
    assert_eq!(reader.cmd(&["HGETALL", "Customer/C1"]), bulks(&["name", "Ada Lovelace", "tax_id", "********9012"]));
    for cmd in ["GET", "JSON.GET"] {
        let v = json_of(&reader.cmd(&[cmd, "Customer/C1"]));
        assert_eq!(v["fields"]["tax_id"], "********9012", "{cmd}");
    }
}

#[test]
fn the_protocol_under_profiles() {
    let s = server("raw");
    let a = s.listen("127.0.0.1:0", None);
    let mut c = connect(a);
    err_starts(&c.cmd(&["GET", "Customer/C1"]), "NOAUTH");
    err_starts(&c.cmd(&["AUTH", "nobody"]), "WRONGPASS");
    assert_eq!(c.cmd(&["AUTH", "app", "k-app"]), ok());
    assert_eq!(c.raw(&["PING"]), b"+PONG\r\n");
    err_starts(&c.cmd(&["SELECT", "1"]), "ERR DB index");

    // SET: NX inserts (nil when the node exists), XX updates (nil when it does not),
    // neither inserts or updates.
    assert_eq!(c.cmd(&["SET", "Merchant/M1", r#"{"name": "Coffee Roasters", "mcc": "5812"}"#, "NX"]), ok());
    assert_eq!(c.raw(&["SET", "Merchant/M1", r#"{"name": "x", "mcc": "1"}"#, "NX"]), b"$-1\r\n");
    assert_eq!(c.cmd(&["SET", "Merchant/M9", r#"{"name": "x", "mcc": "1"}"#, "XX"]), Reply::Nil);
    assert_eq!(c.cmd(&["SET", "Customer/C1", C1]), ok());
    assert_eq!(c.cmd(&["SET", "Customer/C2", C2]), ok());
    // HSET: a new node from its fields (the count of fields), then a change (0).
    assert_eq!(c.cmd(&["HSET", "Customer/C1/Account/A1", "currency", "EUR", "balance", "100", "status", "open"]), Reply::Int(3));
    assert_eq!(c.cmd(&["HSET", "Customer/C1/Account/A1", "balance", "7.5"]), Reply::Int(0));
    // Fields in name order, decimals at their scale; RESP2 sends a map as a flat array.
    assert_eq!(c.cmd(&["HGETALL", "Customer/C1/Account/A1"]), bulks(&["balance", "7.50", "currency", "EUR", "status", "open"]));
    assert_eq!(c.cmd(&["HGET", "Customer/C1/Account/A1", "balance"]), bulk("7.50"));
    assert_eq!(c.cmd(&["HMGET", "Customer/C1/Account/A1", "balance", "nope"]), Reply::Array(vec![bulk("7.50"), Reply::Nil]));
    assert_eq!((c.cmd(&["HLEN", "Customer/C1/Account/A1"]), c.cmd(&["HEXISTS", "Customer/C1/Account/A1", "status"])), (Reply::Int(3), Reply::Int(1)));
    assert_eq!(c.cmd(&["HGETALL", "Customer/C1/Account/A9"]), Reply::Array(vec![]), "a missing node is an empty hash");
    err_starts(&c.cmd(&["HSET", "Customer/C1/Account/A1", "currency", "USDX"]), "ERR");
    // GET: the node as the native API reads it; JSON.GET with its subtree.
    let g = json_of(&c.cmd(&["GET", "Customer/C1"]));
    assert_eq!((&g["path"], &g["fields"]["name"], &g["fields"]["kind"]), (&"Customer/C1".into(), &"Ada Lovelace".into(), &"retail".into()));
    assert_eq!(c.cmd(&["GET", "Customer/C9"]), Reply::Nil);
    let t = json_of(&c.cmd(&["JSON.GET", "Customer/C1", "$"]));
    assert_eq!(t["children"]["Account"][0]["key"]["number"], "A1");
    assert_eq!(c.cmd(&["EXISTS", "Customer/C1", "Customer/C9", "Customer/C2"]), Reply::Int(2));
    // SCAN over one listing, one key a page; KEYS the same at once.
    let mut cursor = "0".to_string();
    let mut keys = vec![];
    loop {
        let Reply::Array(r) = c.cmd(&["SCAN", &cursor, "MATCH", "Customer/*", "COUNT", "1"]) else { panic!() };
        let Reply::Bulk(cur) = &r[0] else { panic!() };
        let Reply::Array(ks) = &r[1] else { panic!() };
        keys.extend(ks.iter().cloned());
        cursor = String::from_utf8(cur.clone()).unwrap();
        if cursor == "0" {
            break;
        }
    }
    assert_eq!(Reply::Array(keys), bulks(&["Customer/C1", "Customer/C2"]));
    assert_eq!(c.cmd(&["KEYS", "Customer/C1/Account/*"]), bulks(&["Customer/C1/Account/A1"]));
    err_starts(&c.cmd(&["SCAN", "0"]), "ERR SCAN needs MATCH");
    err_starts(&c.cmd(&["SCAN", "0", "MATCH", "Cust*"]), "ERR MATCH names one listing");
    // DEL: the keys that existed.
    assert_eq!(c.cmd(&["HSET", "Customer/C1/Account/A2", "currency", "USD", "balance", "1", "status", "open"]), Reply::Int(3));
    assert_eq!(c.cmd(&["DEL", "Customer/C1/Account/A2", "Customer/C1/Account/A7"]), Reply::Int(1));
    assert_eq!(c.cmd(&["EXISTS", "Customer/C1/Account/A2"]), Reply::Int(0));
    // A key built with an empty child id names nothing: not the parent, trimmed.
    for k in ["Customer/C1/", "Customer/C1//", "//Customer/C1", "/", "Customer//C1"] {
        err_starts(&c.cmd(&["DEL", k]), "ERR");
        err_starts(&c.cmd(&["UNLINK", k]), "ERR");
        err_starts(&c.cmd(&["SET", k, C1]), "ERR");
        err_starts(&c.cmd(&["HSET", k, "name", "x"]), "ERR");
    }
    assert_eq!(c.cmd(&["EXISTS", "Customer/C1", "Customer/C1/Account/A1"]), Reply::Int(2));

    // MULTI/EXEC: one transaction, its replies in order.
    assert_eq!(c.cmd(&["MULTI"]), ok());
    assert_eq!(c.cmd(&["HSET", "Customer/C1/Account/A2", "currency", "USD", "balance", "1", "status", "open"]), Reply::Simple("QUEUED".into()));
    assert_eq!(c.cmd(&["SET", "Customer/C1", &C1.replace("Ada Lovelace", "Ada King"), "XX"]), Reply::Simple("QUEUED".into()));
    assert_eq!(c.cmd(&["EXEC"]), Reply::Array(vec![Reply::Int(3), ok()]));
    assert_eq!(c.cmd(&["HGET", "Customer/C1", "name"]), bulk("Ada King"));
    // Two aggregate records in one transaction: outside `txn scope aggregate`, nothing
    // written.
    c.cmd(&["MULTI"]);
    c.cmd(&["HSET", "Customer/C1/Account/A3", "currency", "USD", "balance", "1", "status", "open"]);
    c.cmd(&["HSET", "Customer/C2/Account/B1", "currency", "USD", "balance", "1", "status", "open"]);
    err_starts(&c.cmd(&["EXEC"]), "EXECABORT Transaction discarded: NOPERM");
    assert_eq!(c.cmd(&["EXISTS", "Customer/C1/Account/A3", "Customer/C2/Account/B1"]), Reply::Int(0));
    // A read inside MULTI is refused, and so is the transaction.
    c.cmd(&["MULTI"]);
    err_starts(&c.cmd(&["GET", "Customer/C1"]), "ERR GET is not queued");
    err_starts(&c.cmd(&["EXEC"]), "EXECABORT");
    err_starts(&c.cmd(&["EXEC"]), "ERR EXEC without MULTI");

    // WATCH: another connection's change in between makes EXEC answer a nil array and
    // write nothing; unchanged keys (one that stays absent too) let it through.
    let mut d = connect(a);
    d.cmd(&["AUTH", "k-app"]);
    assert_eq!(c.cmd(&["WATCH", "Customer/C1/Account/A2"]), ok());
    assert_eq!(d.cmd(&["HSET", "Customer/C1/Account/A2", "balance", "2"]), Reply::Int(0));
    c.cmd(&["MULTI"]);
    c.cmd(&["HSET", "Customer/C1/Account/A2", "balance", "3"]);
    assert_eq!(c.raw(&["EXEC"]), b"*-1\r\n");
    assert_eq!(c.cmd(&["HGET", "Customer/C1/Account/A2", "balance"]), bulk("2.00"));
    c.cmd(&["WATCH", "Customer/C1/Account/A2", "Customer/C1/Account/ZZ"]);
    c.cmd(&["MULTI"]);
    c.cmd(&["HSET", "Customer/C1/Account/A2", "balance", "4"]);
    assert_eq!(c.cmd(&["EXEC"]), Reply::Array(vec![Reply::Int(0)]));
    assert_eq!(c.cmd(&["HGET", "Customer/C1/Account/A2", "balance"]), bulk("4.00"));
    // WATCH then DISCARD forgets the watch.
    c.cmd(&["WATCH", "Customer/C1/Account/A2"]);
    d.cmd(&["HSET", "Customer/C1/Account/A2", "balance", "5"]);
    c.cmd(&["MULTI"]);
    c.cmd(&["DISCARD"]);
    c.cmd(&["MULTI"]);
    c.cmd(&["HSET", "Customer/C1/Account/A2", "balance", "6"]);
    assert_eq!(c.cmd(&["EXEC"]), Reply::Array(vec![Reply::Int(0)]));

    // RESP3: HELLO 3 with AUTH; a map is a map.
    let mut e = connect(a);
    let Reply::Map(h) = e.cmd(&["HELLO", "3", "AUTH", "app", "k-app"]) else { panic!("HELLO answers a map") };
    assert!(h.contains(&(bulk("proto"), Reply::Int(3))), "{h:?}");
    assert_eq!(e.raw(&["HGETALL", "Merchant/M1"]), b"%2\r\n$3\r\nmcc\r\n$4\r\n5812\r\n$4\r\nname\r\n$15\r\nCoffee Roasters\r\n".to_vec());
    assert_eq!(e.raw(&["GET", "Merchant/M9"]), b"_\r\n");

    // The teller's profile: its fields, its rows, its grants.
    let mut t = connect(a);
    t.cmd(&["AUTH", "k-teller"]);
    assert_eq!(t.cmd(&["HGETALL", "Customer/C1"]), bulks(&["branch", "B1", "kind", "retail", "name", "Ada King"]));
    assert_eq!(t.cmd(&["HGETALL", "Customer/C2"]), Reply::Array(vec![]), "another branch's customer");
    err_starts(&t.cmd(&["HSET", "Customer/C1/Account/A2", "balance", "9"]), "NOPERM");
    assert_eq!(t.cmd(&["HSET", "Customer/C1/Account/A2", "status", "closed"]), Reply::Int(0));
    err_starts(&t.cmd(&["SCAN", "0", "MATCH", "Customer/*"]), "NOPERM");
    err_starts(&t.cmd(&["DEL", "Customer/C1/Account/A2"]), "NOPERM");
    assert_eq!(c.cmd(&["HGET", "Customer/C1/Account/A2", "status"]), bulk("closed"));
    assert_eq!(t.cmd(&["QUIT"]), ok());

    // Plain text only on loopback.
    let l = s.rt.block_on(tokio::net::TcpListener::bind("0.0.0.0:0")).unwrap();
    assert!(s.rt.block_on(oliviadb_server::resp::serve(s.app.clone(), l, None)).is_err());
}

#[test]
fn redis_returns_the_native_mask_and_never_resolves_agent_state_keys() {
    let s = server("masked-state");
    let a = s.listen("127.0.0.1:0", None);
    let mut c = connect(a);
    assert_eq!(c.cmd(&["AUTH", "k-app"]), ok());
    assert_eq!(c.cmd(&["SET", "Customer/C1", C1]), ok());
    assert_eq!(c.cmd(&["HGET", "Customer/C1", "tax_id"]), bulk("123456789012"));
    assert_eq!(c.cmd(&["AUTH", "k-masked"]), ok());
    assert_eq!(c.cmd(&["HGET", "Customer/C1", "tax_id"]), bulk("********9012"));
    for r in [c.cmd(&["GET", "Customer/C1"]), c.cmd(&["JSON.GET", "Customer/C1", "$"])] {
        assert_eq!(json_of(&r)["fields"]["tax_id"], "********9012");
    }
    let state = &s.app.core.memory().state;
    state.put("bank", "masked", &["Customer".into()], "state-only", serde_json::json!({"tax_id": "123456789012"}), &Default::default()).unwrap();
    assert_eq!(c.cmd(&["GET", "Customer/state-only"]), Reply::Nil);
    assert_eq!(c.cmd(&["HGET", "Customer/state-only", "tax_id"]), Reply::Nil);
}

#[test]
fn redis_cli_over_tls() {
    const IMAGE: &str = "redis:7-alpine";
    let ok_cmd = |c: &mut Command| c.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if !ok_cmd(Command::new("docker").args(["image", "inspect", IMAGE])) && !ok_cmd(Command::new("docker").args(["pull", IMAGE])) {
        eprintln!("\n*** SKIPPED redis_cli_over_tls: docker or the {IMAGE} image is not available ***\n");
        return;
    }
    let s = server("cli");
    let cert = rcgen::generate_simple_self_signed(vec!["host.docker.internal".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let port = s.listen("0.0.0.0:0", Some(tls)).port().to_string();
    let cli = |extra: &[&str], input: &str| -> String {
        let mut c = Command::new("docker");
        c.args(["run", "--rm", "-i", "--add-host=host.docker.internal:host-gateway", IMAGE, "redis-cli", "--tls", "--insecure", "-h", "host.docker.internal"]);
        c.args(["-p", &port, "--user", "app", "--pass", "k-app", "--no-auth-warning"]).args(extra);
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        assert!(o.status.success(), "redis-cli: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    // redis-cli reading commands from a pipe prints replies raw, one line per element
    // (a nil as an empty line).
    let out = cli(
        &[],
        concat!(
            "SET Merchant/M5 \"{\\\"name\\\":\\\"Tea\\\",\\\"mcc\\\":\\\"5814\\\"}\" NX\n",
            "HGETALL Merchant/M5\n",
            "HSET Merchant/M5 name \"Tea House\"\n",
            "HGET Merchant/M5 name\n",
            "MULTI\n",
            "HSET Merchant/M5 mcc 5815\n",
            "DEL Merchant/M5\n",
            "EXEC\n",
            "MULTI\n",
            "HSET Merchant/M6 name Kiosk mcc 5499\n",
            "HSET Merchant/M7 name Kiosk mcc 5499\n",
            "EXEC\n",
            "HSET Merchant/M6 name Kiosk mcc 5499\n",
            "SCAN 0 MATCH Merchant/* COUNT 10\n",
            "EXISTS Merchant/M5 Merchant/M6 Merchant/M7\n",
            "GET Merchant/M5\n",
        ),
    );
    // MULTI on one record: [0, 1]; on two records: refused (txn scope aggregate), nothing
    // written (M7 absent below).
    let want = [
        "OK",
        "mcc",
        "5814",
        "name",
        "Tea",
        "0",
        "Tea House",
        "OK",
        "QUEUED",
        "QUEUED",
        "0",
        "1",
        "OK",
        "QUEUED",
        "QUEUED",
        "EXECABORT Transaction discarded: NOPERM refused by access profile: profile app: one transaction writes Merchant/M6 and Merchant/M7; its scope is one aggregate record",
        // (redis-cli follows an error reply with an empty line)
        "",
        "2",
        "0",
        "Merchant/M6",
        "1",
        "",
    ];
    assert_eq!(out.lines().collect::<Vec<_>>(), want, "{out}");
    // RESP3 (-3: HELLO 3): the hash arrives as a map, which redis-cli prints one
    // "field value" pair per line (an array would be one element per line, as above).
    let out = cli(&["-3"], "HGETALL Merchant/M6\n");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["mcc 5499", "name Kiosk"], "{out}");
}

const M: &str = r#"{"name": "Shop", "mcc": "5812"}"#;

/// Issue 418: a key that is not a path of a served aggregate is an error, not a missing node;
/// a path that names a listing is an error in a command that takes a node. A well-formed path
/// of an absent node stays nil. (docs/facades.md, "Differences from Redis".)
#[test]
fn a_key_that_is_not_a_node_path_is_an_error() {
    let s = server("keys418");
    let a = s.listen("127.0.0.1:0", None);
    let mut c = connect(a);
    assert_eq!(c.cmd(&["AUTH", "k-app"]), ok());
    for k in ["foo", "Nope/x", "Merchants/M1"] {
        for cmd in ["GET", "JSON.GET", "HGETALL", "HGET", "EXISTS"] {
            let args: Vec<&str> = if cmd == "HGET" { vec![cmd, k, "name"] } else { vec![cmd, k] };
            err_starts(&c.cmd(&args), "ERR");
        }
    }
    for cmd in ["GET", "HGETALL"] {
        err_starts(&c.cmd(&[cmd, "Merchant"]), "ERR");
    }
    assert_eq!(c.cmd(&["GET", "Merchant/absent"]), Reply::Nil);
    assert_eq!(c.cmd(&["HGETALL", "Merchant/absent"]), Reply::Array(vec![]));
    // Issue 553: DEL answers the same text for the same cause as the reads; an absent node is 0.
    let get = c.cmd(&["GET", "foo"]);
    assert_eq!(c.cmd(&["DEL", "foo"]), get);
    assert_eq!(c.cmd(&["UNLINK", "foo"]), get);
    err_starts(&c.cmd(&["DEL", "Merchant/absent", "Nope/x"]), "ERR \"Nope/x\" is not a path of a served aggregate");
    assert_eq!(c.cmd(&["DEL", "Merchant/absent"]), Reply::Int(0));
}

/// Issue 419: `COUNT` is a hint and `KEYS` pages, so both work under a `list ... limit`.
#[test]
fn keys_and_scan_stay_within_the_grants_list_limit() {
    let s = server("limit419");
    let a = s.listen("127.0.0.1:0", None);
    let mut c = connect(a);
    assert_eq!(c.cmd(&["AUTH", "k-small"]), ok());
    for i in 0..5 {
        assert_eq!(c.cmd(&["SET", &format!("Merchant/M{i}"), M, "NX"]), ok());
    }
    let keys = c.cmd(&["KEYS", "Merchant/*"]);
    let Reply::Array(k) = keys else { panic!("{keys:?}") };
    assert_eq!(k.len(), 5);
    let scan = c.cmd(&["SCAN", "0", "MATCH", "Merchant/*", "COUNT", "1000"]);
    let Reply::Array(parts) = scan else { panic!("{scan:?}") };
    let Reply::Array(page) = &parts[1] else { panic!("{parts:?}") };
    assert_eq!(page.len(), 2, "a page of the grant's limit, with a cursor for the rest");
    assert_ne!(parts[0], bulk("0"));
}

/// Issue 420: CLIENT SETNAME is kept, CLIENT ID is unique per connection, and an unknown field
/// of a hash is named, not reported as a missing permission.
#[test]
fn client_name_and_id_and_unknown_hash_fields() {
    let s = server("client420");
    let a = s.listen("127.0.0.1:0", None);
    let (mut c, mut d) = (connect(a), connect(a));
    assert_eq!(c.cmd(&["AUTH", "k-app"]), ok());
    assert_eq!(d.cmd(&["AUTH", "k-app"]), ok());
    assert_eq!(c.cmd(&["CLIENT", "GETNAME"]), Reply::Nil);
    assert_eq!(c.cmd(&["CLIENT", "SETNAME", "worker-1"]), ok());
    assert_eq!(c.cmd(&["CLIENT", "GETNAME"]), bulk("worker-1"));
    assert_eq!(d.cmd(&["CLIENT", "GETNAME"]), Reply::Nil);
    err_starts(&c.cmd(&["CLIENT", "SETNAME", "a b"]), "ERR Client names");
    let (x, y) = (c.cmd(&["CLIENT", "ID"]), d.cmd(&["CLIENT", "ID"]));
    assert_ne!(x, y);
    let e = c.cmd(&["HSET", "Merchant/M3", "bogus", "1"]);
    err_starts(&e, "ERR Merchant has no field bogus");
}

#[test]
fn the_error_before_a_close_reaches_a_client_that_sent_more() {
    let srv = server("linger");
    let a = srv.listen("127.0.0.1:0", None);
    let mut s = TcpStream::connect(a).unwrap();
    // More arguments than a connection may send before it authenticated (server-limits.md 8):
    // the server refuses at the first line, with the rest of the command unread.
    let mut b = b"*20\r\n".to_vec();
    for _ in 0..20 {
        b.extend_from_slice(b"$1\r\nx\r\n");
    }
    // More than the server takes into its read buffer, so that input is left in the socket.
    b.resize(32 << 10, b'x');
    s.write_all(&b).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut got = vec![];
    s.read_to_end(&mut got).unwrap_or_else(|e| panic!("{e}: {got:?}"));
    assert!(got.starts_with(b"-ERR Protocol error"), "{}", String::from_utf8_lossy(&got));
}

/// What `MULTI` queues is bounded while it queues, not only at `EXEC`: a key without the write
/// scope queues nothing, and the queue and the watched keys stay within the server's
/// `txn_limits` (256 records and 4 MiB unless configured).
#[test]
fn multi_is_bounded_while_it_queues() {
    let s = server("multi-bounds");
    let a = s.listen("127.0.0.1:0", None);
    let mut r = connect(a);
    r.cmd(&["AUTH", "k-read"]);
    r.cmd(&["MULTI"]);
    for w in [&["SET", "Merchant/M1", r#"{"name": "x", "mcc": "1"}"#][..], &["HSET", "Merchant/M1", "name", "x"], &["DEL", "Merchant/M1"]] {
        err_starts(&r.cmd(w), "NOPERM writes need the write scope");
    }
    err_starts(&r.cmd(&["EXEC"]), "EXECABORT");

    let mut c = connect(a);
    c.cmd(&["AUTH", "k-app"]);
    c.cmd(&["MULTI"]);
    for i in 0..256 {
        assert_eq!(c.cmd(&["DEL", &format!("Merchant/M{i}")]), Reply::Simple("QUEUED".into()), "{i}");
    }
    // A second write to a record that is in it adds no record.
    assert_eq!(c.cmd(&["DEL", "Merchant/M0"]), Reply::Simple("QUEUED".into()));
    err_starts(&c.cmd(&["DEL", "Merchant/M256"]), "ERR the transaction is over txn_limits.max_records (256)");
    err_starts(&c.cmd(&["EXEC"]), "EXECABORT");

    let value = format!(r#"{{"name": "{}"}}"#, "x".repeat(600_000));
    c.cmd(&["MULTI"]);
    for _ in 0..6 {
        assert_eq!(c.cmd(&["SET", "Merchant/M1", &value]), Reply::Simple("QUEUED".into()));
    }
    err_starts(&c.cmd(&["SET", "Merchant/M1", &value]), "ERR the transaction is over txn_limits.max_bytes (4194304)");
    err_starts(&c.cmd(&["EXEC"]), "EXECABORT");
    // The next transaction starts from nothing.
    c.cmd(&["MULTI"]);
    assert_eq!(c.cmd(&["SET", "Merchant/M1", &value]), Reply::Simple("QUEUED".into()));
    c.cmd(&["DISCARD"]);

    for i in 0..256 {
        assert_eq!(c.cmd(&["WATCH", &format!("Merchant/W{i}")]), ok(), "{i}");
    }
    err_starts(&c.cmd(&["WATCH", "Merchant/W256"]), "ERR WATCH: more than 256 records");
    assert_eq!(c.cmd(&["UNWATCH"]), ok());
    assert_eq!(c.cmd(&["WATCH", "Merchant/W256"]), ok());
}
