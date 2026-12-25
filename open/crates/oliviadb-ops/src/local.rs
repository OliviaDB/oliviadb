// SPDX-License-Identifier: Apache-2.0
//! The local call path of the DL/I server (docs/operations.md, "The local call path"):
//! programs on the server's node attach over a Unix socket and then make their calls
//! through a shared-memory call slot ([`oliviadb_shm::Slot`]) instead of TCP.
//!
//! Attaching: the program connects to the socket and sends one line of the server's
//! protocol, `{"op":"attach","session":...,"mode":"poll"|"wake"}`; the answer names the
//! slot file, which the program maps. From then on every request (calls in the binary form
//! of [`oliviadb_shm`], everything else as the JSON object of the line protocol) goes
//! through the slot, and the socket is the guard: either side sees the other's death as
//! the socket's end.
//!
//! * `wake`: after writing a request the program writes one byte to the socket and waits
//!   for one byte back; the session's thread sleeps in the socket read meanwhile.
//! * `poll`: nothing goes over the socket; one polling thread of the server serves every
//!   polling session's slot in turn and the program spins on the response sequence number.
//!   The poller spins while calls come (a call that finds it spinning is taken at once);
//!   after 2 ms without one it sleeps 50 µs between passes, after 100 ms 1 ms, so the
//!   first call after a pause waits up to that long. A call that must wait for a lock stays pending in its slot
//!   and is tried again every millisecond, so it does not hold up the other sessions.
//!
//! A program that goes away (its socket ends) is backed out and its locks released, as
//! over TCP; its slot file is removed.
//!
//! Who may attach: the socket (0600), the slot directory (0700) and the slots (0600) are the
//! server user's alone, whatever the umask; with a group ([`Access::group`]) they are given to
//! it (0660, 0750, 0660). Each connection's peer credentials (`getpeereid`, `SO_PEERCRED`)
//! are checked before anything is read: the server's own user, a user of
//! [`Access::allow`] or a member of the group by its primary group id; anyone else is refused.

use crate::server::{Session, Shared, call_once, handle, refused};
use crate::wire::{self, obj, s};
use oliviadb_core::json::Json;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_shm::{CLIENT_LEFT, Request, Slot, decode_request, encode_control, encode_reply};
use std::io::{BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Bytes of each area of a slot: room for the largest I/O area and mask DL/I allows with
/// 15 SSAs (a segment is at most 32 KiB; SSAs and the mask are far smaller).
pub const SLOT_CAPACITY: usize = 256 * 1024;

/// A polling session as the poller sees it.
struct Polled {
    slot: Slot,
    state: Mutex<Served>,
    gone: AtomicBool,
}

struct Served {
    ses: Session,
    served: u64,
    /// A call waiting for a lock: when it first waited and when it was last tried.
    waiting: Option<(Instant, Instant)>,
    buf: Vec<u8>,
    out: Vec<u8>,
}

pub(crate) struct Local {
    pub dir: PathBuf,
    group: Option<u32>,
    polled: Mutex<Vec<Arc<Polled>>>,
    /// Bumped whenever `polled` changes (the poller keeps its own copy of the list).
    generation: AtomicU64,
    slots: AtomicU64,
    poller: AtomicBool,
}

/// Who may attach besides the server's own user.
#[derive(Clone, Debug, Default)]
pub(crate) struct Access {
    pub allow: Vec<u32>,
    pub group: Option<u32>,
}

/// The user and primary group of the process at the other end of `c`.
pub(crate) fn peer(c: &UnixStream) -> std::io::Result<(u32, u32)> {
    use std::os::fd::AsRawFd;
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: a valid socket descriptor and two out parameters.
        if unsafe { libc::getpeereid(c.as_raw_fd(), &mut uid, &mut gid) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((uid, gid))
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd")))]
    {
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: a valid socket descriptor and an out buffer of the given length.
        if unsafe { libc::getsockopt(c.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((cred.uid, cred.gid))
    }
}

/// Whether the peer (`uid`, `gid`) may attach to a server running as `own`.
pub(crate) fn allowed(uid: u32, gid: u32, own: u32, a: &Access) -> bool {
    uid == own || a.allow.contains(&uid) || a.group == Some(gid)
}

fn set_mode(p: &Path, mode: u32, group: Option<u32>) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(g) = group {
        std::os::unix::fs::chown(p, None, Some(g)).map_err(|e| format!("{}: chown to group {g}: {e}", p.display()))?;
    }
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).map_err(|e| format!("{}: {e}", p.display()))
}

/// Remove what a server left at `path` and in its slot directory `dir`: its socket and its
/// slot files, one by one. Anything else is somebody's own and nothing is changed.
fn clear_old(path: &Path, dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    let theirs = |p: &Path, what: &str| Err(format!("{}: {what}; --local names a new socket (nothing was changed)", p.display()));
    if let Ok(m) = path.symlink_metadata()
        && !m.file_type().is_socket()
    {
        return theirs(path, "not a socket");
    }
    let mut old = vec![];
    let there = dir.symlink_metadata().ok();
    if let Some(m) = &there {
        if !m.is_dir() {
            return theirs(dir, "not a slot directory of a server");
        }
        let err = |e: std::io::Error| format!("{}: {e}", dir.display());
        for e in std::fs::read_dir(dir).map_err(err)? {
            let e = e.map_err(err)?;
            let kind = e.file_type().map_err(err)?;
            let name = e.file_name();
            let slot = name.to_str().and_then(|n| n.strip_prefix("slot-")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if !(slot && kind.is_file() || name == ".socket" && kind.is_socket()) {
                return theirs(dir, "not a slot directory of a server");
            }
            old.push(e.path());
        }
    }
    let _ = std::fs::remove_file(path);
    for f in old {
        std::fs::remove_file(&f).map_err(|e| format!("{}: {e}", f.display()))?;
    }
    if there.is_some() {
        std::fs::remove_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Listen on the Unix socket `path`; slot files go into `path` + ".slots".
pub(crate) fn start(sh: Arc<Shared>, path: &Path, access: Access) -> Result<(), String> {
    if UnixStream::connect(path).is_ok() {
        return Err(format!("{}: another server is listening there", path.display()));
    }
    // Only what a server left there is removed: its socket and its slot directory.
    let dir = PathBuf::from(format!("{}.slots", path.display()));
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!("--local {}: there is no directory {}; make it first (nothing was changed)", path.display(), parent.display()));
    }
    clear_old(path, &dir)?;
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    set_mode(&dir, 0o700, None)?;
    // The socket is made inside the private directory and given its mode there, then moved
    // into place: it is never reachable with the umask's mode.
    let tmp = dir.join(".socket");
    let listener = UnixListener::bind(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    set_mode(&tmp, if access.group.is_some() { 0o660 } else { 0o600 }, access.group)?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    if access.group.is_some() {
        set_mode(&dir, 0o750, access.group)?;
    }
    // SAFETY: geteuid has no preconditions.
    let own = unsafe { libc::geteuid() };
    let local = Arc::new(Local {
        dir,
        group: access.group,
        polled: Mutex::new(vec![]),
        generation: AtomicU64::new(0),
        slots: AtomicU64::new(0),
        poller: AtomicBool::new(false),
    });
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let Ok(mut c) = c else { continue };
            match peer(&c) {
                Ok((uid, gid)) if allowed(uid, gid, own, &access) => {}
                Ok((uid, _)) => {
                    let _ = wire::send(&mut c, &refused(format!("user {uid} may not attach on this socket"), false, false));
                    continue;
                }
                Err(e) => {
                    let _ = wire::send(&mut c, &refused(format!("peer credentials: {e}"), false, false));
                    continue;
                }
            }
            // The operator's requests are the server's own user's: the others the socket lets
            // in are programs' users.
            let operator = matches!(peer(&c), Ok((uid, _)) if uid == own);
            let (sh, local) = (sh.clone(), local.clone());
            std::thread::spawn(move || {
                sh.sessions.fetch_add(1, Ordering::Relaxed);
                let _ = connection(&sh, &local, c, operator);
                sh.sessions.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Ok(())
}

fn connection(sh: &Arc<Shared>, local: &Arc<Local>, c: UnixStream, operator: bool) -> std::io::Result<()> {
    let mut r = BufReader::new(c.try_clone()?);
    let mut w = c;
    let Some(req) = wire::recv_request(&mut r)? else { return Ok(()) };
    let mode = req.get("mode").and_then(|v| v.as_str()).unwrap_or("wake").to_string();
    if req.get("op").and_then(|v| v.as_str()) != Some("attach") || !matches!(mode.as_str(), "poll" | "wake") {
        return wire::send(&mut w, &refused("the first request on the local socket is attach, mode poll or wake".into(), false, false));
    }
    let n = local.slots.fetch_add(1, Ordering::Relaxed);
    let path = local.dir.join(format!("slot-{n}"));
    let slot = match Slot::create(&path, SLOT_CAPACITY, sh.epoch) {
        Ok(s) => s,
        Err(e) => return wire::send(&mut w, &refused(format!("{}: {e}", path.display()), true, false)),
    };
    if local.group.is_some()
        && let Err(e) = set_mode(&path, 0o660, local.group)
    {
        return wire::send(&mut w, &refused(e, true, false));
    }
    let mut ses = Session::new(req.get("session").and_then(|v| v.as_str()).unwrap_or("").to_string());
    let answer = obj([
        ("ok", Json::Bool(true)),
        ("instance", s(sh.instance.clone())),
        ("pid", Json::Int(std::process::id() as i64)),
        ("slot", s(path.display().to_string())),
        ("mode", s(mode.clone())),
        // The character set of program storage (function codes, SSAs, I/O areas).
        ("charset", s(if sh.rt.charset == Charset::Ebcdic { "ebcdic" } else { "ascii" })),
    ]);
    ses.admin = operator;
    wire::send(&mut w, &answer)?;
    let served = Served { ses, served: 0, waiting: None, buf: vec![], out: vec![] };
    let mut rest = r.into_inner();
    let state = if mode == "wake" {
        let mut st = served;
        let mut b = [0u8; 1];
        // One byte per request; the end of the socket is the program's end.
        while rest.read(&mut b).unwrap_or(0) == 1 {
            while let Some(seq) = slot.pending(st.served) {
                loop {
                    if serve(sh, &slot, &mut st, seq) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if w.write_all(&[1]).is_err() {
                break;
            }
        }
        slot.leave(CLIENT_LEFT);
        st.ses
    } else {
        let p = Arc::new(Polled { slot, state: Mutex::new(served), gone: AtomicBool::new(false) });
        local.polled.lock().unwrap().push(p.clone());
        local.generation.fetch_add(1, Ordering::AcqRel);
        if !local.poller.swap(true, Ordering::AcqRel) {
            let (sh, local) = (sh.clone(), local.clone());
            std::thread::spawn(move || poller(&sh, &local));
        }
        // The program never writes to the socket in this mode: its end is the program's.
        let mut b = [0u8; 64];
        while rest.read(&mut b).unwrap_or(0) > 0 {}
        p.gone.store(true, Ordering::Release);
        p.slot.leave(CLIENT_LEFT);
        local.polled.lock().unwrap().retain(|x| !Arc::ptr_eq(x, &p));
        local.generation.fetch_add(1, Ordering::AcqRel);
        let mut st = p.state.lock().unwrap();
        std::mem::replace(&mut st.ses, Session::new(String::new()))
    };
    // The program went away: dropping it backs its unit of work out and releases its locks.
    drop(state);
    let _ = std::fs::remove_file(&path);
    let _ = rest.flush();
    Ok(())
}

/// Serve request `seq` of a slot; `false` when it waits for a lock (try again later).
fn serve(sh: &Shared, slot: &Slot, st: &mut Served, seq: u64) -> bool {
    let Served { ses, served, waiting, buf, out } = st;
    let fail = |out: &mut Vec<u8>, j: Json| encode_control(out, j.canonical().as_bytes());
    match slot.take_request(buf) {
        Err(e) => fail(out, refused(e, false, false)),
        Ok(()) => match decode_request(buf) {
            Err(e) => fail(out, refused(format!("a malformed request: {e}"), false, false)),
            Ok(Request::Control(text)) => match std::str::from_utf8(text).ok().and_then(|t| Json::parse_decimals(t).ok()) {
                None => fail(out, refused("a control request that is not JSON".into(), false, false)),
                Some(j) if j.get("op").and_then(|v| v.as_str()) == Some("call") => {
                    fail(out, refused("calls on the local path go in the call form".into(), false, false))
                }
                Some(j) => fail(out, handle(sh, ses, &j)),
            },
            Ok(Request::Call { func, pcb, io, ssas }) => {
                let func = String::from_utf8_lossy(&func).trim_end().to_string();
                let mut io = io.to_vec();
                match call_once(sh, ses, &func, pcb as usize, &mut io, &ssas) {
                    Err(j) => fail(out, j),
                    Ok(None) => {
                        let now = Instant::now();
                        let first = waiting.map_or(now, |w| w.0);
                        if now.duration_since(first) <= sh.lock_wait {
                            *waiting = Some((first, now));
                            return false;
                        }
                        fail(out, refused(format!("a lock was not granted within {} ms", sh.lock_wait.as_millis()), true, false));
                    }
                    Ok(Some(c)) => {
                        let mask = &ses.prog.as_ref().expect("scheduled").masks[pcb as usize];
                        encode_reply(out, c.status.0, c.frozen, &io, mask, c.error.as_deref(), c.observed.as_deref());
                    }
                }
            }
        },
    }
    *waiting = None;
    *served = seq;
    if slot.put_response(seq, out).is_err() {
        // Larger than the slot (cannot happen within the capacity's bound): say so.
        let mut e = vec![];
        encode_control(&mut e, refused("the answer does not fit the call slot".into(), false, false).canonical().as_bytes());
        let _ = slot.put_response(seq, &e);
    }
    true
}

fn poller(sh: &Shared, local: &Local) {
    let mut list: Vec<Arc<Polled>> = vec![];
    let mut generation = u64::MAX;
    let mut last_work = Instant::now();
    loop {
        let g = local.generation.load(Ordering::Acquire);
        if g != generation {
            list = local.polled.lock().unwrap().clone();
            generation = g;
        }
        let mut worked = false;
        for p in &list {
            if p.gone.load(Ordering::Acquire) {
                continue;
            }
            let Ok(mut st) = p.state.try_lock() else { continue };
            let Some(seq) = p.slot.pending(st.served) else { continue };
            if let Some((_, tried)) = st.waiting
                && tried.elapsed() < Duration::from_millis(1)
            {
                continue;
            }
            worked |= serve(sh, &p.slot, &mut st, seq);
        }
        if worked {
            last_work = Instant::now();
        } else {
            let idle = last_work.elapsed();
            if idle > Duration::from_millis(100) {
                std::thread::sleep(Duration::from_millis(1));
            } else if idle > Duration::from_millis(2) {
                std::thread::sleep(Duration::from_micros(50));
            } else {
                std::hint::spin_loop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the socket and the slot files of a server are removed: a directory with anything
    /// else in it, whatever its name starts with, is left as it was.
    #[test]
    fn only_slot_files_are_removed() {
        let t = tempfile::tempdir().unwrap();
        let (path, dir) = (t.path().join("s"), t.path().join("s.slots"));
        std::fs::create_dir_all(dir.join("slot-notes")).unwrap();
        std::fs::write(dir.join("slot-1"), b"").unwrap();
        assert!(clear_old(&path, &dir).unwrap_err().contains("not a slot directory"));
        assert!(dir.join("slot-notes").is_dir() && dir.join("slot-1").is_file());
        std::fs::remove_dir(dir.join("slot-notes")).unwrap();
        clear_old(&path, &dir).unwrap();
        assert!(!dir.exists());
    }

    /// A peer that is not the server's user is refused unless allowed by user or group. The
    /// credentials are the kernel's for a real socket pair: here the peer is this test's
    /// user, so a server "running as" another user must refuse it.
    #[test]
    fn a_peer_of_another_user_is_refused() {
        let (a, _b) = UnixStream::pair().unwrap();
        let (uid, gid) = peer(&a).unwrap();
        // SAFETY: no preconditions.
        assert_eq!(uid, unsafe { libc::geteuid() });
        assert!(allowed(uid, gid, uid, &Access::default()));
        let other = uid.wrapping_add(1);
        assert!(!allowed(uid, gid, other, &Access::default()));
        assert!(allowed(uid, gid, other, &Access { allow: vec![uid], group: None }));
        assert!(allowed(uid, gid, other, &Access { allow: vec![], group: Some(gid) }));
        assert!(!allowed(uid, gid, other, &Access { allow: vec![other], group: Some(gid.wrapping_add(1)) }));
    }
}
