// SPDX-License-Identifier: Apache-2.0
//! Writing generated code: every generator gives relative paths with their text, and all of them are
//! written here, for `codegen`, `schema client` and `codegen` of DL/I alike.

use std::path::{Component, Path, PathBuf};

/// Write `files` (relative path, text) below `dir`, which is the caller's own and may be or hold
/// symbolic links. A path that is not below it is refused before anything is written. The paths
/// written, in order.
pub(crate) fn write_all<'a>(dir: &Path, files: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Result<Vec<PathBuf>, String> {
    for (rel, _) in files.clone() {
        let mut parts = Path::new(rel).components().peekable();
        if parts.peek().is_none() || !parts.all(|c| matches!(c, Component::Normal(_))) {
            return Err(format!("the generated file {rel:?} is not below {}; nothing was written", dir.display()));
        }
    }
    files
        .map(|(rel, text)| {
            let p = dir.join(rel);
            let d = p.parent().unwrap_or(dir);
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(p)
        })
        .collect()
}
