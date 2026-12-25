// SPDX-License-Identifier: Apache-2.0
//! What `dev` and `demo` find at the names they use and did not make: refused, and left as it was.

#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};

#[test]
fn dev_follows_no_link_and_takes_no_open_directory() {
    let t = tempfile::tempdir().unwrap();
    let secret = t.path().join("secret");
    std::fs::write(&secret, "not for dev\n").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o644)).unwrap();
    for name in ["api-key", "schema.olv", "config.json"] {
        let dir = t.path().join(format!("d-{name}"));
        std::fs::create_dir(&dir).unwrap();
        symlink(&secret, dir.join(name)).unwrap();
        let e = oliviadb_ops::dev::prepare(None, &dir, 1).err().unwrap();
        assert!(e.contains("not a regular file") && e.contains(name), "{e}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{name}: nothing written");
    }
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "not for dev\n");
    assert_eq!(std::fs::metadata(&secret).unwrap().permissions().mode() & 0o777, 0o644);

    let open = t.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        let e = oliviadb_ops::dev::prepare(None, &open, 1).err().unwrap();
        assert!(e.contains("other accounts can write"), "{e}");
        assert_eq!(std::fs::read_dir(&open).unwrap().count(), 0);
    }
}

#[test]
fn demo_removes_only_what_a_stopped_demo_leaves() {
    let t = tempfile::tempdir().unwrap();
    let mine = t.path().join(".replica.partial/notes.txt");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();
    let spec = oliviadb_ops::demo::DemoSpec { customers: 1, ..Default::default() };
    let e = oliviadb_ops::demo::generate(t.path(), spec).unwrap_err();
    assert!(e.contains("not what a stopped"), "{e}");
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
}

/// The `oliviadb` command under umask 022.
fn under_umask_022(args: &[&std::ffi::OsStr]) {
    let o = std::process::Command::new("sh").args(["-c", "umask 022; exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_oliviadb")]).args(args).output().unwrap();
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// What `demo`, `backup` and `restore` write under umask 022 has nothing that the group or
/// others can read, also from a source that an earlier version left readable
/// (GHSA-h5p4-4m4m-8gc4).
#[test]
fn demo_backup_and_restore_write_for_their_owner_alone() {
    fn open_below(p: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        if std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o077 != 0 {
            out.push(p.to_path_buf());
        }
        if p.is_dir() {
            for e in std::fs::read_dir(p).unwrap() {
                open_below(&e.unwrap().path(), out);
            }
        }
    }
    fn closed(p: &std::path::Path) {
        let mut open = vec![];
        open_below(p, &mut open);
        assert_eq!(open, Vec::<std::path::PathBuf>::new());
    }
    fn readable(p: &std::path::Path) {
        assert!(std::process::Command::new("chmod").args(["-R", "go+rX"]).arg(p).status().unwrap().success());
    }
    let t = tempfile::tempdir().unwrap();
    let demo = t.path().join("demo");
    under_umask_022(&["demo".as_ref(), "--out".as_ref(), demo.as_os_str(), "--customers".as_ref(), "1".as_ref()]);
    closed(&demo);
    let store = demo.join("replica");
    readable(&store);
    let backup = t.path().join("made/by/backup");
    under_umask_022(&["backup".as_ref(), "--store".as_ref(), store.as_os_str(), "--out".as_ref(), backup.as_os_str()]);
    closed(&t.path().join("made"));
    readable(&backup);
    let restored = t.path().join("made/by/restore");
    under_umask_022(&["restore".as_ref(), "--backup".as_ref(), backup.as_os_str(), "--store".as_ref(), restored.as_os_str()]);
    closed(&restored);
}
