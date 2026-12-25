// SPDX-License-Identifier: Apache-2.0
//! Small native JSON client for local operator commands. The Unix socket keeps
//! cleartext native authentication off the network; credentials never go in arguments.

use serde_json::Value;
use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub(crate) const REORG: u8 = 0x13;
pub(crate) const BULK: u8 = 0x14;
const MAX_FRAME: usize = 1 << 20;

pub(crate) struct Client(UnixStream);

// Native fields use unsigned LEB128 lengths; only the frame header is fixed width.
fn varint(out: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        out.push((n as u8) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn lp(out: &mut Vec<u8>, bytes: &[u8]) {
    varint(out, bytes.len());
    out.extend_from_slice(bytes);
}

fn json_bytes(reply: &[u8]) -> Result<&[u8], String> {
    let bad = || "invalid native JSON result length".to_string();
    let mut len = 0;
    for (i, &byte) in reply.iter().take(3).enumerate() {
        len |= usize::from(byte & 127) << (7 * i);
        if byte & 128 == 0 {
            return (reply.len() == i + 1 + len).then(|| &reply[i + 1..]).ok_or_else(bad);
        }
    }
    Err(bad())
}

/// Whether the server at `path`, running as `peer`, may be sent a request and the API key by
/// a tool running as `own`. A server of the same user or of root is. Another user's is too (a
/// sidecar, a shared volume), unless a directory on the way to the socket is writable by every
/// account, sticky or not: any of them can put a socket under the expected name there. Both the
/// path as given and where its links lead are looked at.
fn trusted_server(path: &Path, peer: u32, own: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if peer == own || peer == 0 {
        return Ok(());
    }
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let given = std::path::absolute(path).map_err(failed)?;
    let real = std::fs::canonicalize(path).map_err(failed)?;
    for d in given.ancestors().skip(1).chain(real.ancestors().skip(1)) {
        let mode = std::fs::metadata(d).map_err(|e| format!("{}: {e}", d.display()))?.permissions().mode();
        if mode & 0o002 != 0 {
            return Err(format!(
                "{}: the server there runs as another account (uid {peer}) and {} is open to every account; nothing was sent. Put the socket in a directory that others cannot write",
                path.display(),
                d.display()
            ));
        }
    }
    Ok(())
}

/// Why the socket could not be opened; for a refusal of permission, whose the socket is and
/// what lets another account in (OliviaDB/oliviadb#1149).
fn connect_error(path: &Path, e: std::io::Error) -> String {
    use std::os::unix::fs::MetadataExt;
    if e.kind() != std::io::ErrorKind::PermissionDenied {
        return format!("native socket: {e}");
    }
    let whose = match std::fs::metadata(path) {
        Ok(m) => format!("mode {:03o}, user {}, group {}", m.mode() & 0o777, m.uid(), m.gid()),
        Err(_) => "in a directory this account may not search".into(),
    };
    format!(
        "native socket {}: {e} ({whose}). Run this as the server's user, or have the operator name a group of this account in native_socket_group in the server's configuration",
        path.display()
    )
}

impl Client {
    pub(crate) fn connect(path: &Path) -> Result<Self, String> {
        let socket = UnixStream::connect(path).map_err(|e| connect_error(path, e))?;
        // Before a byte is sent: whose process listens there.
        let (peer, _) = crate::local::peer(&socket).map_err(|e| format!("native socket: peer credentials: {e}"))?;
        // SAFETY: geteuid has no preconditions.
        trusted_server(path, peer, unsafe { libc::geteuid() })?;
        socket.set_read_timeout(Some(Duration::from_secs(30))).map_err(|e| e.to_string())?;
        socket.set_write_timeout(Some(Duration::from_secs(30))).map_err(|e| e.to_string())?;
        let mut client = Client(socket);
        let (op, ready) = client.exchange(0x01, &[0, 1, 0, 1, 0])?;
        if op != 0x02 || ready.get(..2) != Some(&[0, 1]) {
            return Err("native listener did not negotiate version 1".into());
        }
        let mut line = String::new();
        std::io::stdin().lock().take(16385).read_line(&mut line).map_err(|_| "could not read the API key from standard input")?;
        let key = line.trim_end_matches(['\r', '\n']);
        if key.is_empty() || line.len() > 16384 {
            return Err("supply one API key on standard input (maximum 16384 bytes)".into());
        }
        let mut auth = vec![];
        lp(&mut auth, b"token");
        lp(&mut auth, key.as_bytes());
        if client.exchange(0x03, &auth)?.0 != 0x04 {
            return Err("native authentication failed".into());
        }
        Ok(client)
    }

    fn exchange(&mut self, op: u8, body: &[u8]) -> Result<(u8, Vec<u8>), String> {
        if body.len() + 10 > MAX_FRAME {
            return Err("native request exceeds the frame limit".into());
        }
        self.0.write_all(&((body.len() + 6) as u32).to_be_bytes()).map_err(connection_error)?;
        self.0.write_all(&[op, 0, 0, 0, 0, 1]).map_err(connection_error)?;
        self.0.write_all(body).map_err(connection_error)?;
        let mut header = [0; 10];
        self.0.read_exact(&mut header).map_err(connection_error)?;
        let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        if !(6..=MAX_FRAME - 4).contains(&len) || header[5..] != [0, 0, 0, 0, 1] {
            return Err("invalid native reply header".into());
        }
        let mut response = vec![0; len - 6];
        self.0.read_exact(&mut response).map_err(connection_error)?;
        Ok((header[4], response))
    }

    pub(crate) fn call(&mut self, route: u8, path: &str, query: &[(&str, &str)], body: &[u8]) -> Result<Value, String> {
        let mut req = vec![route];
        lp(&mut req, path.as_bytes());
        varint(&mut req, query.len());
        for (k, v) in query {
            lp(&mut req, k.as_bytes());
            lp(&mut req, v.as_bytes());
        }
        lp(&mut req, body);
        let (op, reply) = self.exchange(0x10, &req)?;
        if !matches!(op, 0x13 | 0x14) || reply.len() < 3 {
            return Err("expected a native JSON result".into());
        }
        let v: Value = serde_json::from_slice(json_bytes(&reply[2..])?).map_err(|e| format!("native JSON: {e}"))?;
        if op == 0x14 {
            return Err(format!("native request failed ({}): {}", u16::from_be_bytes(reply[..2].try_into().unwrap()), v["detail"]));
        }
        Ok(v)
    }
}

fn connection_error(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted => {
            "the server closed the connection; re-run the same command to resume from the checkpoint".into()
        }
        _ => format!("native reply: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// A socket of another account under a directory every account can write, sticky or not, is
    /// not spoken to; one of the same account or of root is, and one of another elsewhere.
    #[test]
    fn a_stranger_in_a_directory_open_to_all_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let (sticky, open, private) = (t.path().join("sticky"), t.path().join("open"), t.path().join("private"));
        for d in [&sticky, &open, &private] {
            std::fs::create_dir_all(d.join("sub")).unwrap();
            std::fs::write(d.join("sub/s.sock"), b"").unwrap();
        }
        std::os::unix::fs::symlink(private.join("sub/s.sock"), sticky.join("link.sock")).unwrap();
        std::fs::set_permissions(&sticky, std::fs::Permissions::from_mode(0o1777)).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        for s in [sticky.join("sub/s.sock"), open.join("sub/s.sock"), sticky.join("link.sock")] {
            let e = trusted_server(&s, 1001, 1000).unwrap_err();
            assert!(e.contains("nothing was sent"), "{e}");
            assert!(trusted_server(&s, 1000, 1000).is_ok());
            assert!(trusted_server(&s, 0, 1000).is_ok());
        }
        // Only where the temporary directory of this run is not itself open to all.
        if std::env::temp_dir().ancestors().all(|d| std::fs::metadata(d).is_ok_and(|m| m.permissions().mode() & 0o002 == 0)) {
            assert!(trusted_server(&private.join("sub/s.sock"), 1001, 1000).is_ok());
        }
    }

    /// A socket this account may not open: the error names its mode, its owner and group, and
    /// what to do (OliviaDB/oliviadb#1149).
    #[test]
    fn a_socket_of_another_account_says_whose_it_is() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return; // root opens any socket
        }
        let t = tempfile::tempdir().unwrap();
        let sock = t.path().join("s");
        let _l = UnixListener::bind(&sock).unwrap();
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o000)).unwrap();
        let m = std::fs::metadata(&sock).unwrap();
        let e = Client::connect(&sock).err().unwrap();
        for part in [format!("mode 000, user {}, group {}", m.uid(), m.gid()), "native_socket_group".into(), "Permission denied".into()] {
            assert!(e.contains(&part), "{part}: {e}");
        }
    }

    #[test]
    fn closed_connection_says_to_resume_from_checkpoint() {
        let dir = std::env::temp_dir().join(format!("oliviadb-admin-eof-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("native.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(stream);
        });
        let mut client = Client(UnixStream::connect(&sock).unwrap());
        let err = client.exchange(0x10, &[]).unwrap_err();
        srv.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(err.contains("server closed the connection"), "{err}");
        assert!(err.contains("resume from the checkpoint"), "{err}");
        assert!(!err.contains("failed to fill whole buffer"), "{err}");
    }
}
