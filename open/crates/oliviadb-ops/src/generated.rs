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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_leaves_the_directory_writes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let out = t.path().join("a/out");
        for bad in ["../x.ts", "a/../../x.ts", "/x.ts", "a/..", ""] {
            let e = write_all(&out, [("good.ts", "1"), (bad, "2")].into_iter()).unwrap_err();
            assert!(e.contains("nothing was written"), "{bad}: {e}");
            assert!(!out.exists(), "{bad}");
        }
        let written = write_all(&out, [("good.ts", "1"), ("sub/é x.ts", "2")].into_iter()).unwrap();
        assert_eq!(written, [out.join("good.ts"), out.join("sub/é x.ts")]);
        assert_eq!(std::fs::read(&written[1]).unwrap(), b"2");
    }

    #[cfg(unix)]
    #[test]
    fn links_of_the_caller_are_followed() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("real/deep")).unwrap();
        std::os::unix::fs::symlink(t.path().join("real"), t.path().join("out")).unwrap();
        std::os::unix::fs::symlink(t.path().join("real/deep"), t.path().join("real/sub")).unwrap();
        write_all(&t.path().join("out"), [("sub/x.ts", "1")].into_iter()).unwrap();
        assert_eq!(std::fs::read(t.path().join("real/deep/x.ts")).unwrap(), b"1");
    }
}
