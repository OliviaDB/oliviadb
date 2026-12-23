// SPDX-License-Identifier: Apache-2.0
use oliviadb_core::vfs::{OsVfs, Vfs, join};

#[test]
fn append_after_read_through_an_os_path() {
    let dir = std::env::temp_dir().join(format!("oliviadb-os-vfs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Windows canonicalize returns a verbatim path; internal VFS names still use '/'.
    let path = join(dir.canonicalize().unwrap().to_str().unwrap(), "data");
    let mut file = OsVfs.create(&path).unwrap();
    file.append(b"abcd").unwrap();
    let mut first = [0; 1];
    file.read_at(0, &mut first).unwrap();
    assert_eq!(&first, b"a");
    file.append(b"ef").unwrap();
    drop(file);
    assert_eq!(std::fs::read(dir.join("data")).unwrap(), b"abcdef");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Recovery writes the logs anew: they keep the permissions they had.
#[cfg(unix)]
#[test]
fn a_rewritten_file_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let p = std::env::temp_dir().join(format!("oliviadb-rewrite-{}", std::process::id()));
    std::fs::write(&p, b"kept, cut").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
    let f = oliviadb_core::vfs::rewrite(&oliviadb_core::vfs::OsVfs, p.to_str().unwrap(), 4).unwrap();
    assert_eq!(f.len().unwrap(), 4);
    assert_eq!(std::fs::read(&p).unwrap(), b"kept");
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
    std::fs::remove_file(&p).unwrap();
}
