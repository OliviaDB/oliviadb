// SPDX-License-Identifier: Apache-2.0
//! `oliviadb schema` with fields written without numbers (spec/schema.md 4.22,
//! OliviaDB/oliviadb#877): the new form of a file has the canonical JSON of the old one, the lock
//! is written and read, and numbers nobody keeps are said so.

use oliviadb_ops::cli;
use std::path::Path;

fn run(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = vec![];
    let code = cli::run(&argv, &mut out);
    (code, String::from_utf8(out).unwrap())
}

const OLD: &str = "schema s version 1\naggregate A {\n  key id: string(4)\n  1 name: string(8)\n  3 memo: string(8) optional\n}\n";

fn write(dir: &Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_string()
}

#[test]
fn the_new_form_changes_no_number_and_the_commands_keep_the_lock() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let (f, store) = (write(d, "s.olv", OLD), d.join("store").to_str().unwrap().to_string());
    std::fs::create_dir_all(&store).unwrap();
    let before = run(&["schema", "json", &f]).1;
    assert_eq!(run(&["schema", "apply", "--store", &store, "--lib", &store, &f]).0, 0);
    assert!(!d.join("s.lock").exists(), "a file with every number needs no lock");

    assert_eq!(run(&["schema", "fmt", "--write", &f]).0, 0);
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(text.contains("\n  name: string(8)\n") && text.contains("\n  memo: string(8) optional\n"), "{text}");
    assert!(std::fs::read_to_string(d.join("s.lock")).unwrap().contains("A\n  1 name\n  3 memo\n"));
    assert_eq!(run(&["schema", "json", &f]).1, before);
    let (code, plan) = run(&["schema", "plan", "--against", &store, &f]);
    assert!(!plan.contains("REFUSED field") && !plan.contains("field A."), "{code} {plan}");

    // The lock makes a new field's number the same wherever it is read.
    write(d, "s.olv", &text.replace("version 1", "version 2").replace("  memo", "  born: date optional\n  memo"));
    let (code, out) = run(&["schema", "check", &f]);
    assert!(code == 0 && out.contains("has no number for A.born"), "{out}");
    let out_dir = d.join("out");
    let (code, out) = run(&["schema", "codegen", &f, "--lang", "python", "--out", out_dir.to_str().unwrap()]);
    assert!(code != 0 && !out_dir.exists(), "{out}");
    let (code, out) = run(&["schema", "apply", "--store", &store, &f]);
    assert!(code == 0 && out.contains("wrote"), "{out}");
    assert!(std::fs::read_to_string(d.join("s.lock")).unwrap().contains("A\n  1 name\n  3 memo\n  4 born\n"));
    assert_eq!(run(&["schema", "codegen", &f, "--lang", "python", "--out", out_dir.to_str().unwrap()]).0, 0);

    // A lost lock comes back from the store.
    let kept = std::fs::read_to_string(d.join("s.lock")).unwrap();
    std::fs::remove_file(d.join("s.lock")).unwrap();
    assert!(run(&["schema", "check", &f]).1.contains("no lock file s.lock"));
    assert_eq!(run(&["schema", "lock", "--against", &store, &f]).0, 0);
    assert_eq!(std::fs::read_to_string(d.join("s.lock")).unwrap(), kept);

    // A rename that does not say so is refused (exit 3), with both lines.
    write(d, "s.olv", &std::fs::read_to_string(&f).unwrap().replace("version 2", "version 3").replace("  name:", "  full_name:"));
    let (code, out) = run(&["schema", "apply", "--store", &store, &f]);
    assert!(code == 3 && out.contains("renamed from name") && out.contains("removed name"), "{out}");
}

#[test]
fn check_warns_when_git_ignores_the_lock() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let f = write(d, "s.olv", "schema s version 1\naggregate A {\n  key id: string(4)\n  name: string(8)\n}\n");
    write(d, ".gitignore", "*.lock\n");
    let git = std::process::Command::new("git").arg("-C").arg(d).args(["init", "-q"]).status();
    if !git.is_ok_and(|s| s.success()) {
        eprintln!("skipped: no git");
        return;
    }
    assert_eq!(run(&["schema", "fmt", "--write", &f]).0, 0);
    let out = run(&["schema", "check", &f]).1;
    assert!(out.contains("git ignores s.lock"), "{out}");
}

/// `oliviadb dev` writes the lock of the schema it is given, and gives its server a copy.
#[test]
fn dev_writes_the_lock() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let f = write(d, "s.olv", "schema s version 1\naggregate A {\n  key id: string(4)\n  name: string(8)\n}\n");
    let dir = d.join("dev");
    assert_eq!(run(&["dev", &f, "--dir", dir.to_str().unwrap(), "--no-start"]).0, 0);
    assert!(std::fs::read_to_string(d.join("s.lock")).unwrap().contains("A\n  1 name\n"));
    assert_eq!(std::fs::read_to_string(dir.join("schema.lock")).unwrap(), std::fs::read_to_string(d.join("s.lock")).unwrap());
}

/// `schema lock FILE` writes the lock and leaves the file, comments and all; a field added later
/// takes a new number whatever its place (spec/schema.md 4.22).
#[test]
fn lock_without_a_store_leaves_the_file() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let v1 = "schema s version 1\n// kept\naggregate A {\n  key id: string(4)\n  name: string(8)\n}\n";
    let f = write(d, "s.olv", v1);
    assert_eq!(run(&["schema", "lock", &f]).0, 0);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), v1);
    let v2 = v1.replace("  name", "  city: string(8)\n  name");
    std::fs::write(&f, &v2).unwrap();
    assert_eq!(run(&["schema", "lock", &f]).0, 0);
    let lock = std::fs::read_to_string(d.join("s.lock")).unwrap();
    assert!(lock.contains("A\n  1 name\n  2 city\n"), "{lock}");
}
