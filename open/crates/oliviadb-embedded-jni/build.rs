// SPDX-License-Identifier: Apache-2.0
//! macOS: the shared library's install name is `@rpath/liboliviadb_embedded_jni.dylib` and it
//! exports only its JNI methods, as `liboliviadb_dli_jni` does (see that crate's build script for why).
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let list = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("exported_symbols.txt");
        std::fs::write(&list, "_Java_*\n").unwrap();
        println!("cargo:rustc-cdylib-link-arg=-Wl,-exported_symbols_list,{}", list.display());
        println!("cargo:rustc-cdylib-link-arg=-Wl,-dead_strip");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/liboliviadb_embedded_jni.dylib");
    }
}
