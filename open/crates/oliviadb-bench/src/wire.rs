// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! What a run moves over its sockets, counted the same way for every target that uses it:
//! a wrapper under TLS on the TCP stream, so bytes are what goes over the wire (TLS records
//! included) and reads and writes are the socket calls that moved data (each a `recv` or
//! `send` of the process). The wrapper only counts; the client does the same work with it.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

static RX: AtomicU64 = AtomicU64::new(0);
static TX: AtomicU64 = AtomicU64::new(0);
static READS: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// A native protocol frame received (counted by the native client).
pub fn frame_received() {
    FRAMES.fetch_add(1, Relaxed);
}

/// Totals since the process started: bytes received, bytes sent, reads, writes, native
/// frames received.
pub fn totals() -> [u64; 5] {
    [RX.load(Relaxed), TX.load(Relaxed), READS.load(Relaxed), WRITES.load(Relaxed), FRAMES.load(Relaxed)]
}

/// A stream whose traffic is counted.
pub struct Counted<S>(pub S);

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.0).poll_read(cx, buf);
        let n = buf.filled().len() - before;
        if n > 0 {
            RX.fetch_add(n as u64, Relaxed);
            READS.fetch_add(1, Relaxed);
        }
        r
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.0).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &r
            && *n > 0
        {
            TX.fetch_add(*n as u64, Relaxed);
            WRITES.fetch_add(1, Relaxed);
        }
        r
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.0).poll_write_vectored(cx, bufs);
        if let Poll::Ready(Ok(n)) = &r
            && *n > 0
        {
            TX.fetch_add(*n as u64, Relaxed);
            WRITES.fetch_add(1, Relaxed);
        }
        r
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// CPU seconds this process has used (user and system), from `ps`.
#[cfg(not(windows))]
pub fn own_cpu_secs() -> Option<f64> {
    let out = std::process::Command::new("ps").args(["-o", "cputime=", "-p", &std::process::id().to_string()]).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?;
    // [[dd-]hh:]mm:ss[.cc]
    let s = s.trim();
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r),
        None => (0.0, s),
    };
    let mut secs = 0.0;
    for part in rest.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(days * 86400.0 + secs)
}

/// CPU seconds this process has used (user and kernel). See GetProcessTimes:
/// https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getprocesstimes
#[cfg(windows)]
pub fn own_cpu_secs() -> Option<f64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    let (mut creation, mut exit, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: the pseudo-handle refers to the current process and the four outputs
    // are distinct, writable FILETIMEs. The pseudo-handle does not need closing.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    // Each tick is 100 ns.
    Some((ticks(kernel) as f64 + ticks(user) as f64) / 10_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn counts_what_moves_through_the_wrapper() {
        let (a, mut b) = tokio::io::duplex(1 << 16);
        let mut a = Counted(a);
        let t0 = totals();
        a.write_all(b"hello").await.unwrap();
        let mut got = [0u8; 5];
        b.read_exact(&mut got).await.unwrap();
        b.write_all(b"answer!").await.unwrap();
        let mut back = [0u8; 7];
        a.read_exact(&mut back).await.unwrap();
        let t1 = totals();
        // Other tests of this process do not use the wrapper, so the deltas are exact.
        assert_eq!((t1[0] - t0[0], t1[1] - t0[1]), (7, 5));
        assert!(t1[2] > t0[2] && t1[3] > t0[3]);
    }

    #[test]
    fn process_cpu_time_is_available_and_nondecreasing() {
        let before = own_cpu_secs().expect("process CPU time must be available");
        let after = own_cpu_secs().expect("process CPU time must be available");
        assert!(before.is_finite() && before >= 0.0);
        assert!(after.is_finite() && after >= before);
    }
}
