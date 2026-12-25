// SPDX-License-Identifier: Apache-2.0
//! Host filesystem and process metrics for `/metrics` and OTLP export.
//!
//! Process metric names follow the Prometheus Client Library Guidelines for standard process
//! collectors (<https://prometheus.io/docs/instrumenting/writing_clientlibs/#standard-and-runtime-collectors>):
//! - `process_resident_memory_bytes` (gauge)
//! - `process_open_fds` (gauge)
//! - `process_max_fds` (gauge)
//! - `process_cpu_seconds_total` (counter)
//!
//! Filesystem space for the data directory uses POSIX `statvfs(3)` (`f_bavail * f_frsize` for
//! bytes available to an unprivileged server process, `f_blocks * f_frsize` for total bytes).

use std::path::Path;

/// Free (available to unprivileged process) and total bytes of the data directory's filesystem.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DiskStats {
    pub(crate) free_bytes: u64,
    pub(crate) total_bytes: u64,
}

/// Process resource usage matching the Prometheus `process_*` standard collector names.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProcessStats {
    pub(crate) resident_memory_bytes: Option<u64>,
    pub(crate) open_fds: Option<u64>,
    pub(crate) max_fds: Option<u64>,
    pub(crate) cpu_seconds_total: Option<f64>,
}

/// Query free and total bytes for the filesystem containing `path`.
#[cfg(unix)]
pub(crate) fn disk_stats(path: &Path) -> Option<DiskStats> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    let frsize = st.f_frsize as u64;
    if frsize == 0 {
        return None;
    }
    Some(DiskStats { free_bytes: (st.f_bavail as u64).saturating_mul(frsize), total_bytes: (st.f_blocks as u64).saturating_mul(frsize) })
}

#[cfg(not(unix))]
pub(crate) fn disk_stats(_path: &Path) -> Option<DiskStats> {
    None
}

/// Collect current process resident memory, open/max file descriptors, and cumulative CPU seconds.
pub(crate) fn process_stats() -> ProcessStats {
    ProcessStats { resident_memory_bytes: resident_memory_bytes(), open_fds: open_fds(), max_fds: max_fds(), cpu_seconds_total: cpu_seconds_total() }
}

#[cfg(target_os = "linux")]
fn resident_memory_bytes() -> Option<u64> {
    // Linux proc(5): /proc/self/statm fields are "size resident shared text lib data dt" in pages.
    let text = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return None;
    }
    Some(pages.saturating_mul(page_size as u64))
}

#[cfg(target_os = "macos")]
fn resident_memory_bytes() -> Option<u64> {
    // macOS <libproc.h>: proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &info, size) populates
    // pti_resident_size with the process's current resident memory in bytes.
    let pid = unsafe { libc::getpid() };
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let ret = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, (&mut info as *mut libc::proc_taskinfo).cast(), size) };
    if ret == size { Some(info.pti_resident_size) } else { None }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn resident_memory_bytes() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn open_fds() -> Option<u64> {
    let n = std::fs::read_dir("/proc/self/fd").ok()?.count() as u64;
    Some(n.saturating_sub(1))
}

#[cfg(target_os = "macos")]
fn open_fds() -> Option<u64> {
    let n = std::fs::read_dir("/dev/fd").ok()?.count() as u64;
    Some(n.saturating_sub(1))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn open_fds() -> Option<u64> {
    None
}

#[cfg(unix)]
fn max_fds() -> Option<u64> {
    // POSIX getrlimit(2) RLIMIT_NOFILE: soft limit on open file descriptors.
    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } != 0 {
        return None;
    }
    if rl.rlim_cur != libc::RLIM_INFINITY {
        #[allow(clippy::unnecessary_cast)]
        return Some(rl.rlim_cur as u64);
    }
    let open_max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    (open_max > 0).then_some(open_max as u64)
}

#[cfg(not(unix))]
fn max_fds() -> Option<u64> {
    None
}

#[cfg(unix)]
fn cpu_seconds_total() -> Option<f64> {
    // POSIX getrusage(2) RUSAGE_SELF: cumulative user + system CPU time.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) } != 0 {
        return None;
    }
    let user = ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
    let sys = ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
    Some((user + sys).max(0.0))
}

#[cfg(not(unix))]
fn cpu_seconds_total() -> Option<f64> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn collects_disk_and_process_stats() {
        let d = disk_stats(Path::new(".")).expect("statvfs on cwd");
        assert!(d.total_bytes > 0);
        assert!(d.free_bytes <= d.total_bytes);

        let p = process_stats();
        assert!(p.resident_memory_bytes.unwrap() > 0);
        let open = p.open_fds.unwrap();
        let max = p.max_fds.unwrap();
        assert!(open > 0);
        assert!(max >= open);
        assert!(p.cpu_seconds_total.unwrap() >= 0.0);
    }
}
