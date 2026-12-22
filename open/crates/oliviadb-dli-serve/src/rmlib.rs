// SPDX-License-Identifier: Apache-2.0
//! The installation's own randomizing routines for a server: `oliviadb serve --randomizer
//! NAME=LIB` (docs/operations.md) and the `randomizers` of the network server's `dli`
//! section (docs/dli-quickstart.md). A shared library that exports
//!
//! ```c
//! int oliviadb_randomizer(void *ctx, const char *module, const unsigned char *key, size_t len,
//!                         const oliviadb_rmname *rm, uint32_t *block, uint32_t *anchor);
//! ```
//!
//! the signature of the C ABI's `oliviadb_register_randomizer2` callback (`ctx` is NULL):
//! the module name the DBD uses (RMNAME=), the root key, the RMNAME parameters (anchor
//! points per block, blocks, bytes); it returns 0 with the relative block number and the
//! anchor point (1-based), or non-zero for a failure (the call gets AO). OliviaDB never
//! supplies a vendor's module: the library is the installation's.

#[cfg(unix)]
use oliviadb_dli::dbd::Rmname;
use oliviadb_dli::randomizer::FnRandomizer;
#[cfg(unix)]
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Arc;

#[cfg(unix)]
#[repr(C)]
struct RmParms {
    anchors: u32,
    blocks: u32,
    bytes: u32,
}

#[cfg(unix)]
type Entry = unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize, *const RmParms, *mut u32, *mut u32) -> c_int;

#[cfg(unix)]
/// The library's handle, kept while its routine is registered.
struct Lib(*mut c_void);
// The handle is only used to keep the library loaded and to close it.
#[cfg(unix)]
unsafe impl Send for Lib {}
#[cfg(unix)]
unsafe impl Sync for Lib {}

#[cfg(unix)]
impl Drop for Lib {
    fn drop(&mut self) {
        // SAFETY: the handle dlopen gave, closed once, after the last call through it.
        unsafe {
            libc::dlclose(self.0);
        }
    }
}

#[cfg(unix)]
/// Load `lib` and return its routine as a randomizer.
pub fn load(lib: &Path) -> Result<Arc<FnRandomizer>, String> {
    // An absolute path for a file: dyld refuses a relative one in a program with the hardened
    // runtime, which the released macOS binaries have (OliviaDB/oliviadb#869).
    let lib = if lib.exists() { std::path::absolute(lib).unwrap_or_else(|_| lib.to_path_buf()) } else { lib.to_path_buf() };
    let lib = lib.as_path();
    let c = CString::new(lib.as_os_str().as_encoded_bytes()).map_err(|_| format!("{}: a NUL in the path", lib.display()))?;
    // SAFETY: dlopen with a NUL-terminated path; the result is checked.
    let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if h.is_null() {
        // SAFETY: dlerror returns a NUL-terminated message or NULL.
        let why = unsafe {
            let e = libc::dlerror();
            if e.is_null() { "cannot be loaded".to_string() } else { std::ffi::CStr::from_ptr(e).to_string_lossy().into_owned() }
        };
        return Err(format!("{}: {why}", lib.display()));
    }
    // SAFETY: dlsym on a live handle with a NUL-terminated name.
    let sym = unsafe { libc::dlsym(h, c"oliviadb_randomizer".as_ptr()) };
    if sym.is_null() {
        return Err(format!("{}: exports no function oliviadb_randomizer", lib.display()));
    }
    // SAFETY: the library promises the documented signature (module docs).
    let f: Entry = unsafe { std::mem::transmute::<*mut c_void, Entry>(sym) };
    let keep = Arc::new(Lib(h));
    Ok(Arc::new(FnRandomizer(Box::new(move |key: &[u8], rm: &Rmname| {
        let _ = &keep;
        let module = CString::new(rm.module.clone()).unwrap_or_default();
        let parms = RmParms { anchors: rm.anchors, blocks: rm.blocks, bytes: rm.bytes };
        let (mut b, mut a) = (0u32, 0u32);
        // SAFETY: valid pointers for the call's duration.
        let rc = unsafe { f(std::ptr::null_mut(), module.as_ptr(), key.as_ptr(), key.len(), &parms, &mut b, &mut a) };
        if rc != 0 {
            return Err(format!("randomizing module {} failed (return code {rc})", rm.module));
        }
        Ok((b, a))
    }))))
}

/// Register the module `name` (as RMNAME= gives it, or `*` for every module not registered
/// by its own name) on `sys`: `lib` is a shared library [`load`] reads, or `OLVHASH1` for
/// OliviaDB's own module (the installation accepts OliviaDB's order of roots for it).
pub fn register(sys: &mut oliviadb_dli::System, name: &str, lib: &Path) -> Result<(), String> {
    let r: Arc<dyn oliviadb_dli::randomizer::Randomizer> =
        if lib.as_os_str() == "OLVHASH1" { Arc::new(oliviadb_dli::randomizer::OlvHash1) } else { load(lib)? };
    sys.randomizers.register(name, r);
    Ok(())
}

/// Without dlopen (not Unix) an installation's randomizing library cannot be loaded: the
/// server refuses the `--randomizer`/`randomizers` setting at start, naming it.
#[cfg(not(unix))]
pub fn load(lib: &Path) -> Result<Arc<FnRandomizer>, String> {
    Err(format!("{}: randomizing libraries are loaded with dlopen, which this platform does not have", lib.display()))
}
