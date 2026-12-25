// SPDX-License-Identifier: Apache-2.0
//! The commit and the build profile of a build, fixed at compile time (`build_info`). No time
//! and no host name goes in, so a build of the same source stays reproducible.
//!
//! The commit is `OLIVIADB_REVISION` when the build is told (the image builds), else the git
//! checkout this crate is in, else what `cargo package` recorded, else `unknown`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=OLIVIADB_REVISION");
    let told = std::env::var("OLIVIADB_REVISION").ok().filter(|r| !r.is_empty() && r != "unknown");
    let commit = told.map(|r| short(&r)).or_else(|| checkout(&dir)).or_else(|| packaged(&dir));
    println!("cargo:rustc-env=OLIVIADB_COMMIT={}", commit.as_deref().unwrap_or("unknown"));
    let profile = std::env::var("PROFILE").expect("set by cargo");
    println!("cargo:rustc-env=OLIVIADB_PROFILE={profile}");
}

/// Twelve characters of a commit id, keeping a `-dirty` suffix.
fn short(revision: &str) -> String {
    let (id, dirty) = match revision.strip_suffix("-dirty") {
        Some(id) => (id, "-dirty"),
        None => (revision, ""),
    };
    format!("{}{dirty}", id.chars().take(12).collect::<String>())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn checkout(dir: &Path) -> Option<String> {
    // Only OliviaDB's own repository: a copy of the crate inside another one must not report
    // that repository's commit.
    let top = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    if top.join("open/crates/oliviadb-core").canonicalize().ok()? != dir.canonicalize().ok()? {
        return None;
    }
    let id = git(dir, &["rev-parse", "HEAD"])?;
    let dirty = !git(dir, &["status", "--porcelain", "--untracked-files=no"])?.is_empty();
    // Build again when the commit or a source of a crate changes. A path that does not exist
    // would make cargo run this script at every build, so only existing ones are named.
    let mut watch = vec![dir.join("..")];
    let head_ref = git(dir, &["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "index", "packed-refs"].into_iter().chain(head_ref.as_deref()) {
        if let Some(p) = git(dir, &["rev-parse", "--git-path", name]) {
            watch.push(dir.join(p));
        }
    }
    for p in watch.iter().filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", p.display());
    }
    Some(short(&if dirty { format!("{id}-dirty") } else { id }))
}

/// The commit `cargo package` writes into a published crate.
fn packaged(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(".cargo_vcs_info.json")).ok()?;
    let rest = &text[text.find("\"sha1\"")? + 6..];
    let id = rest.split('"').nth(1)?;
    Some(short(id))
}
