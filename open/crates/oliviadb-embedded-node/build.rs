// SPDX-License-Identifier: Apache-2.0
//! The addon names the N-API functions it calls (`napi_*`) without linking them: the Node process
//! that loads the file provides them. macOS wants that said (`-undefined dynamic_lookup`); Linux
//! allows undefined symbols in a shared library. Only the module's entry points are exported.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let list = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("exported_symbols.txt");
        std::fs::write(&list, "_napi_register_module_v1\n_node_api_module_get_api_version_v1\n").unwrap();
        println!("cargo:rustc-cdylib-link-arg=-undefined");
        println!("cargo:rustc-cdylib-link-arg=dynamic_lookup");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-exported_symbols_list,{}", list.display());
        println!("cargo:rustc-cdylib-link-arg=-Wl,-dead_strip");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,@rpath/liboliviadb_embedded_node.dylib");
    }
}
