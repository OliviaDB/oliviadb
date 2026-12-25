// SPDX-License-Identifier: Apache-2.0
//! macOS: the shared library's install name is `@rpath/liboliviadb_dli.dylib`. Without this the linker
//! records the path cargo built it at (its build directory), every program linked against a
//! copy of the library (the release archive's) records that path too, and dyld fails to load
//! it on any other machine ("Library not loaded:" followed by the CI build directory). With `@rpath` the
//! program finds the library through its own run path (`-Wl,-rpath,DIR`), as on Linux, where
//! the linker records the bare file name.
//!
//! The library also exports only its C interface (`-exported_symbols_list`). Without a list the Zig
//! linker of the Linux cross build exported every Rust symbol of the library and its dependencies
//! (11,000 of them), kept all the code they name, and the dylib was three times the size of the
//! Linux library (OliviaDB/oliviadb#274); with the list `-dead_strip` can drop the rest.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let list = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("exported_symbols.txt");
        std::fs::write(&list, "_oliviadb_*\n_AIBTDLI\n_ASMTDLI\n_CBLTDLI\n_CEETDLI\n_PLITDLI\n_aibtdli\n_asmtdli\n_cbltdli\n_ceetdli\n_plitdli\n").unwrap();
        println!("cargo:rustc-cdylib-link-arg=-Wl,-exported_symbols_list,{}", list.display());
        println!("cargo:rustc-cdylib-link-arg=-Wl,-dead_strip");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/liboliviadb_dli.dylib");
    }
}
