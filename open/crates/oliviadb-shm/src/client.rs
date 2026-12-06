// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The program's side of the local call path: attach at the server's Unix socket, then
//! requests through the call slot. Shared by the Rust client of `oliviadb-ops` and the C
//! ABI of `liboliviadb_dli`; what a lost server means for the program is theirs to say.

use crate::{Response, Slot, decode_response, encode_call, encode_control};
#[cfg(not(unix))]
use nounix::UnixStream;
use oliviadb_core::json::Json;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// How the program waits for answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Spin on the call slot (the server's poller spins too): the lowest latency, a core
    /// busy on each side while calls come.
    Poll,
    /// A byte over the socket each way: both sides sleep between calls.
    Wake,
}

/// Why a request got no answer the program can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The server's socket ended: the server is gone.
    Lost,
    /// The request or the answer did not follow the protocol (text says how).
    Protocol(String),
}

/// A call's answer.
#[derive(Debug, Clone)]
pub struct CallReply {
    pub status: [u8; 2],
    pub frozen: bool,
    pub io: Vec<u8>,
    pub mask: Vec<u8>,
    pub error: Option<String>,
    pub observed: Option<String>,
}

pub struct LocalClient {
    sock: UnixStream,
    slot: Slot,
    mode: Mode,
    req: Vec<u8>,
    resp: Vec<u8>,
    /// The attach answer (server instance, pid, slot path).
    pub hello: Json,
}

impl LocalClient {
    /// Attach for session `session`.
    pub fn attach(path: &Path, mode: Mode, session: &str) -> std::io::Result<LocalClient> {
        let mut sock = UnixStream::connect(path)?;
        let m = if mode == Mode::Poll { "poll" } else { "wake" };
        let mut line =
            Json::Obj([("op", "attach"), ("session", session), ("mode", m)].into_iter().map(|(k, v)| (k.to_string(), Json::Str(v.to_string()))).collect())
                .canonical();
        line.push('\n');
        sock.write_all(line.as_bytes())?;
        // The server writes nothing more on the socket before the first request, so the
        // reader holds no byte beyond the answer.
        let mut text = String::new();
        BufReader::new(&mut sock).read_line(&mut text)?;
        let hello = Json::parse_decimals(text.trim_end()).map_err(|e| std::io::Error::other(e.to_string()))?;
        if hello.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(std::io::Error::other(hello.get("error").and_then(|v| v.as_str()).unwrap_or("attach refused").to_string()));
        }
        let slot = Slot::open(Path::new(hello.get("slot").and_then(|v| v.as_str()).unwrap_or("")))?;
        if mode == Mode::Poll {
            sock.set_nonblocking(true)?;
        }
        Ok(LocalClient { sock, slot, mode, req: vec![], resp: vec![], hello })
    }

    /// A request of the line protocol; its answer (refusals included, `ok` false).
    pub fn request(&mut self, req: &Json) -> Result<Json, Failure> {
        encode_control(&mut self.req, req.canonical().as_bytes());
        self.transact()?;
        match decode_response(&self.resp) {
            Ok(Response::Control(t)) => {
                std::str::from_utf8(t).ok().and_then(|t| Json::parse_decimals(t).ok()).ok_or_else(|| Failure::Protocol("an answer that is not JSON".into()))
            }
            Ok(Response::Call { .. }) => Err(Failure::Protocol("a call's answer to a request that was no call".into())),
            Err(e) => Err(Failure::Protocol(e)),
        }
    }

    /// A DL/I call: `Ok(Ok(reply))`, or `Ok(Err(refusal))` with the server's JSON refusal.
    pub fn call(&mut self, func: &[u8; 4], pcb: u16, io: &[u8], ssas: &[&[u8]]) -> Result<Result<CallReply, Json>, Failure> {
        encode_call(&mut self.req, func, pcb, io, ssas).map_err(Failure::Protocol)?;
        self.transact()?;
        match decode_response(&self.resp) {
            Ok(Response::Call { status, frozen, io, mask, error, observed }) => {
                Ok(Ok(CallReply { status, frozen, io: io.to_vec(), mask: mask.to_vec(), error: error.map(String::from), observed: observed.map(String::from) }))
            }
            Ok(Response::Control(t)) => match std::str::from_utf8(t).ok().and_then(|t| Json::parse_decimals(t).ok()) {
                Some(j) => Ok(Err(j)),
                None => Err(Failure::Protocol("an answer that is not JSON".into())),
            },
            Err(e) => Err(Failure::Protocol(e)),
        }
    }

    /// Put the request in the slot and wait for its answer; `Lost` when the server's
    /// socket ends first.
    fn transact(&mut self) -> Result<(), Failure> {
        let seq = self.slot.put_request(&self.req).map_err(Failure::Protocol)?;
        match self.mode {
            Mode::Wake => {
                let mut b = [0u8; 1];
                if self.sock.write_all(&[1]).is_err() || self.sock.read_exact(&mut b).is_err() {
                    return Err(Failure::Lost);
                }
                if !self.slot.response_ready(seq) {
                    return Err(Failure::Protocol("woken without an answer".into()));
                }
            }
            Mode::Poll => {
                let t0 = Instant::now();
                let mut spins = 0u32;
                while !self.slot.response_ready(seq) {
                    spins = spins.wrapping_add(1);
                    if spins.is_multiple_of(256) {
                        // The guard: the socket's end is the server's death.
                        let mut b = [0u8; 16];
                        match self.sock.read(&mut b) {
                            Ok(0) => return Err(Failure::Lost),
                            Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => return Err(Failure::Lost),
                            _ => {}
                        }
                        if t0.elapsed() > Duration::from_micros(100) {
                            std::thread::yield_now();
                        }
                    } else {
                        std::hint::spin_loop();
                    }
                }
            }
        }
        self.slot.take_response(&mut self.resp).map_err(Failure::Protocol)
    }
}

/// Without Unix sockets the local call path is not there: connecting fails saying so, so no
/// [`LocalClient`] exists and the other methods are never reached.
#[cfg(not(unix))]
mod nounix {
    use std::io;
    use std::path::Path;

    pub struct UnixStream(());

    impl UnixStream {
        pub fn connect(_: &Path) -> io::Result<UnixStream> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "the local call path (Unix socket) needs Unix; use the TCP client"))
        }
        pub fn set_nonblocking(&self, _: bool) -> io::Result<()> {
            unreachable!("no UnixStream exists without Unix")
        }
    }

    impl io::Read for UnixStream {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            unreachable!("no UnixStream exists without Unix")
        }
    }

    impl io::Write for UnixStream {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            unreachable!("no UnixStream exists without Unix")
        }
        fn flush(&mut self) -> io::Result<()> {
            unreachable!("no UnixStream exists without Unix")
        }
    }
}
