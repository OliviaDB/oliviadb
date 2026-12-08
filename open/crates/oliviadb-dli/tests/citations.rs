// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Every DL/I rule comment cites the public manual that gives the rule, or is listed in
//! tools/dli-citations-allow.txt (tools/dli-citations.py).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn lint(dir: Option<&Path>, args: &[&str]) -> Output {
    let python = if cfg!(windows) { "python" } else { "python3" };
    let mut c = Command::new(python);
    c.arg(root().join("tools/dli-citations.py")).args(args).current_dir(root());
    if let Some(d) = dir {
        c.env("OLIVIADB_CITATIONS_ROOT", d);
    }
    c.output().unwrap_or_else(|e| panic!("{python}: {e}"))
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn dli_rule_comments_cite_a_manual() {
    let o = lint(None, &["--stale"]);
    assert!(o.status.success(), "{}", text(&o));
}

/// The lint itself: an uncited rule comment fails, a cited one and an allowed one pass.
#[test]
fn the_lint_finds_uncited_rules() {
    let dir = std::env::temp_dir().join(format!("oliviadb-citations-{}", std::process::id()));
    let src = dir.join("open/crates/oliviadb-dli/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(dir.join("tools")).unwrap();
    let file = src.join("x.rs");
    std::fs::write(&file, "/// A GN past the last root gets GB.\nfn a() {}\n").unwrap();
    let o = lint(Some(&dir), &[]);
    assert!(!o.status.success() && text(&o).contains("oliviadb-dli/src/x.rs:1"), "{}", text(&o));
    std::fs::write(&file, "/// A GN past the last root gets GB (Messages and Codes, \"GB\").\nfn a() {}\n").unwrap();
    let o = lint(Some(&dir), &[]);
    assert!(o.status.success(), "{}", text(&o));
    std::fs::write(&file, "fn a() {} // GB at the end (no manual states it)\n").unwrap();
    assert!(!lint(Some(&dir), &[]).status.success());
    let o = lint(Some(&dir), &["--write-allowlist", "no-source"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = lint(Some(&dir), &["--stale"]);
    assert!(o.status.success(), "{}", text(&o));
    std::fs::write(&file, "fn a() {}\n").unwrap();
    assert!(!lint(Some(&dir), &["--stale"]).status.success(), "a stale allowlist line fails with --stale");
    let _ = std::fs::remove_dir_all(&dir);
}
