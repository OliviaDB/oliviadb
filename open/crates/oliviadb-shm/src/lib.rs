// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The shared-memory call slot between a program and the local DL/I server
//! (docs/operations.md, "The local call path").
//!
//! A slot is a file both processes map: a header with the two sequence numbers, a request
//! area the program writes and a response area the server writes. A DL/I program has at
//! most one call in flight, so the ring of the design has depth one: the program writes a
//! request and raises the request sequence number; the server copies the request out,
//! runs it, writes the response and sets the response sequence number to the request's.
//!
//! Neither side trusts the other's memory: a reader takes the length once, checks it
//! against the area's capacity and copies the bytes into private memory before decoding
//! them, so a program that rewrites the area while the server reads it changes nothing
//! the server has checked (no double fetch). Decoding checks that the lengths add up.
//!
//! How a side learns that the other wrote (spinning on the sequence number, or a byte on
//! a socket) and that the other died is the user's affair ([`Slot`] only holds data).

pub mod client;

use std::fs::File;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// "OLVSLOT1".
pub const MAGIC: u64 = u64::from_be_bytes(*b"OLVSLOT1");
/// Largest SSA count of a call (DL/I has at most 15 levels).
pub const MAX_SSAS: usize = 15;

#[cfg(unix)]
const O_MAGIC: usize = 0;
#[cfg(unix)]
const O_CAP: usize = 8;
const O_EPOCH: usize = 16;
const O_REQ: usize = 64;
const O_RESP: usize = 128;
const O_CLOSED: usize = 192;
const HEADER: usize = 256;

/// The program's side left (set by the program or by the server that saw it go).
pub const CLIENT_LEFT: u32 = 1;
/// The server's side left.
pub const SERVER_LEFT: u32 = 2;

/// A mapped slot.
pub struct Slot {
    ptr: *mut u8,
    len: usize,
    cap: usize,
    _file: File,
}

// The mapping is plain memory shared by design; every access to the shared header goes
// through atomics and the areas are copied under the sequence protocol.
unsafe impl Send for Slot {}
unsafe impl Sync for Slot {}

fn area_len(cap: usize) -> usize {
    (4 + cap).div_ceil(64) * 64
}

#[cfg(unix)]
fn total_len(cap: usize) -> usize {
    HEADER + 2 * area_len(cap)
}

/// The local call path needs shared file mappings and Unix sockets (docs/operations.md, "The
/// local call path"); elsewhere every slot operation fails saying so.
#[cfg(not(unix))]
fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "the local call path (shared-memory call slot) needs Unix; use the TCP client")
}

#[cfg(not(unix))]
unsafe fn unmap(_p: *mut u8, _len: usize) {}

/// Unmaps a mapping made by `map`.
///
/// # Safety
/// `p` and `len` are those of one mapping made by `map`, not used afterwards.
#[cfg(unix)]
unsafe fn unmap(p: *mut u8, len: usize) {
    // SAFETY: the caller's contract.
    unsafe {
        libc::munmap(p as *mut libc::c_void, len);
    }
}

#[cfg(unix)]
fn map(file: &File, len: usize) -> io::Result<*mut u8> {
    use std::os::fd::AsRawFd;
    // SAFETY: a fresh shared mapping of a file opened read-write and at least `len` long;
    // the result is checked for MAP_FAILED.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
    if p == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(p as *mut u8)
}

impl Slot {
    /// Without Unix there is no call slot (see [`unsupported`]).
    #[cfg(not(unix))]
    pub fn create(_path: &Path, _cap: usize, _epoch: u64) -> io::Result<Slot> {
        Err(unsupported())
    }

    /// Create the slot file at `path` (it must not exist) with areas of `cap` bytes, for
    /// a server run identified by `epoch`.
    #[cfg(unix)]
    pub fn create(path: &Path, cap: usize, epoch: u64) -> io::Result<Slot> {
        if cap == 0 || cap > u32::MAX as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "slot capacity out of range"));
        }
        // Only the server's user may map it, whatever the umask (0600; `chmod` after create,
        // since a mode at open is reduced by the umask).
        let file = {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let f = OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)?;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            f
        };

        let len = total_len(cap);
        file.set_len(len as u64)?;
        let ptr = map(&file, len)?;
        let s = Slot { ptr, len, cap, _file: file };
        s.a64(O_CAP).store(cap as u64, Ordering::Relaxed);
        s.a64(O_EPOCH).store(epoch, Ordering::Relaxed);
        s.a64(O_MAGIC).store(MAGIC, Ordering::Release);
        Ok(s)
    }

    /// Without Unix there is no call slot (see [`unsupported`]).
    #[cfg(not(unix))]
    pub fn open(_path: &Path) -> io::Result<Slot> {
        Err(unsupported())
    }

    /// Map an existing slot file.
    #[cfg(unix)]
    pub fn open(path: &Path) -> io::Result<Slot> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let flen = file.metadata()?.len() as usize;
        if flen < HEADER {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a call slot (too short)"));
        }
        let head = map(&file, HEADER)?;
        // SAFETY: `head` maps HEADER bytes; offsets are 8-aligned within it.
        let (magic, cap) = unsafe {
            let m = (*(head.add(O_MAGIC) as *const AtomicU64)).load(Ordering::Acquire);
            let c = (*(head.add(O_CAP) as *const AtomicU64)).load(Ordering::Relaxed);
            unmap(head, HEADER);
            (m, c as usize)
        };
        if magic != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a call slot (magic)"));
        }
        if cap == 0 || cap > u32::MAX as usize || total_len(cap) != flen {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "call slot size does not match its capacity"));
        }
        let len = total_len(cap);
        let ptr = map(&file, len)?;
        Ok(Slot { ptr, len, cap, _file: file })
    }

    fn a64(&self, off: usize) -> &AtomicU64 {
        debug_assert!(off + 8 <= HEADER && off.is_multiple_of(8));
        // SAFETY: inside the mapped header, 8-aligned (the mapping is page-aligned).
        unsafe { &*(self.ptr.add(off) as *const AtomicU64) }
    }

    fn a32(&self, off: usize) -> &AtomicU32 {
        // SAFETY: as `a64`.
        unsafe { &*(self.ptr.add(off) as *const AtomicU32) }
    }

    /// Bytes an area holds.
    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// The server run the slot was made by.
    pub fn epoch(&self) -> u64 {
        self.a64(O_EPOCH).load(Ordering::Relaxed)
    }

    fn put(&self, area: usize, payload: &[u8]) -> Result<(), String> {
        if payload.len() > self.cap {
            return Err(format!("{} bytes do not fit the call slot ({} bytes)", payload.len(), self.cap));
        }
        let base = HEADER + area * area_len(self.cap);
        // SAFETY: base + 4 + len <= self.len by the capacity check and the layout.
        unsafe {
            std::ptr::write_volatile(self.ptr.add(base) as *mut [u8; 4], (payload.len() as u32).to_le_bytes());
            std::ptr::copy_nonoverlapping(payload.as_ptr(), self.ptr.add(base + 4), payload.len());
        }
        Ok(())
    }

    /// Copy an area into `out`: the length is read once and checked, then the bytes are
    /// copied (decode `out`, never the shared area).
    fn take(&self, area: usize, out: &mut Vec<u8>) -> Result<(), String> {
        let base = HEADER + area * area_len(self.cap);
        // SAFETY: the length field is inside the mapping.
        let n = u32::from_le_bytes(unsafe { std::ptr::read_volatile(self.ptr.add(base) as *const [u8; 4]) }) as usize;
        if n > self.cap {
            return Err(format!("the call slot claims {n} bytes, more than its {} bytes", self.cap));
        }
        out.clear();
        out.reserve(n);
        // SAFETY: base + 4 + n <= self.len (checked above); `out` has room for n bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(self.ptr.add(base + 4), out.as_mut_ptr(), n);
            out.set_len(n);
        }
        Ok(())
    }

    /// Program: write a request and publish it; returns its sequence number.
    pub fn put_request(&self, payload: &[u8]) -> Result<u64, String> {
        self.put(0, payload)?;
        Ok(self.a64(O_REQ).fetch_add(1, Ordering::AcqRel) + 1)
    }

    /// Program: whether the response to request `seq` is there.
    pub fn response_ready(&self, seq: u64) -> bool {
        self.a64(O_RESP).load(Ordering::Acquire) == seq
    }

    /// Program: copy the response out.
    pub fn take_response(&self, out: &mut Vec<u8>) -> Result<(), String> {
        self.take(1, out)
    }

    /// Server: the sequence number of a request newer than `served`, if one was published.
    pub fn pending(&self, served: u64) -> Option<u64> {
        let r = self.a64(O_REQ).load(Ordering::Acquire);
        (r > served).then_some(r)
    }

    /// Server: copy the request out.
    pub fn take_request(&self, out: &mut Vec<u8>) -> Result<(), String> {
        self.take(0, out)
    }

    /// Server: write the response to request `seq` and publish it.
    pub fn put_response(&self, seq: u64, payload: &[u8]) -> Result<(), String> {
        self.put(1, payload)?;
        self.a64(O_RESP).store(seq, Ordering::Release);
        Ok(())
    }

    /// Mark a side as gone.
    pub fn leave(&self, side: u32) {
        self.a32(O_CLOSED).fetch_or(side, Ordering::AcqRel);
    }

    /// The sides that left ([`CLIENT_LEFT`], [`SERVER_LEFT`]).
    pub fn left(&self) -> u32 {
        self.a32(O_CLOSED).load(Ordering::Acquire)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `create`/`open`, unmapped once.
        unsafe {
            unmap(self.ptr, self.len);
        }
    }
}

// ---- messages ------------------------------------------------------------------------

const K_CALL: u8 = 1;
const K_CONTROL: u8 = 2;

/// A request as the server decodes it (borrowing the private copy).
#[derive(Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// A DL/I call: function (4 bytes, the server's character set), PCB number (0: the
    /// I/O PCB), I/O area, SSAs.
    Call { func: [u8; 4], pcb: u16, io: &'a [u8], ssas: Vec<&'a [u8]> },
    /// Any other request: a JSON object of the server's line protocol.
    Control(&'a [u8]),
}

/// A response as the program decodes it.
#[derive(Debug, PartialEq, Eq)]
pub enum Response<'a> {
    /// A call's answer: status code (2 characters), whether the node's writes are frozen,
    /// the I/O area and the PCB mask after the call, the call's error text, the observe
    /// finding.
    Call { status: [u8; 2], frozen: bool, io: &'a [u8], mask: &'a [u8], error: Option<&'a str>, observed: Option<&'a str> },
    /// A JSON object of the server's line protocol (any answer that is not a call's
    /// success, refusals included).
    Control(&'a [u8]),
}

fn u32le(n: usize) -> [u8; 4] {
    (n as u32).to_le_bytes()
}

/// Encode a call request into `out`.
pub fn encode_call(out: &mut Vec<u8>, func: &[u8; 4], pcb: u16, io: &[u8], ssas: &[&[u8]]) -> Result<(), String> {
    if ssas.len() > MAX_SSAS {
        return Err(format!("{} SSAs, at most {MAX_SSAS}", ssas.len()));
    }
    out.clear();
    out.push(K_CALL);
    out.extend_from_slice(func);
    out.extend_from_slice(&pcb.to_le_bytes());
    out.push(ssas.len() as u8);
    out.extend_from_slice(&u32le(io.len()));
    for s in ssas {
        out.extend_from_slice(&u32le(s.len()));
    }
    out.extend_from_slice(io);
    for s in ssas {
        out.extend_from_slice(s);
    }
    Ok(())
}

/// Encode a control request or response (a JSON text) into `out`.
pub fn encode_control(out: &mut Vec<u8>, json: &[u8]) {
    out.clear();
    out.push(K_CONTROL);
    out.extend_from_slice(json);
}

/// Encode a call's answer into `out`.
pub fn encode_reply(out: &mut Vec<u8>, status: [u8; 2], frozen: bool, io: &[u8], mask: &[u8], error: Option<&str>, observed: Option<&str>) {
    let e = error.unwrap_or("").as_bytes();
    let o = observed.unwrap_or("").as_bytes();
    let flags = frozen as u8 | (error.is_some() as u8) << 1 | (observed.is_some() as u8) << 2;
    out.clear();
    out.push(K_CALL);
    out.extend_from_slice(&status);
    out.push(flags);
    for n in [io.len(), mask.len(), e.len(), o.len()] {
        out.extend_from_slice(&u32le(n));
    }
    for b in [io, mask, e, o] {
        out.extend_from_slice(b);
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len()).ok_or("message shorter than its lengths")?;
        let r = &self.b[self.at..end];
        self.at = end;
        Ok(r)
    }
    fn u32(&mut self) -> Result<usize, String> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()) as usize)
    }
    fn end(&self) -> Result<(), String> {
        if self.at == self.b.len() { Ok(()) } else { Err("message longer than its lengths".into()) }
    }
}

/// Decode a request (from the private copy).
pub fn decode_request(b: &[u8]) -> Result<Request<'_>, String> {
    let mut r = Reader { b, at: 0 };
    match r.bytes(1)?[0] {
        K_CONTROL => Ok(Request::Control(&b[1..])),
        K_CALL => {
            let func: [u8; 4] = r.bytes(4)?.try_into().unwrap();
            let pcb = u16::from_le_bytes(r.bytes(2)?.try_into().unwrap());
            let n = r.bytes(1)?[0] as usize;
            if n > MAX_SSAS {
                return Err(format!("{n} SSAs, at most {MAX_SSAS}"));
            }
            let io_len = r.u32()?;
            let mut lens = Vec::with_capacity(n);
            for _ in 0..n {
                lens.push(r.u32()?);
            }
            let io = r.bytes(io_len)?;
            let mut ssas = Vec::with_capacity(n);
            for l in lens {
                ssas.push(r.bytes(l)?);
            }
            r.end()?;
            Ok(Request::Call { func, pcb, io, ssas })
        }
        k => Err(format!("unknown request kind {k}")),
    }
}

/// Decode a response (from the private copy).
pub fn decode_response<'a>(b: &'a [u8]) -> Result<Response<'a>, String> {
    let mut r = Reader { b, at: 0 };
    match r.bytes(1)?[0] {
        K_CONTROL => Ok(Response::Control(&b[1..])),
        K_CALL => {
            let status: [u8; 2] = r.bytes(2)?.try_into().unwrap();
            let flags = r.bytes(1)?[0];
            let (a, m, e, o) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
            let io = r.bytes(a)?;
            let mask = r.bytes(m)?;
            let text = |x: &'a [u8]| std::str::from_utf8(x).map_err(|_| "text not UTF-8".to_string());
            let error = text(r.bytes(e)?)?;
            let observed = text(r.bytes(o)?)?;
            r.end()?;
            Ok(Response::Call {
                status,
                frozen: flags & 1 != 0,
                io,
                mask,
                error: (flags & 2 != 0).then_some(error),
                observed: (flags & 4 != 0).then_some(observed),
            })
        }
        k => Err(format!("unknown response kind {k}")),
    }
}
