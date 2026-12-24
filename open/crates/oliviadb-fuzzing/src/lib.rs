// SPDX-License-Identifier: Apache-2.0
//! The entry points of the fuzz targets in `open/fuzz`: one function per parser that reads
//! bytes from outside the process. Each takes one input and must return without panicking,
//! without hanging and without allocating what the input claims; a parser's own error is a
//! normal outcome. The cargo-fuzz targets call these functions under libFuzzer (nightly);
//! this crate's tests run the seed inputs and every input that once crashed through them on
//! the stable toolchain.
//!
//! | Function | What it reads |
//! |---|---|
//! | [`native_frames`] | native protocol frames and the connection's handshake state machine |
//! | [`dli_frames`] | DL/I program frames 0x30 to 0x3A against a served DL/I system |
//! | [`pg_wire`] | PostgreSQL startup packet, typed messages and their fields |
//! | [`sql_text`] | the SQL text the PostgreSQL projection parses |
//! | [`scram`] | SCRAM-SHA-256 client messages and stored verifiers |
//! | [`wal_read`] | a write-ahead log file |
//! | [`manifest_read`] | a manifest file |
//! | [`table_read`] | a table file: footer, index, filter, blocks, iteration, lookups |
//! | [`olv_schema`] | `.olv` schema source text |

use oliviadb_core::node::Node;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::table::{Table, TableIter};
use oliviadb_core::vfs::Vfs;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// The native protocol: frames split from the input and driven through one connection.
pub fn native_frames(data: &[u8]) {
    oliviadb_server::wire::fuzz_one(data);
}

/// `.olv` schema text: lexer, parser and checks.
pub fn olv_schema(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = oliviadb_schema::load(text);
    }
}

/// SQL text as a client sends it in a Query or Parse message.
pub fn sql_text(data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = oliviadb_sql::sql::parse(text);
    }
}

/// Splits `data` at zero bytes into at most `n` parts (text, lossily decoded).
fn parts(data: &[u8], n: usize) -> Vec<String> {
    let mut v: Vec<String> = data.splitn(n, |b| *b == 0).map(|p| String::from_utf8_lossy(p).into_owned()).collect();
    v.resize(n, String::new());
    v
}

/// SCRAM-SHA-256 (RFC 5802, RFC 7677): a stored verifier's text, then an exchange with a
/// client-first and a client-final message, all from the input (separated by zero bytes).
/// The password and salt of the server's verifier come from the input too.
pub fn scram(data: &[u8]) {
    use oliviadb_sql::wire::{Scram, Verifier, unb64};
    let p = parts(data, 5);
    let _ = Verifier::parse(&p[0]);
    let _ = unb64(&p[0]);
    // One iteration: the exchange's parsing is under test, not the key stretching.
    let v = Verifier::from_password(&p[1], p[2].as_bytes(), 1);
    if let Ok(s) = Scram::start(v, &p[3], "fuzz-server-nonce") {
        let _ = s.server_first();
        let _ = s.finish(&p[4]);
    }
}

/// The PostgreSQL protocol up to the messages' fields: the startup packet and its
/// parameters, then typed messages until the input ends, each read field by field as the
/// server reads the messages of the extended protocol (Parse, Bind, Describe, Execute,
/// Close, Query, password and SASL responses).
pub fn pg_wire(data: &[u8]) {
    use oliviadb_sql::wire::{Body, read_msg_max, read_startup, startup_params};
    let mut s = std::io::Cursor::new(data.to_vec());
    if let Ok((_, body)) = read_startup(&mut s) {
        let _ = startup_params(&body);
    }
    while let Ok((t, body)) = read_msg_max(&mut s, 1 << 16) {
        let mut b = Body::new(&body);
        let _ = (|| -> Result<(), String> {
            match t {
                b'P' => {
                    b.cstr()?;
                    b.cstr()?;
                    for _ in 0..b.count()? {
                        b.i32()?;
                    }
                }
                b'B' => {
                    b.cstr()?;
                    b.cstr()?;
                    for _ in 0..b.count()? {
                        b.i16()?;
                    }
                    for _ in 0..b.count()? {
                        let n = b.i32()?;
                        if n >= 0 {
                            b.bytes(n as usize)?;
                        }
                    }
                    for _ in 0..b.count()? {
                        b.i16()?;
                    }
                }
                b'D' | b'C' => {
                    b.bytes(1)?;
                    b.cstr()?;
                }
                b'E' => {
                    b.cstr()?;
                    b.i32()?;
                }
                b'Q' => {
                    sql_text(b.cstr()?.as_bytes());
                }
                b'p' => {
                    b.cstr()?;
                    let n = b.i32()?;
                    if n >= 0 {
                        b.bytes(n as usize)?;
                    }
                }
                _ => {
                    b.rest();
                }
            }
            Ok(())
        })();
    }
}

/// A store file in a simulated file system: `data` written and made durable as `name`.
fn sim_file(name: &str, data: &[u8]) -> Arc<SimVfs> {
    let vfs = SimVfs::new(0);
    let mut f = vfs.create(name).expect("create in the simulated file system");
    f.append(data).expect("append in the simulated file system");
    f.sync().expect("sync in the simulated file system");
    vfs
}

/// A write-ahead log file (spec/storage-format.md): every valid record and the valid
/// prefix's length, which never exceeds the file.
pub fn wal_read(data: &[u8]) {
    let vfs = sim_file("log", data);
    let f = vfs.open("log").expect("open in the simulated file system");
    if let Ok((_, valid)) = oliviadb_core::wal::read_all(f.as_ref()) {
        assert!(valid <= data.len() as u64, "the valid prefix of the log ends inside the file");
    }
}

/// A manifest file (spec/storage-format.md): every valid batch of edits and the valid
/// prefix's length.
pub fn manifest_read(data: &[u8]) {
    let vfs = sim_file("manifest", data);
    let f = vfs.open("manifest").expect("open in the simulated file system");
    if let Ok((_, valid)) = oliviadb_core::manifest::read_all(f.as_ref()) {
        assert!(valid <= data.len() as u64, "the valid prefix of the manifest ends inside the file");
    }
}

/// A table file: opened (footer, index, filter), iterated from the start, searched, and
/// scrubbed. Every step may refuse the file as corrupt; none may panic.
pub fn table_read(data: &[u8]) {
    let vfs: Arc<dyn Vfs> = sim_file("table", data);
    let node = Node::new(1 << 20, 16, 1 << 24);
    let Ok(t) = Table::open(1, vfs, "table", node) else { return };
    let mut it = TableIter::new(&t);
    if it.seek_first().is_ok() {
        let mut n = 0;
        while it.valid() && n < 100_000 {
            let _ = (it.key(), it.ts(), it.value());
            if it.next().is_err() {
                break;
            }
            n += 1;
        }
    }
    let mut it = TableIter::new(&t);
    let _ = it.seek(b"k", u64::MAX);
    let _ = t.get(b"k", u64::MAX);
    let _ = t.get(b"", 0);
    let _ = t.scrub();
}

const DBD: &str = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=16
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=BAL,BYTES=10,START=7,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ACCT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=ACCTPSB
         END
";

/// The server with a DL/I system of one database (ACCTDB) whose PSB ACCTPSB principal
/// `batch` may schedule; built once per process in a temporary directory.
fn dli_app() -> &'static Arc<oliviadb_server::App> {
    static APP: OnceLock<Arc<oliviadb_server::App>> = OnceLock::new();
    APP.get_or_init(|| {
        use oliviadb_server::auth::AuthConfig;
        use oliviadb_server::dli::{Dli, DliConfig};
        use oliviadb_server::dli_programs::ProgramsConfig;
        let d: PathBuf = std::env::temp_dir().join(format!("oliviadb-fuzz-dli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("library")).expect("temporary directory");
        std::fs::write(d.join("library/acctdb.dbd"), DBD).expect("DBD source");
        std::fs::write(d.join("library/acctpsb.psb"), PSB).expect("PSB source");
        let mut grants = HashMap::new();
        grants.insert("batch".to_string(), vec!["ACCTPSB".to_string()]);
        let cfg = DliConfig {
            store: d.join("system"),
            store_name: "dli/system".into(),
            library: d.join("library"),
            databases: vec![],
            runtime: oliviadb_dli::Runtime::ASCII_BE,
            views: vec![],
            tenant_views: vec![],
            randomizers: vec![],
            mapping: None,
            programs: Some(ProgramsConfig {
                unix: None,
                lock_timeout: Some(std::time::Duration::from_millis(10)),
                record_prefetch_bytes: None,
                pattern_bytes: None,
                grants,
                tenant_grants: Default::default(),
                ..Default::default()
            }),
        };
        let dli = Dli::open(&cfg).expect("DL/I system");
        let mem = oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("mem"), oliviadb_testkit::key("fuzz-dli"))).expect("memory");
        let mut a = oliviadb_server::App::new(
            oliviadb_mcp::Core::new(Arc::new(mem)),
            AuthConfig { jwt: None, api_keys: vec![] },
            Arc::new(oliviadb_server::MemoryOnly),
        );
        a.dli = Some(Arc::new(dli));
        Arc::new(a)
    })
}

/// DL/I program frames (spec/dli-programs.md section 3) on one connection: the input is a
/// sequence of `[selector][length: u16 big-endian][body]`; the selector picks one of the
/// opcodes 0x30 to 0x3A (requests and the server's own answers, which a client must not
/// send). The calls run against a real DL/I system, so a SCHEDULE followed by CALLs
/// reaches the call path. At the end the connection ends as a dropped socket does.
pub fn dli_frames(data: &[u8]) {
    use oliviadb_server::dli_programs::{ConnPrograms, end_connection, frame, op};
    const OPS: [u8; 19] = [
        op::DLI_SCHEDULE,
        op::DLI_CALL,
        op::DLI_CALL_AHEAD,
        op::DLI_SETTLE,
        op::DLI_WATCH,
        op::DLI_TAKE_BACK,
        op::DLI_CALL_GROUP,
        op::DLI_CALL_GROUP_SYNC,
        op::DLI_CALL_READS,
        op::DLI_RESULTS,
        op::DLI_END,
        op::DLI_OUTCOME,
        op::DLI_LIBRARY,
        op::DLI_LAYOUT,
        op::DLI_SCHEDULED,
        op::DLI_RESULT,
        op::DLI_DONE,
        op::DLI_MEMBERS,
        op::DLI_LAYOUT_NUMBER,
    ];
    let app = dli_app();
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: oliviadb_mcp::Identity {
            tenant: "t".into(),
            principal: "batch".into(),
            teams: vec![],
            profiles: vec![oliviadb_mcp::Profile::Read, oliviadb_mcp::Profile::Memory],
        },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let progs = Mutex::new(ConnPrograms::default());
    let mut rest = data;
    while rest.len() >= 3 {
        let opcode = OPS[rest[0] as usize % OPS.len()];
        let n = (u16::from_be_bytes([rest[1], rest[2]]) as usize).min(rest.len() - 3);
        let body = &rest[3..3 + n];
        rest = &rest[3 + n..];
        let _ = frame(app, &caller, "fuzz", &progs, opcode, body, 1 << 19);
    }
    end_connection(app.dli.as_ref().map(|d| d.engine()), &progs);
}

/// A fuzz target: its name and its entry point.
pub type Target = (&'static str, fn(&[u8]));

/// Every target by name, for the tests and tools that run inputs from files.
pub const TARGETS: [Target; 9] = [
    ("native_frames", native_frames),
    ("dli_frames", dli_frames),
    ("pg_wire", pg_wire),
    ("sql_text", sql_text),
    ("scram", scram),
    ("wal_read", wal_read),
    ("manifest_read", manifest_read),
    ("table_read", table_read),
    ("olv_schema", olv_schema),
];
