// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! macOS: the shared library's install name is `@rpath/liboliviadb_dli_jni.dylib`. Without this the linker
//! records the path cargo built it at (its build directory), every program linked against a
//! copy of the library (the release archive's) records that path too, and dyld fails to load
//! it on any other machine ("Library not loaded:" followed by the CI build directory). With `@rpath` the
//! program finds the library through its own run path (`-Wl,-rpath,DIR`), as on Linux, where
//! the linker records the bare file name.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/liboliviadb_dli_jni.dylib");
    }
}
