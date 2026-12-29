// SPDX-License-Identifier: Apache-2.0
//! A shared library that the tests load must not be older than its sources: `cargo test` does not
//! rebuild a library that no test links, so an old one passes or fails for the wrong code. Cargo
//! writes the sources of `NAME.so` to `NAME.d` in the profile directory.

use std::path::Path;

/// Panics when a source that cargo names for `lib` is newer than `lib`. `package` builds it. A
/// library without a dependency file (a copy from a release) is taken as it is.
pub fn check(lib: &Path, package: &str) {
    let (Some(name), Ok(built)) = (lib.file_name(), std::fs::metadata(lib).and_then(|m| m.modified())) else { return };
    let dep = Path::new(name).with_extension("d");
    let Some(text) = lib.ancestors().skip(1).find_map(|d| std::fs::read_to_string(d.join(&dep)).ok()) else { return };
    let Some((_, sources)) = text.lines().next().and_then(|l| l.split_once(": ")) else { return };
    let newer = sources
        .replace("\\ ", "\0")
        .split(' ')
        .map(|s| s.replace('\0', " "))
        // Git's own files (a fetch rewrites `packed-refs`) are watched for the revision in the
        // build, and are not sources.
        .filter(|s| !Path::new(s).components().any(|c| c.as_os_str() == ".git"))
        .find(|s| std::fs::metadata(s).and_then(|m| m.modified()).is_ok_and(|m| m > built));
    if let Some(source) = newer {
        let release = if lib.components().any(|c| c.as_os_str() == "release") { " --release" } else { "" };
        panic!("{} is older than {source}: build it first (cargo build{release} -p {package})", lib.display());
    }
}
